//! One manual-reset event per operation. A pending read owns its storage until
//! completion, even if the connection moves or the caller's deadline expires.
use std::cell::UnsafeCell;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::pin::Pin;
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows_sys::Win32::{
    Foundation::{
        ERROR_IO_PENDING, ERROR_OPERATION_ABORTED, ERROR_PIPE_CONNECTED, WAIT_OBJECT_0,
        WAIT_TIMEOUT,
    },
    Storage::FileSystem::{ReadFile, WriteFile},
    System::{
        Pipes::ConnectNamedPipe,
        Threading::{CreateEventW, ResetEvent, WaitForSingleObject, INFINITE},
        IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
    },
};

pub(super) struct Operation {
    pipe: Arc<OwnedHandle>,
    event: OwnedHandle,
    state: Pin<Box<UnsafeCell<OVERLAPPED>>>,
    pending: bool,
}

// SAFETY: the only pointer in our OVERLAPPED is the owned event handle. Moving
// Operation moves neither its kernel-visible storage nor the handle. Only the
// owner can submit/reap I/O, and CancelIoEx works across threads.
unsafe impl Send for Operation {}

impl Operation {
    pub(super) fn new(pipe: &Arc<OwnedHandle>) -> io::Result<Self> {
        let event = unsafe { CreateEventW(null(), 1, 0, null()) };
        if event.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            pipe: pipe.clone(),
            event: unsafe { OwnedHandle::from_raw_handle(event) },
            state: Box::pin(UnsafeCell::new(OVERLAPPED::default())),
            pending: false,
        })
    }

    fn reset(&mut self) -> io::Result<*mut OVERLAPPED> {
        assert!(!self.pending, "cannot reuse a pending OVERLAPPED");
        let event = self.event.as_raw_handle();
        if unsafe { ResetEvent(event) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let state = self.state.get();
        // No preceding operation can still be using this memory.
        unsafe {
            state.write(OVERLAPPED {
                hEvent: event,
                ..Default::default()
            })
        };
        Ok(state)
    }

    fn submitted(&mut self, ok: i32) -> io::Result<()> {
        if ok == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
                return Err(error);
            }
            self.pending = true;
        }
        Ok(())
    }

    fn finish(&mut self) -> io::Result<usize> {
        let mut count = 0;
        let ok = unsafe {
            GetOverlappedResult(self.pipe.as_raw_handle(), self.state.get(), &mut count, 1)
        };
        self.pending = false;
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(count as usize)
        }
    }

    // None is an infinite wait. A finite timeout never cancels a pending operation.
    pub(super) fn wait(&mut self, timeout: Option<Duration>) -> io::Result<Option<usize>> {
        if self.pending {
            if let Some(timeout) = timeout {
                let ms = timeout
                    .as_nanos()
                    .div_ceil(1_000_000)
                    .min((INFINITE - 1) as u128) as u32;
                match unsafe { WaitForSingleObject(self.event.as_raw_handle(), ms) } {
                    WAIT_TIMEOUT => return Ok(None),
                    WAIT_OBJECT_0 => {}
                    _ => return Err(io::Error::last_os_error()),
                }
            }
        }
        self.finish().map(Some)
    }

    pub(super) fn connect(&mut self) -> io::Result<bool> {
        let state = self.reset()?;
        let ok = unsafe { ConnectNamedPipe(self.pipe.as_raw_handle(), state) };
        match self.submitted(ok) {
            Ok(()) => Ok(!self.pending),
            // The client opened the pipe between CreateNamedPipeW and ConnectNamedPipe.
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_CONNECTED as i32) => Ok(true),
            Err(e) => Err(e),
        }
    }

    pub(super) fn write_all(&mut self, mut bytes: &[u8]) -> io::Result<()> {
        while !bytes.is_empty() {
            let state = self.reset()?;
            let ok = unsafe {
                WriteFile(
                    self.pipe.as_raw_handle(),
                    bytes.as_ptr(),
                    bytes.len() as u32,
                    null_mut(),
                    state,
                )
            };
            self.submitted(ok)?;
            // The borrowed frame stays live until the write completes, independently of reads.
            let n = self.finish()?;
            if n == 0 {
                return Err(io::ErrorKind::WriteZero.into());
            }
            bytes = &bytes[n..];
        }
        Ok(())
    }

    /// 退出路径专用有界写入：在 `deadline` 前尝试完整写出 `bytes`。
    /// 超时时通过 `CancelIoEx` 取消当前在途写操作，并无条件通过 `GetOverlappedResult(..., TRUE)`
    /// 等待内核归还 `OVERLAPPED` 与 `bytes` 缓冲区所有权后才返回。
    pub(super) fn write_all_until(
        &mut self,
        bytes: &[u8],
        deadline: Instant,
    ) -> std::result::Result<(), WriteUntilError> {
        self.write_all_until_with_hook(bytes, deadline, || {})
    }

    fn write_all_until_with_hook(
        &mut self,
        mut bytes: &[u8],
        deadline: Instant,
        mut on_timeout_before_cancel: impl FnMut(),
    ) -> std::result::Result<(), WriteUntilError> {
        let mut submitted_any = false;
        while !bytes.is_empty() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(WriteUntilError {
                    error: io::Error::new(io::ErrorKind::TimedOut, "pipe write timed out"),
                    stream_corrupted: submitted_any,
                });
            }
            let state = self.reset().map_err(|error| WriteUntilError {
                error,
                stream_corrupted: submitted_any,
            })?;
            let chunk_len = bytes.len().min(u32::MAX as usize) as u32;
            let ok = unsafe {
                WriteFile(
                    self.pipe.as_raw_handle(),
                    bytes.as_ptr(),
                    chunk_len,
                    null_mut(),
                    state,
                )
            };
            self.submitted(ok).map_err(|error| WriteUntilError {
                error,
                stream_corrupted: submitted_any,
            })?;
            if self.pending {
                // 局部 RAII 守卫：即使测试钩子或中间逻辑异常展开（unwind），也会在退出
                // 本函数、释放借用写缓冲 `bytes` 之前强制完成 CancelIoEx + GetOverlappedResult。
                struct PendingWriteGuard<'a>(&'a mut Operation);
                impl Drop for PendingWriteGuard<'_> {
                    fn drop(&mut self) {
                        if self.0.pending {
                            unsafe {
                                CancelIoEx(self.0.pipe.as_raw_handle(), self.0.state.get());
                            }
                            let _ = self.0.finish();
                        }
                    }
                }
                let guard = PendingWriteGuard(self);
                let wait_remaining = deadline.saturating_duration_since(Instant::now());
                let ms = wait_remaining
                    .as_nanos()
                    .div_ceil(1_000_000)
                    .min((INFINITE - 1) as u128) as u32;
                match unsafe { WaitForSingleObject(guard.0.event.as_raw_handle(), ms) } {
                    WAIT_OBJECT_0 => {
                        let res = guard.0.finish();
                        drop(guard);
                        let n = res.map_err(|error| WriteUntilError {
                            error,
                            stream_corrupted: true,
                        })?;
                        if n == 0 {
                            return Err(WriteUntilError {
                                error: io::ErrorKind::WriteZero.into(),
                                stream_corrupted: true,
                            });
                        }
                        submitted_any = true;
                        bytes = &bytes[n..];
                        continue;
                    }
                    WAIT_TIMEOUT => {
                        on_timeout_before_cancel();
                        // 先取消当前在途写操作，再无条件同步回收内核对 OVERLAPPED 与缓冲区的占用。
                        unsafe {
                            CancelIoEx(guard.0.pipe.as_raw_handle(), guard.0.state.get());
                        }
                        let res = guard.0.finish();
                        drop(guard);
                        return match res {
                            Ok(n) if n == bytes.len() => Ok(()),
                            Ok(_) => Err(WriteUntilError {
                                error: io::Error::new(
                                    io::ErrorKind::TimedOut,
                                    "pipe write timed out after partial completion",
                                ),
                                stream_corrupted: true,
                            }),
                            Err(err)
                                if err.raw_os_error()
                                    == Some(ERROR_OPERATION_ABORTED as i32) =>
                            {
                                Err(WriteUntilError {
                                    error: io::Error::new(
                                        io::ErrorKind::TimedOut,
                                        "pipe write timed out and cancelled",
                                    ),
                                    stream_corrupted: true,
                                })
                            }
                            Err(error) => Err(WriteUntilError {
                                error,
                                stream_corrupted: true,
                            }),
                        };
                    }
                    _ => {
                        let wait_error = io::Error::last_os_error();
                        // drop(guard) 会自动执行 CancelIoEx + finish() 回收内核占用
                        drop(guard);
                        return Err(WriteUntilError {
                            error: wait_error,
                            stream_corrupted: true,
                        });
                    }
                }
            }
            let n = self.finish().map_err(|error| WriteUntilError {
                error,
                stream_corrupted: true,
            })?;
            if n == 0 {
                return Err(WriteUntilError {
                    error: io::ErrorKind::WriteZero.into(),
                    stream_corrupted: true,
                });
            }
            submitted_any = true;
            bytes = &bytes[n..];
        }
        Ok(())
    }
}

pub(super) struct WriteUntilError {
    pub(super) error: io::Error,
    /// 若已有 `WriteFile` 提交但未能完整写完本帧，流帧边界可能已损坏，调用方须毒化写端。
    pub(super) stream_corrupted: bool,
}

impl Drop for Operation {
    fn drop(&mut self) {
        if self.pending {
            // Cancellation may race a successful completion. Either way, wait for
            // the kernel to relinquish the OVERLAPPED before freeing any storage.
            unsafe { CancelIoEx(self.pipe.as_raw_handle(), self.state.get()) };
            let _ = self.finish();
        }
    }
}

pub(super) struct Reader {
    // Rust drops fields in declaration order. Reap the operation before its buffer.
    op: Operation,
    buffer: Pin<Box<UnsafeCell<[u8; Self::CHUNK]>>>,
}

impl Reader {
    pub(super) const CHUNK: usize = 64 * 1024;

    pub(super) fn new(pipe: &Arc<OwnedHandle>) -> io::Result<Self> {
        Ok(Self {
            op: Operation::new(pipe)?,
            buffer: Box::pin(UnsafeCell::new([0; Self::CHUNK])),
        })
    }

    pub(super) fn read(&mut self, room: usize, timeout: Duration) -> io::Result<Option<&[u8]>> {
        if !self.op.pending {
            let state = self.op.reset()?;
            let ok = unsafe {
                ReadFile(
                    self.op.pipe.as_raw_handle(),
                    self.buffer.get().cast(),
                    room.min(Self::CHUNK) as u32,
                    null_mut(),
                    state,
                )
            };
            self.op.submitted(ok)?;
        }
        let Some(n) = self.op.wait(Some(timeout))? else {
            return Ok(None);
        };
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "pipe closed while reading",
            ));
        }
        // The completed read no longer owns the bytes. The returned borrow
        // prevents another read from being issued until decoding is finished.
        let buffer = unsafe { &*self.buffer.get() };
        Ok(Some(&buffer[..n]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{encode, new_request_id, Envelope, PipeServer};
    use std::fs::OpenOptions;
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OVERLAPPED;

    #[test]
    fn timed_out_read_signals_without_a_second_submission() {
        let name = format!("WebTools.ReadEvent.{}", new_request_id());
        let server = PipeServer::bind(&name).unwrap();
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(FILE_FLAG_OVERLAPPED)
            .open(format!(r"\\.\pipe\{name}"))
            .unwrap();
        let mut reader = Reader::new(&Arc::new(file.into())).unwrap();
        let mut peer = server.accept().unwrap();
        assert!(reader.read(4096, Duration::ZERO).unwrap().is_none());
        assert!(reader.op.pending);
        let message = Envelope::new("wake", serde_json::json!({}));
        peer.send(&message).unwrap();
        let event = reader.op.event.as_raw_handle();
        assert_eq!(unsafe { WaitForSingleObject(event, 1000) }, WAIT_OBJECT_0);
        assert_eq!(
            reader.read(4096, Duration::ZERO).unwrap().unwrap(),
            encode(&message).unwrap()
        );
        assert!(!reader.op.pending);
    }

    #[test]
    fn write_all_until_cancels_blocked_write_and_reclaims_buffer_safely() {
        let name = format!("WebTools.WriteCancel.{}", new_request_id());
        let server = PipeServer::bind(&name).unwrap();
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(FILE_FLAG_OVERLAPPED)
            .open(format!(r"\\.\pipe\{name}"))
            .unwrap();
        let mut writer = Operation::new(&Arc::new(file.into())).unwrap();
        // 保持对端打开但不读取任何字节，单帧 192KB 远超 64KB 管道缓冲必然挂起
        let _peer = server.accept().unwrap();

        let mut payload = vec![0x5Au8; 192 * 1024];
        let started = Instant::now();
        let err = writer
            .write_all_until(&payload, Instant::now() + Duration::from_millis(80))
            .expect_err("blocked write must time out and cancel");
        let elapsed = started.elapsed();

        assert_eq!(err.error.kind(), io::ErrorKind::TimedOut);
        assert!(err.stream_corrupted);
        assert!(!writer.pending, "OVERLAPPED must be reaped before returning");
        assert!(
            elapsed >= Duration::from_millis(50) && elapsed < Duration::from_millis(800),
            "unexpected cancel elapsed={elapsed:?}"
        );

        // 立刻覆写并释放写缓冲，证明内核已彻底归还缓冲区所有权
        payload.fill(0xA5);
        drop(payload);
    }

    #[test]
    fn write_all_until_cancel_race_with_full_completion_returns_ok_without_corruption() {
        let name = format!("WebTools.WriteRace.{}", new_request_id());
        let server = PipeServer::bind(&name).unwrap();
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(FILE_FLAG_OVERLAPPED)
            .open(format!(r"\\.\pipe\{name}"))
            .unwrap();
        let mut writer = Operation::new(&Arc::new(file.into())).unwrap();
        let mut peer = server.accept().unwrap();

        let msg = Envelope::new("race-frame", serde_json::json!({ "blob": "R".repeat(160 * 1024) }));
        let wire = encode(&msg).unwrap();
        let expected_id = msg.request_id.clone();

        let (drain_tx, drain_rx) = std::sync::mpsc::channel::<()>();
        let (drained_tx, drained_rx) = std::sync::mpsc::channel::<Envelope>();
        let reader_thread = std::thread::spawn(move || {
            drain_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            let received = peer.poll(Duration::from_secs(5)).unwrap().unwrap();
            drained_tx.send(received).unwrap();
        });

        let event_handle = writer.event.as_raw_handle() as usize;
        let mut hook_sent = false;
        let mut hook_wait = 0u32;
        let result = writer.write_all_until_with_hook(
            &wire,
            Instant::now() + Duration::from_millis(40),
            || {
                // 在 WAIT_TIMEOUT 之后、CancelIoEx 之前通知对端把整帧读空，
                // 确定性复现“取消与完整写入完成同时发生”的真实 Win32 竞态；
                // 闭包内不直接 panic，先记录结果，待内核回收后再断言。
                hook_sent = drain_tx.send(()).is_ok();
                hook_wait = unsafe { WaitForSingleObject(event_handle as _, 2_000) };
            },
        );
        assert!(!writer.pending);
        assert!(hook_sent, "hook should notify peer reader thread");
        assert_eq!(hook_wait, WAIT_OBJECT_0, "write should complete before CancelIoEx");
        assert!(
            result.is_ok(),
            "full completion racing CancelIoEx must succeed without false timeout: {:?}",
            result.err().map(|e| e.error)
        );

        let received = drained_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(received.request_id, expected_id);
        assert_eq!(received.payload["blob"].as_str().unwrap().len(), 160 * 1024);
        reader_thread.join().unwrap();
    }

    #[test]
    fn write_all_until_guard_reaps_inflight_io_if_hook_panics() {
        let name = format!("WebTools.WritePanicGuard.{}", new_request_id());
        let server = PipeServer::bind(&name).unwrap();
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(FILE_FLAG_OVERLAPPED)
            .open(format!(r"\\.\pipe\{name}"))
            .unwrap();
        let mut writer = Operation::new(&Arc::new(file.into())).unwrap();
        let _peer = server.accept().unwrap();

        let mut payload = vec![0x3Cu8; 192 * 1024];
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = writer.write_all_until_with_hook(
                &payload,
                Instant::now() + Duration::from_millis(40),
                || panic!("simulated hook panic while write is in-flight"),
            );
        }));
        assert!(caught.is_err(), "panic from test hook must propagate");
        assert!(
            !writer.pending,
            "PendingWriteGuard must cancel and reap OVERLAPPED before unwinding past buffer"
        );
        payload.fill(0xC3);
        drop(payload);
    }
}
