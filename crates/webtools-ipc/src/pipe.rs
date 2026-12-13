//! Single-owner named-pipe connection with request/response correlation.

use crate::overlapped::{Operation, Reader};
use crate::{encode, Ack, Envelope, FrameDecoder, ProtocolError, Result, MAX_MESSAGE_BYTES};
use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::ERROR_BROKEN_PIPE;
use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OVERLAPPED;

const FRAME_TIMEOUT: Duration = Duration::from_secs(5);

pub struct Connection {
    file: Arc<OwnedHandle>,
    reader: Option<Reader>,
    writer: Option<Operation>,
    /// 某帧在写入中途超时取消或异常中断后，禁止继续在同一连接上发送后续帧，避免流错位或重复发送。
    write_poisoned: bool,
    backlog: VecDeque<Envelope>,
    decoder: FrameDecoder,
    partial_since: Option<Instant>,
}

impl Connection {
    /// Connects to the pipe, retrying until the deadline because the manager
    /// may still be starting when we call.
    pub fn connect(pipe_name: &str, deadline: Duration) -> io::Result<Self> {
        let path = format!(r"\\.\pipe\{}", pipe_name);
        let start = Instant::now();
        let mut last_error;
        loop {
            match OpenOptions::new()
                .read(true)
                .write(true)
                .custom_flags(FILE_FLAG_OVERLAPPED)
                .open(&path)
            {
                Ok(file) => return Ok(Self::from_file(file)),
                Err(error) => last_error = error,
            }
            if start.elapsed() >= deadline {
                return Err(last_error);
            }
            // Only retry a failed open (the server may not have created the pipe yet).
            // Once connected, all reads and writes wait on their own completion events.
            std::thread::sleep(
                deadline
                    .saturating_sub(start.elapsed())
                    .min(Duration::from_millis(20)),
            );
        }
    }

    /// Wrap a pipe opened with FILE_FLAG_OVERLAPPED. The file only supplies
    /// ownership of the handle, all I/O uses independent Win32 operations.
    pub fn from_file(file: File) -> Self {
        Self::from_handle(Arc::new(file.into()))
    }

    pub(crate) fn from_handle(file: Arc<OwnedHandle>) -> Self {
        Self {
            file,
            reader: None,
            writer: None,
            write_poisoned: false,
            backlog: VecDeque::new(),
            decoder: FrameDecoder::default(),
            partial_since: None,
        }
    }

    pub fn is_write_poisoned(&self) -> bool {
        self.write_poisoned
    }

    /// The operating system's identity for the process connected to a server pipe.
    pub fn client_process_id(&self) -> io::Result<u32> {
        let mut process_id = 0;
        let ok = unsafe {
            windows_sys::Win32::System::Pipes::GetNamedPipeClientProcessId(
                self.file.as_raw_handle() as _,
                &mut process_id,
            )
        };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(process_id)
        }
    }

    pub fn send(&mut self, envelope: &Envelope) -> Result<()> {
        if self.write_poisoned {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "pipe write stream poisoned after incomplete write",
            )
            .into());
        }
        if std::env::var_os("WT_DUMP").is_some() {
            eprintln!(
                "[wire>] {}",
                serde_json::to_string(envelope).unwrap_or_default()
            );
        }
        let frame = encode(envelope)?;
        let writer = match &mut self.writer {
            Some(writer) => writer,
            None => self.writer.insert(Operation::new(&self.file)?),
        };
        if let Err(err) = writer.write_all(&frame) {
            self.write_poisoned = true;
            return Err(err.into());
        }
        Ok(())
    }

    /// 退出路径专用有界发送：在 `deadline` 前尝试完整写出单帧；
    /// 若写入中途超时取消或失败导致帧边界不可信，永久毒化当前连接的写端。
    pub fn send_until(&mut self, envelope: &Envelope, deadline: Instant) -> Result<()> {
        if self.write_poisoned {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "pipe write stream poisoned after incomplete write",
            )
            .into());
        }
        if std::env::var_os("WT_DUMP").is_some() {
            eprintln!(
                "[wire>] {}",
                serde_json::to_string(envelope).unwrap_or_default()
            );
        }
        let frame = encode(envelope)?;
        let writer = match &mut self.writer {
            Some(writer) => writer,
            None => self.writer.insert(Operation::new(&self.file)?),
        };
        if let Err(err) = writer.write_all_until(&frame, deadline) {
            if err.stream_corrupted {
                self.write_poisoned = true;
            }
            return Err(err.error.into());
        }
        Ok(())
    }

    /// Waits for an envelope, preserving fragments across individual polls.
    /// A frame that remains incomplete past FRAME_TIMEOUT ends the connection.
    pub fn poll(&mut self, timeout: Duration) -> Result<Option<Envelope>> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(envelope) = self.backlog.pop_front() {
                return Ok(Some(envelope));
            }
            let now = Instant::now();
            if self
                .partial_since
                .is_some_and(|since| now - since >= FRAME_TIMEOUT)
            {
                return Err(
                    io::Error::new(io::ErrorKind::TimedOut, "incomplete pipe frame").into(),
                );
            }
            let until = self
                .partial_since
                .map_or(deadline, |start| deadline.min(start + FRAME_TIMEOUT));
            let room = MAX_MESSAGE_BYTES + 4 - self.decoder.buffered_len();
            let reader = match &mut self.reader {
                Some(reader) => reader,
                None => self.reader.insert(Reader::new(&self.file)?),
            };
            let result = reader.read(room, until.saturating_duration_since(Instant::now()));
            let chunk = match result {
                Ok(Some(chunk)) => chunk,
                Ok(None) if until < deadline => continue,
                Ok(None) => return Ok(None),
                Err(e) if e.raw_os_error() == Some(ERROR_BROKEN_PIPE as i32) => {
                    return Err(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "manager closed the pipe",
                    )
                    .into());
                }
                Err(e) => return Err(e.into()),
            };
            let messages = self.decoder.push(chunk)?;
            self.record_messages(messages, Instant::now());
            if self.backlog.is_empty() && Instant::now() >= deadline {
                return Ok(None);
            }
        }
    }

    fn record_messages(&mut self, messages: Vec<Envelope>, now: Instant) {
        if self.decoder.buffered_len() == 0 {
            self.partial_since = None;
            self.decoder.trim_buffer(Reader::CHUNK);
        } else if self.partial_since.is_none() || !messages.is_empty() {
            self.partial_since = Some(now);
        }
        if std::env::var_os("WT_DUMP").is_some() {
            for envelope in &messages {
                eprintln!(
                    "[wire<] {}",
                    serde_json::to_string(envelope).unwrap_or_default()
                );
            }
        }
        self.backlog.extend(messages);
    }

    /// Sends a request and waits for its matching ack envelope.
    pub fn request(&mut self, envelope: &Envelope, timeout: Duration) -> Result<Ack> {
        self.send(envelope)?;
        let deadline = Instant::now() + timeout;
        let mut deferred = VecDeque::new();
        let result = (|| {
            loop {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(ProtocolError::Malformed("ack timeout"));
                }
                let Some(message) = self.poll(remaining)? else {
                    return Err(ProtocolError::Malformed("ack timeout"));
                };
                if message.kind == "ack" {
                    let ack: Ack = serde_json::from_value(message.payload.clone())?;
                    if ack.reply_to_id == envelope.request_id && ack.reply_to_type == envelope.kind
                    {
                        return Ok(ack);
                    }
                }
                // Do not reinsert until this wait ends: poll would otherwise read
                // this same push forever and never reach the ack still on the wire.
                deferred.push_back(message);
            }
        })();
        deferred.append(&mut self.backlog);
        self.backlog = deferred;
        result
    }

    /// Next unsolicited message (server push such as plugins-update).
    pub fn next_event(&mut self, timeout: Duration) -> Result<Option<Envelope>> {
        match self.poll(timeout)? {
            Some(message) if message.kind == "ack" => {
                self.backlog.push_back(message);
                Ok(None)
            }
            other => Ok(other),
        }
    }

    pub fn reply(
        &mut self,
        request: &Envelope,
        ok: bool,
        result: Option<serde_json::Value>,
    ) -> Result<()> {
        let payload = serde_json::json!({
            "replyToId": request.request_id,
            "replyToType": request.kind,
            "ok": ok,
            "result": result,
        });
        self.send(&Envelope::new("ack", payload))
    }

    /// 退出路径专用有界回复：底层受 `deadline` 约束。
    pub fn reply_until(
        &mut self,
        request: &Envelope,
        ok: bool,
        result: Option<serde_json::Value>,
        deadline: Instant,
    ) -> Result<()> {
        let payload = serde_json::json!({
            "replyToId": request.request_id,
            "replyToType": request.kind,
            "ok": ok,
            "result": result,
        });
        self.send_until(&Envelope::new("ack", payload), deadline)
    }
}
