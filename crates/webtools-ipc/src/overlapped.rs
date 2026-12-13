//! One manual-reset event per operation. A pending read owns its storage until
//! completion, even if the connection moves or the caller's deadline expires.
use std::cell::UnsafeCell;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::pin::Pin;
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::time::Duration;
use windows_sys::Win32::{
    Foundation::{ERROR_IO_PENDING, ERROR_PIPE_CONNECTED, WAIT_OBJECT_0, WAIT_TIMEOUT},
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
}
