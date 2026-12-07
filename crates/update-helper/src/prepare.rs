//! 协作退出调度与旧版窗口关闭兜底。

use crate::targets::{
    discover, query_process_image_path, try_match_target_path, InstallProcessKind,
    InstallProcessTarget,
};
use std::path::Path;
use std::time::{Duration, Instant};
use webtools_ipc::update_pipe::{request_prepare_update, UpdatePipeOutcome, UPDATE_PIPE_NAME};
use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM, WAIT_OBJECT_0, WPARAM};
use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetWindowThreadProcessId, PostMessageW, WM_CLOSE, WM_COMMAND,
};

const RUST_TRAY_EXIT_COMMAND: usize = 2;
const RUST_TRAY_CLASS: &str = "WebToolsSlintTray";

/// 协调指定安装目录内所有 WebTools 进程正常退出。
pub fn prepare_install(install_root: &Path, timeout: Duration) -> Result<bool, &'static str> {
    prepare_install_with_pipe(install_root, UPDATE_PIPE_NAME, timeout)
}

pub fn prepare_install_with_pipe(
    install_root: &Path,
    pipe_name: &str,
    timeout: Duration,
) -> Result<bool, &'static str> {
    let deadline = Instant::now() + timeout;
    let initial = discover(install_root).map_err(|_| "process-discovery-failed")?;
    if !initial.unresolved_candidate_pids.is_empty() {
        return Ok(false);
    }
    if initial.targets.is_empty() {
        return Ok(true);
    }

    let hosts: Vec<&InstallProcessTarget> = initial
        .targets
        .iter()
        .filter(|target| target.kind == InstallProcessKind::NativeHost)
        .collect();
    if hosts.len() > 1 {
        return Ok(false);
    }

    if let Some(host) = hosts.first() {
        let pipe_wait = remaining_within(deadline, Duration::from_secs(5));
        let reply = request_prepare_update(pipe_name, host.pid, pipe_wait);
        if reply.outcome != UpdatePipeOutcome::Prepared {
            if !reply.should_use_legacy_window_close() {
                return Ok(false);
            }
            if !close_legacy_targets(install_root, deadline) {
                return Ok(false);
            }
        }
    } else if !close_legacy_targets(install_root, deadline) {
        return Ok(false);
    }

    // 管道确认仅代表开始退出，必须轮询等待所有旧进程镜像彻底退出释放文件锁
    loop {
        if Instant::now() >= deadline {
            return Ok(false);
        }
        let current = discover(install_root).map_err(|_| "process-discovery-failed")?;
        if !current.unresolved_candidate_pids.is_empty() {
            return Ok(false);
        }
        if current.targets.is_empty() {
            return Ok(true);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn remaining_within(deadline: Instant, cap: Duration) -> Duration {
    deadline
        .saturating_duration_since(Instant::now())
        .min(cap)
        .max(Duration::from_millis(1))
}

fn close_legacy_targets(install_root: &Path, deadline: Instant) -> bool {
    let Ok(initial) = discover(install_root) else {
        return false;
    };
    if !initial.unresolved_candidate_pids.is_empty() {
        return false;
    }

    let mut ordered = initial.targets;
    ordered.sort_by_key(|target| {
        let rank = if target.kind == InstallProcessKind::NativeHost
            && find_rust_tray_window(target.pid).is_some()
        {
            0
        } else if target.kind == InstallProcessKind::Manager {
            1
        } else {
            2
        };
        (rank, target.pid)
    });

    for target in ordered {
        if Instant::now() >= deadline {
            return false;
        }
        if !close_one_legacy_target(install_root, &target, deadline) {
            return false;
        }
    }
    true
}

fn close_one_legacy_target(
    install_root: &Path,
    target: &InstallProcessTarget,
    deadline: Instant,
) -> bool {
    if !verify_exact_running_target(install_root, target) {
        return !is_pid_unresolved(install_root, target.pid);
    }

    if target.kind == InstallProcessKind::NativeHost {
        if let Some(tray_hwnd) = find_rust_tray_window(target.pid) {
            let posted = unsafe {
                PostMessageW(tray_hwnd as HWND, WM_COMMAND, RUST_TRAY_EXIT_COMMAND as WPARAM, 0 as LPARAM)
            };
            if posted == 0 {
                return false;
            }
            return wait_for_pid_exit(target.pid, remaining_within(deadline, Duration::from_secs(15)));
        }
    }

    let windows = enumerate_process_windows(target.pid);
    if windows.is_empty() {
        return wait_for_pid_exit(target.pid, Duration::from_millis(50));
    }

    let mut posted_any = false;
    for hwnd in windows {
        if !verify_exact_running_target(install_root, target) {
            return !is_pid_unresolved(install_root, target.pid);
        }
        let mut owner_pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd as HWND, &mut owner_pid) };
        if owner_pid != target.pid {
            continue;
        }
        if unsafe { PostMessageW(hwnd as HWND, WM_CLOSE, 0, 0) } != 0 {
            posted_any = true;
        }
    }

    if !posted_any {
        return !verify_exact_running_target(install_root, target)
            && !is_pid_unresolved(install_root, target.pid);
    }

    wait_for_pid_exit(target.pid, remaining_within(deadline, Duration::from_secs(15)))
}

fn verify_exact_running_target(install_root: &Path, target: &InstallProcessTarget) -> bool {
    let Some(path) = query_process_image_path(target.pid) else {
        return false;
    };
    try_match_target_path(install_root, &path) == Some(target.kind)
}

fn is_pid_unresolved(install_root: &Path, pid: u32) -> bool {
    discover(install_root)
        .map(|snap| snap.unresolved_candidate_pids.contains(&pid))
        .unwrap_or(true)
}

fn wait_for_pid_exit(pid: u32, timeout: Duration) -> bool {
    let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    if handle.is_null() {
        return true;
    }
    let ms = timeout.as_millis().clamp(1, u32::MAX as u128) as u32;
    let status = unsafe { WaitForSingleObject(handle, ms) };
    unsafe { CloseHandle(handle) };
    status == WAIT_OBJECT_0
}

fn find_rust_tray_window(pid: u32) -> Option<isize> {
    struct SearchState {
        pid: u32,
        found: isize,
    }
    unsafe extern "system" fn callback(hwnd: HWND, lparam: LPARAM) -> i32 {
        let state = &mut *(lparam as *mut SearchState);
        let mut owner = 0u32;
        GetWindowThreadProcessId(hwnd, &mut owner);
        if owner != state.pid {
            return 1;
        }
        let mut buffer = [0u16; 128];
        let len = GetClassNameW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32);
        if len > 0 && String::from_utf16_lossy(&buffer[..len as usize]) == RUST_TRAY_CLASS {
            state.found = hwnd as isize;
            return 0;
        }
        1
    }
    let mut state = SearchState { pid, found: 0 };
    unsafe { EnumWindows(Some(callback), (&mut state as *mut SearchState) as LPARAM) };
    (state.found != 0).then_some(state.found)
}

fn enumerate_process_windows(pid: u32) -> Vec<isize> {
    struct CollectState {
        pid: u32,
        windows: Vec<isize>,
    }
    unsafe extern "system" fn callback(hwnd: HWND, lparam: LPARAM) -> i32 {
        let state = &mut *(lparam as *mut CollectState);
        let mut owner = 0u32;
        GetWindowThreadProcessId(hwnd, &mut owner);
        if owner == state.pid {
            state.windows.push(hwnd as isize);
        }
        1
    }
    let mut state = CollectState {
        pid,
        windows: Vec::new(),
    };
    unsafe { EnumWindows(Some(callback), (&mut state as *mut CollectState) as LPARAM) };
    state.windows
}
