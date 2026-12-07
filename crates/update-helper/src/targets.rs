//! 安装目录下的目标进程发现与精确路径边界匹配。

use std::collections::BTreeSet;
use std::io;
use std::path::{Component, Path, PathBuf};
use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallProcessKind {
    NativeHost,
    Manager,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallProcessTarget {
    pub pid: u32,
    pub executable_path: PathBuf,
    pub kind: InstallProcessKind,
}

#[derive(Debug, Clone, Default)]
pub struct InstallProcessSnapshot {
    pub targets: Vec<InstallProcessTarget>,
    pub unresolved_candidate_pids: Vec<u32>,
}

/// 规范化安装根目录；要求非空、绝对路径，并禁止未消除的路径遍历段。
pub fn normalize_install_root(install_root: &str) -> io::Result<PathBuf> {
    let trimmed = install_root.trim();
    if trimmed.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "安装目录不能为空。",
        ));
    }
    let path = Path::new(trimmed);
    if !is_fully_qualified_windows_path(path) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "安装目录必须是绝对路径。",
        ));
    }
    normalize_lexical(path)
}

fn is_fully_qualified_windows_path(path: &Path) -> bool {
    let mut components = path.components();
    matches!(
        (components.next(), components.next()),
        (Some(Component::Prefix(_)), Some(Component::RootDir))
    ) || path.is_absolute() && cfg!(not(windows))
}

/// 词法规范化路径，消除 `.` 与多余分隔符；若 `..` 试图越过根目录则报错。
fn normalize_lexical(path: &Path) -> io::Result<PathBuf> {
    let mut normalized = PathBuf::new();
    let mut depth = 0usize;
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if depth == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "安装目录包含越界路径段。",
                    ));
                }
                depth -= 1;
                normalized.pop();
            }
            Component::Normal(part) => {
                depth += 1;
                normalized.push(part);
            }
        }
    }
    Ok(normalized)
}

fn path_eq_ignore_case(left: &Path, right: &Path) -> bool {
    left.to_string_lossy()
        .eq_ignore_ascii_case(&right.to_string_lossy())
}

/// 校验进程可执行文件是否精确落入指定安装目录（拒绝外部同名进程或 `..` 遍历）。
pub fn try_match_target_path(
    install_root: &Path,
    executable_path: &Path,
) -> Option<InstallProcessKind> {
    let root = normalize_lexical(install_root).ok()?;
    if !is_fully_qualified_windows_path(&root) || !is_fully_qualified_windows_path(executable_path)
    {
        return None;
    }
    // 禁止包含显式 `..` 遍历段的可执行文件路径通过匹配
    if executable_path
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return None;
    }
    let candidate = normalize_lexical(executable_path).ok()?;

    let native_host = root.join("WebTools.NativeHost.exe");
    let legacy_rust_host = root.join("WebTools.NativeHost.Rust.exe");
    if path_eq_ignore_case(&candidate, &native_host)
        || path_eq_ignore_case(&candidate, &legacy_rust_host)
    {
        return Some(InstallProcessKind::NativeHost);
    }

    let manager = root.join("Manager").join("WebTools.exe");
    let legacy_manager = root.join("WebTools.exe");
    if path_eq_ignore_case(&candidate, &manager) || path_eq_ignore_case(&candidate, &legacy_manager) {
        return Some(InstallProcessKind::Manager);
    }

    None
}

fn is_candidate_process_name(name: &str) -> bool {
    name.eq_ignore_ascii_case("WebTools.NativeHost.exe")
        || name.eq_ignore_ascii_case("WebTools.NativeHost.Rust.exe")
        || name.eq_ignore_ascii_case("WebTools.exe")
}

struct EnumeratedProcess {
    pid: u32,
    exe_name: String,
}

fn enumerate_processes() -> io::Result<Vec<EnumeratedProcess>> {
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    let mut processes = Vec::new();
    let mut has_next = unsafe { Process32FirstW(snapshot, &mut entry) } != 0;
    while has_next {
        let len = entry
            .szExeFile
            .iter()
            .position(|&ch| ch == 0)
            .unwrap_or(entry.szExeFile.len());
        let exe_name = String::from_utf16_lossy(&entry.szExeFile[..len]);
        if entry.th32ProcessID > 0 {
            processes.push(EnumeratedProcess {
                pid: entry.th32ProcessID,
                exe_name,
            });
        }
        has_next = unsafe { Process32NextW(snapshot, &mut entry) } != 0;
    }
    unsafe { CloseHandle(snapshot) };
    Ok(processes)
}

/// 查询指定 PID 的完整映像路径。
pub fn query_process_image_path(pid: u32) -> Option<PathBuf> {
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return None;
    }
    let mut buffer = vec![0u16; 1024];
    let mut size = buffer.len() as u32;
    let ok = unsafe {
        QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, buffer.as_mut_ptr(), &mut size)
    };
    unsafe { CloseHandle(handle) };
    if ok == 0 || size == 0 {
        return None;
    }
    Some(PathBuf::from(String::from_utf16_lossy(
        &buffer[..size as usize],
    )))
}

/// 发现指定安装目录下当前仍在运行的所有 WebTools 目标进程。
pub fn discover(install_root: &Path) -> io::Result<InstallProcessSnapshot> {
    let root = normalize_lexical(install_root)?;
    let self_pid = std::process::id();
    let first_pass = enumerate_processes()?;
    let mut targets = Vec::new();
    let mut unresolved = BTreeSet::new();

    for proc_entry in first_pass {
        if proc_entry.pid == self_pid {
            continue;
        }
        if let Some(image_path) = query_process_image_path(proc_entry.pid) {
            if let Some(kind) = try_match_target_path(&root, &image_path) {
                targets.push(InstallProcessTarget {
                    pid: proc_entry.pid,
                    executable_path: image_path,
                    kind,
                });
            }
        } else if is_candidate_process_name(&proc_entry.exe_name) {
            unresolved.insert(proc_entry.pid);
        }
    }

    // 二次确认无法读取路径的候选进程是否真实存活，避免枚举间隙已退出的进程引发误报
    let mut still_present = Vec::new();
    if !unresolved.is_empty() {
        if let Ok(second_pass) = enumerate_processes() {
            let live_candidates: BTreeSet<u32> = second_pass
                .into_iter()
                .filter(|p| unresolved.contains(&p.pid) && is_candidate_process_name(&p.exe_name))
                .map(|p| p.pid)
                .collect();
            still_present.extend(live_candidates);
        } else {
            still_present.extend(unresolved);
        }
    }

    Ok(InstallProcessSnapshot {
        targets,
        unresolved_candidate_pids: still_present,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_target_matching_supports_unicode_spaces_and_case() {
        let root = normalize_install_root(r"C:\Acceptance\测试 安装目录\.").unwrap();
        let target = PathBuf::from(r"c:\acceptance\测试 安装目录\WEBTOOLS.NATIVEHOST.EXE");
        assert_eq!(
            try_match_target_path(&root, &target),
            Some(InstallProcessKind::NativeHost)
        );
    }

    #[test]
    fn exact_target_boundary_rejects_outside_and_traversal_paths() {
        let root = normalize_install_root(r"C:\Program Files\WebTools").unwrap();
        assert_eq!(
            try_match_target_path(&root, Path::new(r"C:\Other\WebTools.NativeHost.exe")),
            None
        );
        assert_eq!(
            try_match_target_path(
                &root,
                Path::new(r"C:\Program Files\WebTools\Manager\..\Other\WebTools.exe")
            ),
            None
        );
        assert_eq!(
            try_match_target_path(&root, Path::new(r"C:\Program Files\WebTools\Manager\WebTools.exe")),
            Some(InstallProcessKind::Manager)
        );
        assert_eq!(
            try_match_target_path(&root, Path::new(r"C:\Program Files\WebTools\WebTools.exe")),
            Some(InstallProcessKind::Manager)
        );
        assert_eq!(
            try_match_target_path(
                &root,
                Path::new(r"C:\Program Files\WebTools\WebTools.NativeHost.Rust.exe")
            ),
            Some(InstallProcessKind::NativeHost)
        );
    }

    #[test]
    fn relative_install_root_is_rejected() {
        assert!(normalize_install_root("WebTools").is_err());
        assert!(normalize_install_root("C:WebTools").is_err());
        assert!(normalize_install_root("   ").is_err());
    }
}
