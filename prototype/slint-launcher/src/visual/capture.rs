//! 第三方活动窗口探测、资源管理器/浏览器上下文解析与选区捕获。

use super::windowing::current_foreground;

// ---------------------------------------------------------------------------
// Selection capture: wait for the hotkey modifiers to be released, snapshot the
// clipboard, emulate Ctrl+C, read the new text, then put the clipboard back.
// This is the least invasive way to read a selection from a foreign process.
// ---------------------------------------------------------------------------
/// 通用第三方窗口结构化描述（对照 uTools nativeWorkWindowInfo）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkWindowInfo {
    pub hwnd: isize,
    pub pid: u32,
    pub class_name: String,
    pub title: String,
    pub process_name: String,
    pub rect: (i32, i32, i32, i32),
    pub current_folder: Option<String>,
    pub current_browser_url: Option<String>,
}

impl WorkWindowInfo {
    /// 转换为脱敏有界的 `activeWindow` IPC 快照 JSON。
    pub fn to_active_window_json(&self) -> serde_json::Value {
        let clean = |raw: &str, max: usize| -> String {
            raw.chars()
                .filter(|c| *c >= ' ')
                .take(max)
                .collect()
        };
        let (left, top, right, bottom) = self.rect;
        let width = right.saturating_sub(left).max(0);
        let height = bottom.saturating_sub(top).max(0);
        let mut obj = serde_json::json!({
            "processName": clean(&self.process_name, 128),
            "className": clean(&self.class_name, 128),
            "title": clean(&self.title, 512),
            "pid": self.pid,
            "rect": {
                "x": left.clamp(-65536, 65536),
                "y": top.clamp(-65536, 65536),
                "width": width.min(65536),
                "height": height.min(65536),
            }
        });
        if let Some(map) = obj.as_object_mut() {
            if let Some(folder) = self.current_folder.as_deref().map(|s| clean(s, 1024)).filter(|s| !s.is_empty()) {
                map.insert("currentFolder".into(), serde_json::Value::String(folder));
            }
            if let Some(url) = self.current_browser_url.as_deref().and_then(sanitize_browser_url) {
                map.insert("currentBrowserUrl".into(), serde_json::Value::String(url));
            }
        }
        obj
    }
}

fn last_active_window_slot() -> &'static std::sync::Mutex<Option<WorkWindowInfo>> {
    static SLOT: std::sync::OnceLock<std::sync::Mutex<Option<WorkWindowInfo>>> =
        std::sync::OnceLock::new();
    SLOT.get_or_init(|| std::sync::Mutex::new(None))
}

fn is_window_handle_alive(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsWindow(hwnd as _) != 0 }
}

/// 显式清空最近外部活动窗口槽位（如切到桌面或外部窗口已销毁）。
pub fn clear_last_active_window() {
    if let Ok(mut slot) = last_active_window_slot().lock() {
        *slot = None;
    }
}

/// 记录最近一次外部活动窗口，供 Launcher / Super Panel / Hotkey 唤起插件时透传。
/// 若传入窗口句柄无效、无法解析或属于桌面壳层，则清空槽位，避免返回过时窗口信息。
pub fn record_last_active_window(hwnd: isize) {
    let next = if hwnd == 0 {
        None
    } else {
        window_info(hwnd).filter(|info| !is_desktop_window_class(&info.class_name))
    };
    let probe_meta = next
        .as_ref()
        .map(|info| (info.hwnd, info.process_name.clone(), info.class_name.clone()));
    if let Ok(mut slot) = last_active_window_slot().lock() {
        *slot = next;
    }
    if let Some((target_hwnd, process_name, class_name)) = probe_meta {
        spawn_active_window_context_probe(target_hwnd, process_name, class_name);
    }
}

/// 剥离浏览器 URL 的 query 与 hash，只保留 origin + pathname（防泄露 token/搜索词）。
pub fn sanitize_browser_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c < ' ') {
        return None;
    }
    let candidate = if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        trimmed.to_owned()
    } else {
        return None;
    };
    let no_hash = candidate.split('#').next().unwrap_or(&candidate);
    let no_query = no_hash.split('?').next().unwrap_or(no_hash);
    if no_query.len() > 2048 || no_query.len() <= "https://".len() {
        return None;
    }
    Some(no_query.to_owned())
}

fn is_explorer_window(process_name: &str, class_name: &str) -> bool {
    let proc_lower = process_name.trim_end_matches(".exe").to_ascii_lowercase();
    proc_lower == "explorer" && matches!(class_name, "CabinetWClass" | "ExploreWClass")
}

fn is_browser_window(process_name: &str) -> bool {
    let proc_lower = process_name.trim_end_matches(".exe").to_ascii_lowercase();
    matches!(
        proc_lower.as_str(),
        "msedge" | "chrome" | "firefox" | "brave" | "opera" | "vivaldi" | "arc"
    )
}

fn active_window_probe_seq() -> &'static std::sync::atomic::AtomicU64 {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    &SEQ
}

fn probe_with_timeout<F>(
    timeout: std::time::Duration,
    seq: u64,
    work: F,
) -> Option<(Option<String>, Option<String>)>
where
    F: FnOnce() -> (Option<String>, Option<String>) + Send + 'static,
{
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        // 独立 STA 工作线程，避免阻塞 Slint 主 UI 线程
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).unwrap_or((None, None));
        let _ = tx.send(result);
    });
    match rx.recv_timeout(timeout) {
        Ok(res) if active_window_probe_seq().load(std::sync::atomic::Ordering::SeqCst) == seq => Some(res),
        _ => None,
    }
}

fn spawn_active_window_context_probe(hwnd: isize, process_name: String, class_name: String) {
    let is_explorer = is_explorer_window(&process_name, &class_name);
    let is_browser = !is_explorer && is_browser_window(&process_name);
    if !is_explorer && !is_browser {
        return;
    }
    let seq = active_window_probe_seq().fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
    std::thread::spawn(move || {
        let result = probe_with_timeout(
            std::time::Duration::from_millis(500),
            seq,
            move || {
                if is_explorer {
                    (probe_explorer_folder_sta(hwnd), None)
                } else {
                    (None, probe_browser_url_sta(hwnd))
                }
            },
        );
        let Some((folder, url)) = result else {
            return;
        };
        if active_window_probe_seq().load(std::sync::atomic::Ordering::SeqCst) != seq {
            return;
        }
        if let Ok(mut slot) = last_active_window_slot().lock() {
            if let Some(info) = slot.as_mut() {
                if info.hwnd == hwnd {
                    info.current_folder = folder;
                    info.current_browser_url = url;
                }
            }
        }
    });
}

fn decode_file_url_to_windows_path(url: &str) -> Option<String> {
    let raw = url.strip_prefix("file:///")?;
    let bytes = raw.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    decoded.push(val);
                    i += 3;
                    continue;
                }
            }
        }
        decoded.push(bytes[i]);
        i += 1;
    }
    let path = String::from_utf8(decoded).ok()?.replace('/', "\\");
    if path.trim().is_empty() { None } else { Some(path) }
}

fn probe_explorer_folder_sta(hwnd: isize) -> Option<String> {
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::UI::Shell::{IShellWindows, IWebBrowserApp, ShellWindows};
    use windows::core::Interface;

    unsafe {
        let init_hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let should_uninit = init_hr.is_ok();
        let res = (|| -> Option<String> {
            let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_ALL).ok()?;
            let count = windows.Count().ok()?;
            for idx in 0..count {
                let item = windows.Item(&VARIANT::from(idx)).ok()?;
                let Ok(browser) = item.cast::<IWebBrowserApp>() else {
                    continue;
                };
                let Ok(win_hwnd) = browser.HWND() else {
                    continue;
                };
                if win_hwnd.0 != hwnd {
                    continue;
                }
                let url = browser.LocationURL().ok()?.to_string();
                if let Some(path) = decode_file_url_to_windows_path(&url) {
                    return Some(path);
                }
            }
            None
        })();
        if should_uninit {
            CoUninitialize();
        }
        res
    }
}

fn probe_browser_url_sta(hwnd: isize) -> Option<String> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::UI::Accessibility::{
        CUIAutomation, IUIAutomation, IUIAutomationValuePattern, TreeScope_Descendants,
        UIA_ControlTypePropertyId, UIA_EditControlTypeId, UIA_ValuePatternId,
    };
    use windows::core::Interface;

    unsafe {
        let init_hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let should_uninit = init_hr.is_ok();
        let res = (|| -> Option<String> {
            let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_ALL).ok()?;
            let root = uia.ElementFromHandle(HWND(hwnd as _)).ok()?;
            let condition = uia
                .CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(UIA_EditControlTypeId.0))
                .ok()?;
            let edits = root.FindAll(TreeScope_Descendants, &condition).ok()?;
            let len = edits.Length().ok()?.min(16);
            for i in 0..len {
                let Ok(elem) = edits.GetElement(i) else {
                    continue;
                };
                let Ok(pattern_obj) = elem.GetCurrentPattern(UIA_ValuePatternId) else {
                    continue;
                };
                let Ok(value_pattern) = pattern_obj.cast::<IUIAutomationValuePattern>() else {
                    continue;
                };
                let Ok(raw_bstr) = value_pattern.CurrentValue() else {
                    continue;
                };
                if let Some(url) = sanitize_browser_url(&raw_bstr.to_string()) {
                    return Some(url);
                }
            }
            None
        })();
        if should_uninit {
            CoUninitialize();
        }
        res
    }
}

fn read_or_clear_last_active_window_with<F>(is_alive: F) -> Option<serde_json::Value>
where
    F: FnOnce(isize) -> bool,
{
    let mut slot = last_active_window_slot().lock().ok()?;
    let info = slot.as_ref()?;
    if !is_alive(info.hwnd) {
        *slot = None;
        return None;
    }
    Some(info.to_active_window_json())
}

pub fn last_active_window_json() -> Option<serde_json::Value> {
    read_or_clear_last_active_window_with(is_window_handle_alive)
}

/// 模拟 Ctrl+C 捕获到的多态选区内容（文本 / 图像 / 文件列表）
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CapturedSelection {
    Text(String),
    Image(crate::clipboard::CapturedImage),
    Files(Vec<String>),
}

/// 判断类名是否属于 Windows 桌面或桌面图标视图
pub fn is_desktop_window_class(class_name: &str) -> bool {
    matches!(
        class_name,
        "Progman" | "WorkerW" | "SHELLDLL_DefView" | "SysListView32"
    )
}

/// 判断光标命中的窗口是否适合作为捕获目标（排除自身及系统任务栏托盘）
pub fn is_capturable_point_window(info: &WorkWindowInfo) -> bool {
    info.hwnd != 0
        && info.pid != std::process::id()
        && !matches!(
            info.class_name.as_str(),
            "Shell_TrayWnd"
                | "Shell_SecondaryTrayWnd"
                | "NotifyIconOverflowWindow"
                | "TopLevelWindowForOverflowXamlIsland"
                | "TaskListThumbnailWnd"
        )
}

/// 采集指定 HWND 的窗口类名、标题、矩形与所属进程名
pub fn window_info(hwnd: isize) -> Option<WorkWindowInfo> {
    if hwnd == 0 {
        return None;
    }
    unsafe {
        use windows_sys::Win32::Foundation::{CloseHandle, RECT};
        use windows_sys::Win32::System::Threading::{
            OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetClassNameW, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId,
        };
        let mut class_buf = [0u16; 256];
        let class_len = GetClassNameW(hwnd as _, class_buf.as_mut_ptr(), class_buf.len() as i32);
        let class_name = String::from_utf16_lossy(&class_buf[..class_len.max(0) as usize]);

        let mut title_buf = [0u16; 512];
        let title_len = GetWindowTextW(hwnd as _, title_buf.as_mut_ptr(), title_buf.len() as i32);
        let title = String::from_utf16_lossy(&title_buf[..title_len.max(0) as usize]);

        let mut rc: RECT = std::mem::zeroed();
        let rect = if GetWindowRect(hwnd as _, &mut rc) != 0 {
            (rc.left, rc.top, rc.right, rc.bottom)
        } else {
            (0, 0, 0, 0)
        };

        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd as _, &mut pid);
        let mut process_name = String::new();
        if pid != 0 {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if !handle.is_null() {
                let mut exe_buf = [0u16; 512];
                let mut exe_len = exe_buf.len() as u32;
                if QueryFullProcessImageNameW(handle, 0, exe_buf.as_mut_ptr(), &mut exe_len) != 0 {
                    let full = String::from_utf16_lossy(&exe_buf[..exe_len as usize]);
                    let file = std::path::Path::new(&full)
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or_default();
                    process_name = file.to_owned();
                }
                CloseHandle(handle);
            }
        }

        Some(WorkWindowInfo {
            hwnd,
            pid,
            class_name,
            title,
            process_name,
            rect,
            current_folder: None,
            current_browser_url: None,
        })
    }
}

/// 探测鼠标指针当前所在顶层窗口信息（WindowFromPoint + GA_ROOT）
pub fn work_window_at(point: Option<(i32, i32)>) -> Option<WorkWindowInfo> {
    let (x, y) = point?;
    unsafe {
        use windows_sys::Win32::Foundation::POINT;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetAncestor, WindowFromPoint, GA_ROOT,
        };
        let hit = WindowFromPoint(POINT { x, y });
        if hit.is_null() {
            return None;
        }
        let root = GetAncestor(hit, GA_ROOT);
        let target = if root.is_null() { hit } else { root };
        window_info(target as isize)
    }
}

/// 在模拟 Ctrl+C 前安全激活鼠标指针命中的目标窗口（例如置顶的 Snipaste 贴图窗）
pub fn focus_window_for_capture(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    if current_foreground() == hwnd {
        return true;
    }
    unsafe {
        use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            BringWindowToTop, GetWindowThreadProcessId, SetForegroundWindow,
        };
        let _ = SetForegroundWindow(hwnd as _);
        if current_foreground() != hwnd {
            let cur_tid = GetCurrentThreadId();
            let fg_hwnd = current_foreground();
            let fg_tid = if fg_hwnd != 0 {
                GetWindowThreadProcessId(fg_hwnd as _, std::ptr::null_mut())
            } else {
                0
            };
            if fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(cur_tid, fg_tid, 1) != 0 {
                let _ = BringWindowToTop(hwnd as _);
                let _ = SetForegroundWindow(hwnd as _);
                let _ = AttachThreadInput(cur_tid, fg_tid, 0);
            }
        }
    }
    for _ in 0..5 {
        if current_foreground() == hwnd {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    current_foreground() == hwnd
}

fn read_clipboard_text() -> Option<String> {
    crate::clipboard::read_raw_text()
}

fn restore_clipboard_text_if_sequence_matches(text: &str, expected_sequence: u32) -> bool {
    const CF_UNICODETEXT: u32 = 13;
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        use windows_sys::Win32::Foundation::GlobalFree;
        use windows_sys::Win32::System::DataExchange::{
            CloseClipboard, EmptyClipboard, GetClipboardSequenceNumber, OpenClipboard,
            SetClipboardData,
        };
        use windows_sys::Win32::System::Memory::{
            GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE,
        };
        let handle = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2);
        if handle.is_null() {
            return false;
        }
        let ptr = GlobalLock(handle) as *mut u16;
        if ptr.is_null() {
            let _ = GlobalFree(handle);
            return false;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
        GlobalUnlock(handle);

        if OpenClipboard(std::ptr::null_mut()) == 0 {
            let _ = GlobalFree(handle);
            return false;
        }
        if GetClipboardSequenceNumber() != expected_sequence {
            CloseClipboard();
            let _ = GlobalFree(handle);
            return false;
        }
        crate::clipboard::mute_self_write();
        EmptyClipboard();
        let restored = !SetClipboardData(CF_UNICODETEXT as u32, handle).is_null();
        if !restored {
            let _ = GlobalFree(handle);
        }
        CloseClipboard();
        crate::clipboard::sync_after_self_write();
        restored
    }
}

fn send_copy() {
    unsafe {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VK_CONTROL,
        };
        let key_event = |vk: u16, flags: u32| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        let inputs = [
            key_event(VK_CONTROL, 0),
            key_event(0x43, 0),
            key_event(0x43, KEYEVENTF_KEYUP),
            key_event(VK_CONTROL, KEYEVENTF_KEYUP),
        ];
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            std::mem::size_of::<INPUT>() as i32,
        );
    }
}

pub fn capture_selection() -> Option<String> {
    capture_selection_while(|| true)
}

/// 兼容旧调用点：仅返回捕获到的文本内容
pub fn capture_selection_while(allowed: impl Fn() -> bool) -> Option<String> {
    match capture_selection_payload_while(allowed) {
        Some(CapturedSelection::Text(text)) => Some(text),
        _ => None,
    }
}

/// 通过「等待修饰键释放 → 记录剪贴板序列号 → SendInput 发送 Ctrl+C → 轮询序列号变化」
/// 通用于所有支持 Ctrl+C 的第三方窗口（如浏览器文本、Snipaste 贴图图像、复制文件等）。
pub fn capture_selection_payload_while(allowed: impl Fn() -> bool) -> Option<CapturedSelection> {
    if !allowed() {
        return None;
    }
    let started = std::time::Instant::now();
    unsafe {
        use windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber;
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            GetAsyncKeyState, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
        };
        // 等待用户松开热键修饰符，防止 Ctrl+C 变成 Ctrl+Alt+Shift+C（按真实时间截止，避免 Windows 15.6ms 定时器粒度放大）
        let modifiers = [VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN];
        let modifier_deadline = std::time::Instant::now() + std::time::Duration::from_millis(250);
        while std::time::Instant::now() < modifier_deadline {
            if !allowed() {
                return None;
            }
            let held = modifiers
                .iter()
                .any(|key| GetAsyncKeyState(*key as i32) as u16 & 0x8000 != 0);
            if !held {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        if std::env::var_os("WT_PANEL_TIMING").is_some() {
            eprintln!("timing: modifier-wait={:?}", started.elapsed());
        }
        let _clipboard_mute = crate::clipboard::begin_internal_capture();
        let backup = read_clipboard_text();
        if std::env::var_os("WT_PANEL_TIMING").is_some() {
            eprintln!("timing: backup-read={:?}", started.elapsed());
        }
        let before = GetClipboardSequenceNumber();
        if !allowed() {
            return None;
        }
        send_copy();
        let mut captured: Option<CapturedSelection> = None;
        let mut observed_sequence: Option<u32> = None;
        // 按真实时钟截止最多等待 160ms（避免固定次数 sleep 在 Windows 15.6ms tick 下膨胀到 ~400ms，同时兼容 Snipaste 大图写入）
        let copy_deadline = std::time::Instant::now() + std::time::Duration::from_millis(160);
        while std::time::Instant::now() < copy_deadline {
            if !allowed() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
            if GetClipboardSequenceNumber() != before {
                // Qt / Snipaste 可能先 EmptyClipboard 再延迟提交图像数据，短重试最多 4 次
                for attempt in 0..4 {
                    let seq_before_read = GetClipboardSequenceNumber();
                    if let Some(paths) = crate::clipboard::read_files() {
                        if !paths.is_empty() {
                            if GetClipboardSequenceNumber() == seq_before_read {
                                observed_sequence = Some(seq_before_read);
                            }
                            captured = Some(CapturedSelection::Files(paths));
                            break;
                        }
                    }
                    if let Some(img) = crate::clipboard::capture_clipboard_image_to_temp() {
                        if GetClipboardSequenceNumber() == seq_before_read {
                            observed_sequence = Some(seq_before_read);
                        }
                        captured = Some(CapturedSelection::Image(img));
                        break;
                    }
                    if let Some(text) = read_clipboard_text() {
                        if !text.trim().is_empty() {
                            if GetClipboardSequenceNumber() == seq_before_read {
                                observed_sequence = Some(seq_before_read);
                            }
                            captured = Some(CapturedSelection::Text(text));
                            break;
                        }
                    }
                    if attempt < 3 && allowed() {
                        std::thread::sleep(std::time::Duration::from_millis(15));
                    }
                }
                break;
            }
        }
        if captured.is_some() {
            if let (Some(old_text), Some(expected_seq)) = (&backup, observed_sequence) {
                restore_clipboard_text_if_sequence_matches(old_text, expected_seq);
            }
        }
        if std::env::var_os("WT_PANEL_TIMING").is_some() {
            eprintln!(
                "timing: copy-total={:?} hit={}",
                started.elapsed(),
                captured.is_some()
            );
        }
        captured
    }
}

#[cfg(test)]
mod capture_tests {
    #[test]
    fn cancelled_capture_returns_before_any_native_copy_work() {
        assert_eq!(super::capture_selection_while(|| false), None);
        assert_eq!(super::capture_selection_payload_while(|| false), None);
    }
}

#[cfg(test)]
mod active_window_slot_tests {
    use super::*;

    #[test]
    fn last_active_window_clears_slot_when_window_becomes_invalid() {
        clear_last_active_window();
        {
            let mut slot = last_active_window_slot().lock().unwrap();
            *slot = Some(WorkWindowInfo {
                hwnd: 0x1234,
                pid: 4242,
                class_name: "Chrome_WidgetWin_1".into(),
                title: "Editor".into(),
                process_name: "Code.exe".into(),
                rect: (0, 0, 1280, 720),
                current_folder: None,
                current_browser_url: None,
            });
        }
        // 窗口有效时正常返回快照
        let alive = read_or_clear_last_active_window_with(|hwnd| hwnd == 0x1234);
        assert_eq!(alive.as_ref().and_then(|v| v["processName"].as_str()), Some("Code.exe"));

        // 模拟 IsWindow 返回 false：必须返回 None 且清空槽位
        assert!(read_or_clear_last_active_window_with(|_| false).is_none());
        // 槽位已清空，后续即使探针返回 true 也不得复现旧快照
        assert!(read_or_clear_last_active_window_with(|_| true).is_none());
    }

    #[test]
    fn sanitize_browser_url_strips_query_and_hash_and_rejects_non_http() {
        assert_eq!(
            sanitize_browser_url("https://example.com/search?q=secret_token#section1"),
            Some("https://example.com/search".to_owned())
        );
        assert_eq!(
            sanitize_browser_url("http://localhost:3000/docs/api?token=abc"),
            Some("http://localhost:3000/docs/api".to_owned())
        );
        assert_eq!(sanitize_browser_url("file:///C:/Windows/win.ini"), None);
        assert_eq!(sanitize_browser_url("javascript:alert(1)"), None);
    }

    #[test]
    fn context_probe_enforces_timeout_and_non_explorer_returns_none() {
        assert!(!is_explorer_window("notepad", "Notepad"));
        assert!(!is_explorer_window("explorer", "Progman"));
        assert!(is_explorer_window("explorer", "CabinetWClass"));

        let seq = active_window_probe_seq().fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        // 模拟超时超过 500ms（测试用 30ms 窗口等待 120ms 任务）
        let timed_out = probe_with_timeout(
            std::time::Duration::from_millis(30),
            seq,
            || {
                std::thread::sleep(std::time::Duration::from_millis(120));
                (Some("D:\\Late".into()), None)
            },
        );
        assert_eq!(timed_out, None);

        // 正常快返回
        let ok = probe_with_timeout(
            std::time::Duration::from_millis(200),
            seq,
            || (Some("D:\\Workspace".into()), None),
        );
        assert_eq!(ok, Some((Some("D:\\Workspace".into()), None)));
    }
}
