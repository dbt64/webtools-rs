//! Named-pipe server side (the role the native host plays in production).

use crate::{overlapped::Operation, pipe::Connection};
use std::io;
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX,
};
use windows_sys::Win32::System::Pipes::{
    CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE, PIPE_WAIT,
};

pub struct PipeServer {
    handle: Arc<OwnedHandle>,
    name: String,
}

impl PipeServer {
    /// Bound the wait for a Manager connection and allow application shutdown.
    pub fn accept_until(self, cancelled: &AtomicBool, timeout: Duration) -> io::Result<Connection> {
        self.accept_until_with_tick(cancelled, timeout, || true)
    }
    /// Service bounded background work while waiting; false abandons this startup.
    pub fn accept_until_with_tick(
        self,
        cancelled: &AtomicBool,
        timeout: Duration,
        mut tick: impl FnMut() -> bool,
    ) -> io::Result<Connection> {
        let deadline = Instant::now() + timeout;
        let mut check = || {
            if cancelled.load(Ordering::SeqCst) || !tick() {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "host stopping"));
            }
            Ok(())
        };
        check()?;
        let mut connect = Operation::new(&self.handle)?;
        if !connect.connect()? {
            // The event wakes immediately on connection. Slice only to service
            // cancellation and startup work. Operation::drop reaps pending I/O.
            loop {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "Manager did not connect",
                    ));
                }
                if connect
                    .wait(Some(remaining.min(Duration::from_millis(5))))?
                    .is_some()
                {
                    break;
                }
                check()?;
            }
        }
        Ok(Connection::from_handle(self.handle))
    }

    /// Creates the first instance of the pipe. Fails if the name is taken, which
    /// is exactly the guard we want: never hijack the installed pipe name.
    pub fn bind(name: &str) -> io::Result<Self> {
        let wide: Vec<u16> = format!(r"\\.\pipe\{}", name)
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let handle = unsafe {
            CreateNamedPipeW(
                wide.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                1,
                64 * 1024,
                64 * 1024,
                0,
                std::ptr::null(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            handle: Arc::new(unsafe { OwnedHandle::from_raw_handle(handle) }),
            name: name.to_string(),
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Blocks until a client connects, then hands back a Connection.
    pub fn accept(self) -> io::Result<Connection> {
        let mut connect = Operation::new(&self.handle)?;
        if !connect.connect()? {
            connect.wait(None)?;
        }
        Ok(Connection::from_handle(self.handle))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::atomic::AtomicBool,
        time::{Duration, Instant},
    };
    #[test]
    fn cancellable_accept_preserves_a_real_duplex_connection() {
        let name = format!("WebTools.R1.duplex.{}", std::process::id());
        let server = PipeServer::bind(&name).unwrap();
        let client = std::thread::spawn(move || {
            let mut connection = Connection::connect(&name, Duration::from_secs(2)).unwrap();
            connection
                .send(&crate::Envelope::new(
                    "probe",
                    serde_json::json!({"value":42}),
                ))
                .unwrap();
            connection
                .poll(Duration::from_secs(2))
                .unwrap()
                .expect("reply")
        });
        let mut connection = server
            .accept_until(&AtomicBool::new(false), Duration::from_secs(2))
            .unwrap();
        assert_eq!(connection.client_process_id().unwrap(), std::process::id());
        let message = connection
            .poll(Duration::from_secs(2))
            .unwrap()
            .expect("request");
        assert_eq!(message.kind, "probe");
        connection
            .reply(&message, true, Some(message.payload.clone()))
            .unwrap();
        assert_eq!(client.join().unwrap().kind, "ack");
    }
    #[test]
    fn shutdown_cancels_a_server_with_no_manager_client() {
        let server =
            PipeServer::bind(&format!("WebTools.R1.cancel.{}", std::process::id())).unwrap();
        let started = Instant::now();
        let result = server.accept_until(&AtomicBool::new(true), Duration::from_secs(20));
        assert_eq!(result.err().unwrap().kind(), io::ErrorKind::Interrupted);
        assert!(started.elapsed() < Duration::from_secs(1));
    }
    #[test]
    fn disconnected_manager_does_not_wait_forever() {
        let server =
            PipeServer::bind(&format!("WebTools.R1.timeout.{}", std::process::id())).unwrap();
        let started = Instant::now();
        let result = server.accept_until(&AtomicBool::new(false), Duration::from_millis(25));
        assert_eq!(result.err().unwrap().kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() >= Duration::from_millis(20));
        assert!(started.elapsed() < Duration::from_secs(1));
    }
}
