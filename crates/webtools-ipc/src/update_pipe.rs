//! 更新准备命名管道协议（`WebTools.NativeHost.Update.v1`）。
//!
//! 采用换行分隔的单行 UTF-8 JSON 协议，与安装器辅助进程保持字节级一致：
//! 请求：`{"protocolVersion":1,"operation":"prepare-update","expectedHostProcessId":1234}\n`
//! 响应：`{"protocolVersion":1,"success":true}\n` 或 `{"protocolVersion":1,"success":false,"errorCode":"..."}\n`

use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::os::windows::io::FromRawHandle;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;
use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_SEM_TIMEOUT, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, SetNamedPipeHandleState,
    WaitNamedPipeW, PIPE_NOWAIT, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE, PIPE_WAIT,
};

/// 生产环境更新准备管道名称。
pub const UPDATE_PIPE_NAME: &str = "WebTools.NativeHost.Update.v1";

/// 协议版本号。
pub const UPDATE_PROTOCOL_VERSION: i32 = 1;

const MAX_REQUEST_BYTES: usize = 4 * 1024;
const MAX_RESPONSE_BYTES: usize = 8 * 1024;

/// 校验管道名称仅包含安全字符，返回完整 Windows 管道路径。
pub fn windows_pipe_path(pipe_name: &str) -> io::Result<String> {
    if pipe_name.is_empty()
        || !pipe_name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_'))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "管道名称包含非法字符",
        ));
    }
    Ok(format!(r"\\.\pipe\{pipe_name}"))
}

/// 客户端请求更新准备的结果分类。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdatePipeOutcome {
    Prepared,
    PipeNotFound,
    Timeout,
    AccessDenied,
    MalformedReply,
    HostPidMismatch,
    HostRefused,
    UnexpectedFailure,
}

/// 客户端请求更新准备的返回结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdatePipeResult {
    pub outcome: UpdatePipeOutcome,
    pub error_code: Option<String>,
}

impl UpdatePipeResult {
    /// 仅当管道尚未建立（如老版本宿主或非生产实例）时才允许回退到旧窗口关闭路径。
    pub fn should_use_legacy_window_close(&self) -> bool {
        self.outcome == UpdatePipeOutcome::PipeNotFound
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PrepareRequest {
    #[serde(rename = "protocolVersion")]
    protocol_version: i32,
    operation: String,
    #[serde(rename = "expectedHostProcessId")]
    expected_host_process_id: u32,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PrepareResponse {
    #[serde(rename = "protocolVersion")]
    protocol_version: i32,
    success: bool,
    #[serde(rename = "errorCode", skip_serializing_if = "Option::is_none")]
    error_code: Option<String>,
}

/// 构造 `prepare-update` 请求体（不含末尾换行）。
pub fn serialize_prepare_request(expected_host_pid: u32) -> io::Result<String> {
    if expected_host_pid == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expectedHostProcessId 必须大于 0",
        ));
    }
    Ok(serde_json::json!({
        "protocolVersion": UPDATE_PROTOCOL_VERSION,
        "operation": "prepare-update",
        "expectedHostProcessId": expected_host_pid,
    })
    .to_string())
}

/// 向指定更新管道发送 `prepare-update` 请求并等待宿主确认。
pub fn request_prepare_update(
    pipe_name: &str,
    expected_host_pid: u32,
    timeout: Duration,
) -> UpdatePipeResult {
    if expected_host_pid == 0 || timeout.is_zero() {
        return UpdatePipeResult {
            outcome: UpdatePipeOutcome::UnexpectedFailure,
            error_code: Some("invalid-request".into()),
        };
    }
    let pipe_path = match windows_pipe_path(pipe_name) {
        Ok(path) => path,
        Err(_) => {
            return UpdatePipeResult {
                outcome: UpdatePipeOutcome::UnexpectedFailure,
                error_code: Some("invalid-pipe-name".into()),
            }
        }
    };

    let timeout_ms = timeout.as_millis().clamp(1, u32::MAX as u128) as u32;
    let wide: Vec<u16> = pipe_path.encode_utf16().chain(Some(0)).collect();
    let available = unsafe { WaitNamedPipeW(wide.as_ptr(), timeout_ms) };
    if available == 0 {
        let error = io::Error::last_os_error();
        return match error.raw_os_error().map(|code| code as u32) {
            Some(ERROR_FILE_NOT_FOUND) => UpdatePipeResult {
                outcome: UpdatePipeOutcome::PipeNotFound,
                error_code: Some("pipe-not-found".into()),
            },
            Some(ERROR_ACCESS_DENIED) => UpdatePipeResult {
                outcome: UpdatePipeOutcome::AccessDenied,
                error_code: Some("access-denied".into()),
            },
            Some(ERROR_SEM_TIMEOUT) => UpdatePipeResult {
                outcome: UpdatePipeOutcome::Timeout,
                error_code: Some("pipe-busy-timeout".into()),
            },
            Some(code) => UpdatePipeResult {
                outcome: UpdatePipeOutcome::UnexpectedFailure,
                error_code: Some(format!("win32-{code}")),
            },
            None => UpdatePipeResult {
                outcome: UpdatePipeOutcome::UnexpectedFailure,
                error_code: Some("wait-failed".into()),
            },
        };
    }

    let mut file = match OpenOptions::new().read(true).write(true).open(&pipe_path) {
        Ok(file) => file,
        Err(error) => {
            return match error.raw_os_error().map(|code| code as u32) {
                Some(ERROR_FILE_NOT_FOUND) => UpdatePipeResult {
                    outcome: UpdatePipeOutcome::PipeNotFound,
                    error_code: Some("pipe-not-found".into()),
                },
                Some(ERROR_ACCESS_DENIED) => UpdatePipeResult {
                    outcome: UpdatePipeOutcome::AccessDenied,
                    error_code: Some("access-denied".into()),
                },
                Some(code) => UpdatePipeResult {
                    outcome: UpdatePipeOutcome::UnexpectedFailure,
                    error_code: Some(format!("io-{code}")),
                },
                None => UpdatePipeResult {
                    outcome: UpdatePipeOutcome::UnexpectedFailure,
                    error_code: Some("connect-failed".into()),
                },
            }
        }
    };

    let request_line = match serialize_prepare_request(expected_host_pid) {
        Ok(line) => format!("{line}\n"),
        Err(_) => {
            return UpdatePipeResult {
                outcome: UpdatePipeOutcome::UnexpectedFailure,
                error_code: Some("serialize-failed".into()),
            }
        }
    };
    if let Err(error) = file.write_all(request_line.as_bytes()).and_then(|()| file.flush()) {
        return classify_io_error(&error);
    }

    let response_line = match read_bounded_line(&file, MAX_RESPONSE_BYTES) {
        Ok(Some(line)) => line,
        Ok(None) => {
            return UpdatePipeResult {
                outcome: UpdatePipeOutcome::MalformedReply,
                error_code: Some("malformed-response".into()),
            }
        }
        Err(error) => return classify_io_error(&error),
    };

    parse_prepare_response(&response_line)
}

fn classify_io_error(error: &io::Error) -> UpdatePipeResult {
    if error.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) {
        UpdatePipeResult {
            outcome: UpdatePipeOutcome::AccessDenied,
            error_code: Some("access-denied".into()),
        }
    } else if error.kind() == io::ErrorKind::TimedOut {
        UpdatePipeResult {
            outcome: UpdatePipeOutcome::Timeout,
            error_code: Some("io-timeout".into()),
        }
    } else {
        UpdatePipeResult {
            outcome: UpdatePipeOutcome::UnexpectedFailure,
            error_code: Some(format!("io-{}", error.raw_os_error().unwrap_or(-1))),
        }
    }
}

fn parse_prepare_response(line: &str) -> UpdatePipeResult {
    let Ok(parsed) = serde_json::from_str::<PrepareResponse>(line) else {
        return UpdatePipeResult {
            outcome: UpdatePipeOutcome::MalformedReply,
            error_code: Some("malformed-response".into()),
        };
    };
    if parsed.protocol_version != UPDATE_PROTOCOL_VERSION {
        return UpdatePipeResult {
            outcome: UpdatePipeOutcome::MalformedReply,
            error_code: Some("malformed-response".into()),
        };
    }
    if parsed.success {
        if parsed.error_code.is_some() {
            return UpdatePipeResult {
                outcome: UpdatePipeOutcome::MalformedReply,
                error_code: Some("malformed-response".into()),
            };
        }
        return UpdatePipeResult {
            outcome: UpdatePipeOutcome::Prepared,
            error_code: None,
        };
    }
    let Some(error_code) = parsed.error_code.filter(|s| !s.trim().is_empty() && s.len() <= 64) else {
        return UpdatePipeResult {
            outcome: UpdatePipeOutcome::MalformedReply,
            error_code: Some("malformed-response".into()),
        };
    };
    if error_code == "HOST_PID_MISMATCH" {
        UpdatePipeResult {
            outcome: UpdatePipeOutcome::HostPidMismatch,
            error_code: Some(error_code),
        }
    } else {
        UpdatePipeResult {
            outcome: UpdatePipeOutcome::HostRefused,
            error_code: Some(error_code),
        }
    }
}

fn read_bounded_line(file: &File, limit: usize) -> io::Result<Option<String>> {
    let mut reader = BufReader::new(file);
    let mut bytes = Vec::with_capacity(256);
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return Ok(None);
        }
        if let Some(pos) = available.iter().position(|b| *b == b'\n') {
            if bytes.len() + pos > limit {
                return Ok(None);
            }
            bytes.extend_from_slice(&available[..pos]);
            reader.consume(pos + 1);
            while bytes.last() == Some(&b'\r') {
                bytes.pop();
            }
            return Ok(String::from_utf8(bytes).ok());
        }
        if bytes.len() + available.len() > limit {
            return Ok(None);
        }
        bytes.extend_from_slice(available);
        let len = available.len();
        reader.consume(len);
    }
}

/// 宿主侧更新准备管道服务端。
///
/// 在独立后台线程非阻塞监听连接；收到合法 `prepare-update` 且 PID 匹配后，
/// 触发 `on_prepare` 回调并回复 `success: true`，随后结束监听。
pub struct UpdatePipeServer {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl UpdatePipeServer {
    /// 启动更新管道监听；若 `first_instance` 为 true 则要求首个管道实例以防止名称被抢占。
    pub fn start<F>(
        pipe_name: &str,
        expected_pid: u32,
        first_instance: bool,
        on_prepare: F,
    ) -> io::Result<Self>
    where
        F: Fn() + Send + 'static,
    {
        let pipe_path = windows_pipe_path(pipe_name)?;
        let initial_handle = bind_update_pipe(&pipe_path, first_instance)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_signal = stop.clone();

        let thread = std::thread::Builder::new()
            .name("webtools-update-pipe".into())
            .spawn(move || {
                serve_loop(&pipe_path, initial_handle, expected_pid, &stop_signal, on_prepare);
            })?;

        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }

    /// 停止更新管道监听并等待后台线程退出。
    pub fn stop(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for UpdatePipeServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn bind_update_pipe(pipe_path: &str, first_instance: bool) -> io::Result<isize> {
    let wide: Vec<u16> = pipe_path.encode_utf16().chain(Some(0)).collect();
    let open_mode = if first_instance {
        PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE
    } else {
        PIPE_ACCESS_DUPLEX
    };
    let handle = unsafe {
        CreateNamedPipeW(
            wide.as_ptr(),
            open_mode,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
            1,
            MAX_RESPONSE_BYTES as u32,
            MAX_REQUEST_BYTES as u32,
            0,
            std::ptr::null(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let nowait = PIPE_READMODE_BYTE | PIPE_NOWAIT;
    if unsafe { SetNamedPipeHandleState(handle as _, &nowait, std::ptr::null(), std::ptr::null()) } == 0 {
        let error = io::Error::last_os_error();
        unsafe { windows_sys::Win32::Foundation::CloseHandle(handle as _) };
        return Err(error);
    }
    Ok(handle as isize)
}

fn serve_loop<F>(
    _pipe_path: &str,
    handle: isize,
    expected_pid: u32,
    stop: &AtomicBool,
    on_prepare: F,
) where
    F: Fn(),
{
    while !stop.load(Ordering::SeqCst) {
        let nowait = PIPE_READMODE_BYTE | PIPE_NOWAIT;
        let _ = unsafe {
            SetNamedPipeHandleState(handle as _, &nowait, std::ptr::null(), std::ptr::null())
        };

        let accepted = wait_for_client(handle, stop);
        if !accepted {
            break;
        }

        let blocking = PIPE_READMODE_BYTE | PIPE_WAIT;
        let _ = unsafe {
            SetNamedPipeHandleState(handle as _, &blocking, std::ptr::null(), std::ptr::null())
        };
        // 使用 ManuallyDrop 借用原始管道句柄完成本次 I/O，随后通过 DisconnectNamedPipe
        // 复用同一实例句柄继续监听，消除关闭重绑期间的 ERROR_FILE_NOT_FOUND 空窗期。
        let should_exit = {
            let mut file = std::mem::ManuallyDrop::new(unsafe { File::from_raw_handle(handle as _) });
            let exit = handle_client_request(&mut file, expected_pid, &on_prepare);
            let _ = file.flush();
            exit
        };
        unsafe { DisconnectNamedPipe(handle as _) };
        if should_exit {
            break;
        }
    }
    unsafe { windows_sys::Win32::Foundation::CloseHandle(handle as _) };
}

fn wait_for_client(handle: isize, stop: &AtomicBool) -> bool {
    loop {
        if stop.load(Ordering::SeqCst) {
            return false;
        }
        let connected = unsafe { ConnectNamedPipe(handle as _, std::ptr::null_mut()) };
        if connected != 0 {
            return true;
        }
        let code = io::Error::last_os_error().raw_os_error();
        if code == Some(535) {
            // ERROR_PIPE_CONNECTED：客户端已抢先连接，视为连接成功
            return true;
        }
        if !matches!(code, Some(232 | 233 | 536)) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn handle_client_request<F>(file: &mut File, expected_pid: u32, on_prepare: &F) -> bool
where
    F: Fn(),
{
    let line = match read_bounded_line(file, MAX_REQUEST_BYTES) {
        Ok(Some(line)) => line,
        _ => {
            let _ = write_response(file, false, Some("MALFORMED_REQUEST"));
            return false;
        }
    };
    let Ok(request) = serde_json::from_str::<PrepareRequest>(&line) else {
        let _ = write_response(file, false, Some("MALFORMED_REQUEST"));
        return false;
    };
    if request.protocol_version != UPDATE_PROTOCOL_VERSION {
        let _ = write_response(file, false, Some("UNSUPPORTED_PROTOCOL"));
        return false;
    }
    if request.operation != "prepare-update" {
        let _ = write_response(file, false, Some("UNSUPPORTED_OPERATION"));
        return false;
    }
    if request.expected_host_process_id != expected_pid {
        let _ = write_response(file, false, Some("HOST_PID_MISMATCH"));
        return false;
    }

    on_prepare();
    let _ = write_response(file, true, None);
    true
}

fn write_response(file: &mut File, success: bool, error_code: Option<&str>) -> io::Result<()> {
    let response = PrepareResponse {
        protocol_version: UPDATE_PROTOCOL_VERSION,
        success,
        error_code: error_code.map(str::to_string),
    };
    let payload = format!("{}\n", serde_json::to_string(&response).unwrap_or_default());
    file.write_all(payload.as_bytes())?;
    file.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn test_pipe_name(tag: &str) -> String {
        static SEQ: AtomicUsize = AtomicUsize::new(1);
        format!(
            "WebTools.UpdatePipeTest.{}.{}.{}",
            tag,
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        )
    }

    #[test]
    fn missing_pipe_reports_pipe_not_found_and_allows_legacy_fallback() {
        let result = request_prepare_update(
            &test_pipe_name("missing"),
            std::process::id(),
            Duration::from_millis(150),
        );
        assert_eq!(result.outcome, UpdatePipeOutcome::PipeNotFound);
        assert!(result.should_use_legacy_window_close());
    }

    #[test]
    fn valid_prepare_request_triggers_callback_and_succeeds() {
        let pipe = test_pipe_name("valid");
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_clone = calls.clone();
        let pid = std::process::id();
        let server = UpdatePipeServer::start(&pipe, pid, true, move || {
            calls_clone.fetch_add(1, Ordering::SeqCst);
        })
        .unwrap();

        let result = request_prepare_update(&pipe, pid, Duration::from_secs(2));
        assert_eq!(result.outcome, UpdatePipeOutcome::Prepared);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        server.stop();
    }

    #[test]
    fn pid_mismatch_is_rejected_without_triggering_shutdown() {
        let pipe = test_pipe_name("mismatch");
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_clone = calls.clone();
        let pid = std::process::id();
        let server = UpdatePipeServer::start(&pipe, pid, true, move || {
            calls_clone.fetch_add(1, Ordering::SeqCst);
        })
        .unwrap();

        let mismatch = request_prepare_update(&pipe, pid + 999, Duration::from_secs(2));
        assert_eq!(mismatch.outcome, UpdatePipeOutcome::HostPidMismatch);
        assert_eq!(mismatch.error_code.as_deref(), Some("HOST_PID_MISMATCH"));
        assert!(!mismatch.should_use_legacy_window_close());
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        // 拒绝错误 PID 后服务端仍应继续可用
        let valid = request_prepare_update(&pipe, pid, Duration::from_secs(2));
        assert_eq!(valid.outcome, UpdatePipeOutcome::Prepared);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        server.stop();
    }

    #[test]
    fn invalid_json_or_unknown_fields_are_refused() {
        let pipe = test_pipe_name("malformed");
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_clone = calls.clone();
        let pid = std::process::id();
        let server = UpdatePipeServer::start(&pipe, pid, true, move || {
            calls_clone.fetch_add(1, Ordering::SeqCst);
        })
        .unwrap();

        let path = windows_pipe_path(&pipe).unwrap();
        let mut client = OpenOptions::new().read(true).write(true).open(&path).unwrap();
        client
            .write_all(br#"{"protocolVersion":1,"operation":"prepare-update","expectedHostProcessId":1,"extra":true}"#)
            .unwrap();
        client.write_all(b"\n").unwrap();
        client.flush().unwrap();
        let reply = read_bounded_line(&client, MAX_RESPONSE_BYTES).unwrap().unwrap();
        let parsed = parse_prepare_response(&reply);
        assert_eq!(parsed.outcome, UpdatePipeOutcome::HostRefused);
        assert_eq!(parsed.error_code.as_deref(), Some("MALFORMED_REQUEST"));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        server.stop();
    }
}
