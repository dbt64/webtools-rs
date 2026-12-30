//! Win32 窗口定位、无动画/无抢焦 hook、显窗与窗口交接、Super Panel 布局。

use crate::*;

std::thread_local! {
    static SURFACE_CREATE_HOOK: std::cell::Cell<windows_sys::Win32::UI::WindowsAndMessaging::HHOOK> =
        const { std::cell::Cell::new(std::ptr::null_mut()) };
    static SURFACE_SHOW_HOOK: std::cell::Cell<windows_sys::Win32::UI::WindowsAndMessaging::HHOOK> =
        const { std::cell::Cell::new(std::ptr::null_mut()) };
}

/// Centre horizontally on the monitor under the cursor, a fifth of the way down.
pub fn place_launcher_now() {
    place_launcher();
}

/// 触发整窗 Win32 WM_PAINT 失效，避免 Slint software 渲染器在窗口高度变化后出现局部脏区透明缺口
pub fn invalidate_launcher_window() {
    unsafe {
        use windows_sys::Win32::Graphics::Gdi::InvalidateRect;
        let hwnd = window_by_title("WebTools Launcher");
        if hwnd != 0 {
            InvalidateRect(hwnd as _, std::ptr::null(), 0);
        }
    }
}

/// Disable per-window DWM transitions so showing and hiding the launcher surfaces is immediate.
pub fn disable_window_transitions(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    unsafe {
        use windows_sys::Win32::Graphics::Dwm::{
            DwmSetWindowAttribute, DWMWA_TRANSITIONS_FORCEDISABLED,
        };
        let disabled: i32 = 1;
        DwmSetWindowAttribute(
            hwnd as _,
            DWMWA_TRANSITIONS_FORCEDISABLED as u32,
            (&disabled as *const i32).cast(),
            std::mem::size_of::<i32>() as u32,
        ) >= 0
    }
}

/// Reveal the authenticated Electron target and hide the current Slint surface
/// in one Win32 batch, matching the WPF window handoff path.
pub fn show_target_and_hide_surface(target: u64, expected_process_id: u32, source: isize) -> bool {
    if target == 0 {
        return false;
    }
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            BeginDeferWindowPos, DeferWindowPos, EndDeferWindowPos, GetWindowLongPtrW,
            GetWindowThreadProcessId, IsIconic, IsWindow, SetForegroundWindow,
            SetLayeredWindowAttributes, ShowWindow, GWL_EXSTYLE, LWA_ALPHA, SWP_HIDEWINDOW,
            SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER,
            SWP_SHOWWINDOW, SW_SHOWNOACTIVATE,
        };

        let target = target as usize as windows_sys::Win32::Foundation::HWND;
        if IsWindow(target) == 0 {
            return false;
        }
        let mut process_id = 0;
        GetWindowThreadProcessId(target, &mut process_id);
        if process_id != expected_process_id {
            return false;
        }
        const WS_EX_LAYERED_STYLE: isize = 0x0008_0000;
        const WS_EX_NOACTIVATE_STYLE: isize = 0x0800_0000;
        let ex_style = GetWindowLongPtrW(target, GWL_EXSTYLE);
        // 非 layered 窗口（如无壳直开悬浮窗）本身即为不透明，调用 SetLayeredWindowAttributes 会返回 0 导致交接误判失败。
        if (ex_style & WS_EX_LAYERED_STYLE) != 0
            && SetLayeredWindowAttributes(target, 0, u8::MAX, LWA_ALPHA) == 0
        {
            return false;
        }
        let _ = disable_window_transitions(target as isize);
        if IsIconic(target) != 0 {
            ShowWindow(target, SW_SHOWNOACTIVATE);
        }

        let hide_source = source != 0 && source != target as isize;
        let mut batch = BeginDeferWindowPos(if hide_source { 2 } else { 1 });
        if batch.is_null() {
            return false;
        }
        batch = DeferWindowPos(
            batch,
            target,
            std::ptr::null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW | SWP_NOOWNERZORDER,
        );
        if batch.is_null() {
            return false;
        }
        if hide_source {
            let source = source as usize as windows_sys::Win32::Foundation::HWND;
            if IsWindow(source) == 0 {
                return false;
            }
            batch = DeferWindowPos(
                batch,
                source,
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_HIDEWINDOW,
            );
            if batch.is_null() {
                return false;
            }
        }
        if EndDeferWindowPos(batch) == 0 {
            return false;
        }
        // Keep the batched reveal non-activating, then explicitly focus the
        // target after the source surface is hidden. When invoked from a
        // WS_EX_NOACTIVATE surface (Super Panel) or alongside topmost pins
        // (e.g. Snipaste), grant foreground allowance and briefly pair input
        // queues if Win32 foreground lock blocks direct activation.
        if (ex_style & WS_EX_NOACTIVATE_STYLE) == 0 {
            use windows_sys::Win32::{
                System::Threading::{AttachThreadInput, GetCurrentThreadId},
                UI::WindowsAndMessaging::{
                    AllowSetForegroundWindow, BringWindowToTop, GetForegroundWindow,
                },
            };
            let _ = AllowSetForegroundWindow(expected_process_id);
            let _ = BringWindowToTop(target);
            if SetForegroundWindow(target) == 0 || GetForegroundWindow() != target {
                let current_thread = GetCurrentThreadId();
                let foreground_hwnd = GetForegroundWindow();
                let foreground_thread = if foreground_hwnd.is_null() {
                    0
                } else {
                    GetWindowThreadProcessId(foreground_hwnd, std::ptr::null_mut())
                };
                if foreground_thread != 0
                    && foreground_thread != current_thread
                    && AttachThreadInput(current_thread, foreground_thread, 1) != 0
                {
                    let _ = AllowSetForegroundWindow(expected_process_id);
                    let _ = BringWindowToTop(target);
                    let _ = SetForegroundWindow(target);
                    let _ = AttachThreadInput(current_thread, foreground_thread, 0);
                }
            }
        }
        true
    }
}

#[test]
fn floating_handoff_shows_real_noactivate_hwnd_without_taking_foreground() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, GetForegroundWindow, IsWindowVisible,
        WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
    };
    unsafe {
        let target = CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, windows_sys::w!("STATIC"), std::ptr::null(),
            WS_POPUP, 0, 0, 1, 1, std::ptr::null_mut(), std::ptr::null_mut(),
            std::ptr::null_mut(), std::ptr::null(),
        );
        assert!(!target.is_null());
        let shown = show_target_and_hide_surface(target as u64, std::process::id(), 0);
        let visible = IsWindowVisible(target) != 0;
        let took_focus = GetForegroundWindow() == target;
        DestroyWindow(target);
        assert!(shown && visible);
        assert!(!took_focus);
    }
}

/// Keep the flag in winit's own window state, before HWND creation. Patching
/// GWL_EXSTYLE alone is overwritten when winit later updates its window flags.
pub fn native_backend(renderer: &str) -> slint::BackendSelector {
    use slint::winit_030::winit::platform::windows::WindowAttributesExtWindows;
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name(renderer.into())
        // Slint assigns component titles after this hook. All windows in this
        // native shell are resident surfaces; Electron runs in another process.
        .with_winit_window_attributes_hook(|attributes| attributes.with_skip_taskbar(true))
}

/// Apply the panel's native semantics while its HWND is still hidden.
pub fn prepare_panel_window_before_show(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    let disabled = disable_window_transitions(hwnd);
    unsafe { apply_panel_noactivate_style(hwnd as _) };
    position_panel_hwnd(hwnd);
    disabled
}

/// Position a newly-created panel HWND before it becomes visible. Winit creates
/// the window at its default origin; moving it only after `show()` produces a
/// visible top-left flash on the first invocation.
fn position_panel_hwnd(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    unsafe {
        use windows_sys::Win32::{
            Foundation::POINT,
            Graphics::Gdi::{
                GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
            },
            UI::WindowsAndMessaging::{
                GetCursorPos, GetWindowRect, SetWindowPos, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOSIZE,
            },
        };
        let mut cursor = POINT { x: 0, y: 0 };
        if GetCursorPos(&mut cursor) == 0 {
            return;
        }
        let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return;
        }
        let mut rect = std::mem::zeroed();
        if GetWindowRect(hwnd as _, &mut rect) == 0 {
            return;
        }
        let work = info.rcWork;
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        if width <= 0 || height <= 0 {
            return;
        }
        let gap = 12;
        let x = (cursor.x - width / 2).clamp(work.left, (work.right - width).max(work.left));
        let y = if cursor.y + gap + height <= work.bottom {
            cursor.y + gap
        } else {
            cursor.y - gap - height
        }
        .clamp(work.top, (work.bottom - height).max(work.top));
        SetWindowPos(
            hwnd as _,
            HWND_TOPMOST,
            x,
            y,
            0,
            0,
            SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

/// Keep panel activation styles from the pre-create callback, and set DWM
/// transitions after HWND creation but before Windows processes the first show.
pub fn arm_surface_window_show_hook() -> bool {
    unsafe {
        use windows_sys::Win32::{
            System::Threading::GetCurrentThreadId,
            UI::WindowsAndMessaging::{SetWindowsHookExW, WH_CALLWNDPROC, WH_CBT},
        };
        let thread_id = GetCurrentThreadId();
        let create_hook = SetWindowsHookExW(
            WH_CBT,
            Some(surface_window_create_hook),
            std::ptr::null_mut(),
            thread_id,
        );
        let show_hook = SetWindowsHookExW(
            WH_CALLWNDPROC,
            Some(surface_window_show_hook),
            std::ptr::null_mut(),
            thread_id,
        );
        if create_hook.is_null() || show_hook.is_null() {
            if !create_hook.is_null() {
                windows_sys::Win32::UI::WindowsAndMessaging::UnhookWindowsHookEx(create_hook);
            }
            if !show_hook.is_null() {
                windows_sys::Win32::UI::WindowsAndMessaging::UnhookWindowsHookEx(show_hook);
            }
            return false;
        }
        SURFACE_CREATE_HOOK.with(|slot| {
            let previous = slot.replace(create_hook);
            if !previous.is_null() {
                windows_sys::Win32::UI::WindowsAndMessaging::UnhookWindowsHookEx(previous);
            }
        });
        SURFACE_SHOW_HOOK.with(|slot| {
            let previous = slot.replace(show_hook);
            if !previous.is_null() {
                windows_sys::Win32::UI::WindowsAndMessaging::UnhookWindowsHookEx(previous);
            }
        });
        true
    }
}

/// Cancel a pending hook if surface creation or presentation is abandoned.
pub fn cancel_surface_window_show_hook() {
    SURFACE_CREATE_HOOK.with(|slot| {
        let hook = slot.replace(std::ptr::null_mut());
        if !hook.is_null() {
            unsafe { windows_sys::Win32::UI::WindowsAndMessaging::UnhookWindowsHookEx(hook) };
        }
    });
    SURFACE_SHOW_HOOK.with(|slot| {
        let hook = slot.replace(std::ptr::null_mut());
        if !hook.is_null() {
            unsafe { windows_sys::Win32::UI::WindowsAndMessaging::UnhookWindowsHookEx(hook) };
        }
    });
}

unsafe extern "system" fn surface_window_create_hook(
    code: i32,
    wparam: windows_sys::Win32::Foundation::WPARAM,
    lparam: windows_sys::Win32::Foundation::LPARAM,
) -> windows_sys::Win32::Foundation::LRESULT {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, UnhookWindowsHookEx, CBT_CREATEWNDW, HCBT_CREATEWND,
    };

    let hook = SURFACE_CREATE_HOOK.with(|slot| slot.get());
    let mut matched_surface = false;
    if code == HCBT_CREATEWND as i32 && lparam != 0 {
        let create = &*(lparam as *const CBT_CREATEWNDW);
        if !create.lpcs.is_null() && (*create.lpcs).hwndParent.is_null() {
            let title = (*create.lpcs).lpszName;
            let matched_panel = wide_string_equals(title, "WebTools Super Panel");
            let matched_launcher = wide_string_equals(title, "WebTools Launcher");
            matched_surface = matched_panel || matched_launcher;
            if matched_panel {
                apply_panel_noactivate_style(wparam as _);
            }
        }
    }

    let result = CallNextHookEx(hook, code, wparam, lparam);
    if matched_surface && !hook.is_null() {
        SURFACE_CREATE_HOOK.with(|slot| slot.set(std::ptr::null_mut()));
        UnhookWindowsHookEx(hook);
    }
    result
}

unsafe extern "system" fn surface_window_show_hook(
    code: i32,
    wparam: windows_sys::Win32::Foundation::WPARAM,
    lparam: windows_sys::Win32::Foundation::LPARAM,
) -> windows_sys::Win32::Foundation::LRESULT {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, UnhookWindowsHookEx, CWPSTRUCT, WM_SHOWWINDOW,
    };

    let hook = SURFACE_SHOW_HOOK.with(|slot| slot.get());
    let mut matched_surface = false;
    if code >= 0 && lparam != 0 {
        let message = &*(lparam as *const CWPSTRUCT);
        if message.message == WM_SHOWWINDOW && message.wParam != 0 {
            let title = window_title(message.hwnd);
            let matched_panel = title == "WebTools Super Panel";
            let matched_launcher = title == "WebTools Launcher";
            matched_surface = matched_panel || matched_launcher;
            if matched_panel {
                prepare_panel_window_before_show(message.hwnd as isize);
            } else if matched_launcher {
                disable_window_transitions(message.hwnd as isize);
            }
        }
    }

    let result = CallNextHookEx(hook, code, wparam, lparam);
    if matched_surface && !hook.is_null() {
        SURFACE_SHOW_HOOK.with(|slot| slot.set(std::ptr::null_mut()));
        UnhookWindowsHookEx(hook);
    }
    result
}

unsafe fn window_title(hwnd: windows_sys::Win32::Foundation::HWND) -> String {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowTextW;
    let mut buffer = [0u16; 128];
    let length = GetWindowTextW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32);
    String::from_utf16_lossy(&buffer[..length.max(0) as usize])
}

unsafe fn wide_string_equals(value: windows_sys::core::PCWSTR, expected: &str) -> bool {
    if value.is_null() || (value as usize) <= u16::MAX as usize {
        return false;
    }
    for (index, unit) in expected.encode_utf16().enumerate() {
        if *value.add(index) != unit {
            return false;
        }
    }
    *value.add(expected.encode_utf16().count()) == 0
}

unsafe fn apply_panel_noactivate_style(hwnd: windows_sys::Win32::Foundation::HWND) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowLongPtrW, GWL_EXSTYLE,
    };
    const WS_EX_NOACTIVATE: isize = 0x0800_0000;
    const WS_EX_TOOLWINDOW: isize = 0x0000_0080;
    const WS_EX_TOPMOST: isize = 0x0000_0008;
    let current = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
    SetWindowLongPtrW(
        hwnd,
        GWL_EXSTYLE,
        current | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
    );
}

fn place_launcher() {
    unsafe {
        use windows_sys::Win32::Foundation::POINT;
        use windows_sys::Win32::Graphics::Gdi::{
            GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetCursorPos, SetWindowPos, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOSIZE,
        };
        let hwnd = window_by_title("WebTools Launcher");
        if hwnd == 0 {
            return;
        }
        let mut point = POINT { x: 0, y: 0 };
        if GetCursorPos(&mut point) == 0 {
            return;
        }
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return;
        }
        let (width, height) = window_size(hwnd);
        let work = info.rcWork;
        let work_width = work.right - work.left;
        let work_height = work.bottom - work.top;
        let x = work.left + (work_width - width) / 2;
        let y = work.top + (work_height - height) * 22 / 100;
        // Match WPF MainWindow.Topmost=true on every show. Keeping NOACTIVATE here
        // preserves the separate foreground activation performed by the controller.
        SetWindowPos(
            hwnd as _,
            HWND_TOPMOST,
            x,
            y,
            0,
            0,
            SWP_NOSIZE | SWP_NOACTIVATE,
        );
        if std::env::var("WT_PLACE_DEBUG").is_ok() {
            eprintln!("place: work={work_width}x{work_height} at ({},{}) window={width}x{height} -> ({x},{y})", work.left, work.top);
        }
    }
}

/// 强制通知任意顶层 HWND 整窗重绘（用于软件渲染器高度变换后消除局部残缺）
pub fn invalidate_window(hwnd: isize) {
    if hwnd != 0 {
        unsafe {
            windows_sys::Win32::Graphics::Gdi::InvalidateRect(hwnd as _, std::ptr::null(), 0);
        }
    }
}

pub fn current_foreground() -> isize {
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow() as isize }
}

pub fn allow_foreground_process(process_id: u32) -> bool {
    if process_id == 0 {
        return false;
    }
    let allowed = unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(process_id) != 0
    };
    if std::env::var("WT_FOCUS_TRACE").is_ok() {
        eprintln!("focus: allow-process pid={process_id} allowed={allowed}");
    }
    allowed
}

pub fn restore_foreground(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    let (requested, foreground) = unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetForegroundWindow, SetForegroundWindow,
        };
        let requested = SetForegroundWindow(hwnd as _) != 0;
        (requested, GetForegroundWindow() as isize)
    };
    let active = requested && foreground == hwnd;
    if std::env::var("WT_FOCUS_TRACE").is_ok() {
        eprintln!("focus: hwnd=0x{hwnd:x} requested={requested} foreground=0x{foreground:x} active={active}");
    }
    active
}

/// Launcher activation is not complete until its UI thread owns keyboard focus.
/// Foreground ownership alone can be true after startup/window handoff while
/// GetFocus() is null. Only operate on our own UI-thread HWND.
pub fn focus_launcher_window(hwnd: isize) -> bool {
    unsafe {
        use windows_sys::Win32::{
            System::Threading::{AttachThreadInput, GetCurrentThreadId},
            UI::{Input::KeyboardAndMouse::{GetFocus, SetFocus},
                WindowsAndMessaging::{GetWindowThreadProcessId, IsWindowVisible, SetForegroundWindow}},
        };
        let current_thread = GetCurrentThreadId();
        if hwnd == 0 || GetWindowThreadProcessId(hwnd as _, std::ptr::null_mut()) != current_thread
            || IsWindowVisible(hwnd as _) == 0 { return false; }
        if current_foreground() != hwnd {
            SetForegroundWindow(hwnd as _);
            if current_foreground() != hwnd {
                // A tray startup or asynchronous Manager roundtrip may not retain
                // the hotkey's foreground allowance. Pair this short attachment;
                // never keep another application's input queue attached.
                let foreground_thread = GetWindowThreadProcessId(current_foreground() as _, std::ptr::null_mut());
                if foreground_thread != 0 && foreground_thread != current_thread
                    && AttachThreadInput(current_thread, foreground_thread, 1) != 0 {
                    SetForegroundWindow(hwnd as _);
                    AttachThreadInput(current_thread, foreground_thread, 0);
                }
            }
        }
        if current_foreground() != hwnd { return false; }
        SetFocus(hwnd as _);
        current_foreground() == hwnd && GetFocus() as isize == hwnd
    }
}

pub fn panel_noactivate() {
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        let hwnd = window_by_title("WebTools Super Panel");
        if hwnd == 0 {
            return;
        }
        let current = GetWindowLongPtrW(hwnd as _, GWL_EXSTYLE);
        apply_panel_noactivate_style(hwnd as _);
        let wanted = GetWindowLongPtrW(hwnd as _, GWL_EXSTYLE);
        SetWindowPos(
            hwnd as _,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_FRAMECHANGED | SWP_NOACTIVATE,
        );
        // NOTE: hide/show without activation blanks the software-rendered surface,
        // so we keep the window mapped and just refuse activation instead.
        if std::env::var("WT_PANEL_DEBUG").is_ok() {
            eprintln!("panel: exstyle {current:#x} -> {wanted:#x}");
        }
    }
}

/// Put the panel next to the cursor, flipping above it when there is no room below.
pub fn panel_place() {
    unsafe {
        use windows_sys::Win32::Foundation::POINT;
        use windows_sys::Win32::Graphics::Gdi::{
            GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetCursorPos, GetWindowRect, SetWindowPos, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOSIZE,
        };
        let hwnd = window_by_title("WebTools Super Panel");
        if hwnd == 0 {
            return;
        }
        let mut rect: windows_sys::Win32::Foundation::RECT = std::mem::zeroed();
        GetWindowRect(hwnd as _, &mut rect);
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        let mut cursor = POINT { x: 0, y: 0 };
        GetCursorPos(&mut cursor);
        let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(monitor, &mut info);
        let work = info.rcWork;
        let gap = 16;
        let mut x = cursor.x + gap;
        let mut y = cursor.y + gap;
        if x + width > work.right {
            x = cursor.x - width - gap;
        }
        if y + height > work.bottom {
            y = cursor.y - height - gap;
        }
        x = x.max(work.left).min(work.right - width);
        y = y.max(work.top).min(work.bottom - height);
        SetWindowPos(
            hwnd as _,
            HWND_TOPMOST,
            x,
            y,
            0,
            0,
            SWP_NOACTIVATE | SWP_NOSIZE,
        );
        if std::env::var("WT_PANEL_DEBUG").is_ok() {
            eprintln!(
                "panel: cursor=({},{}) size={width}x{height} -> ({x},{y}) work={}x{}",
                cursor.x,
                cursor.y,
                work.right - work.left,
                work.bottom - work.top
            );
        }
    }
}

/// Capture the cursor once when the panel trigger is handled. Later layout passes
/// must reuse this point instead of following subsequent pointer movement.
pub fn cursor_position() -> Option<(i32, i32)> {
    unsafe {
        use windows_sys::Win32::Foundation::POINT;
        use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;
        let mut point = POINT { x: 0, y: 0 };
        (GetCursorPos(&mut point) != 0).then_some((point.x, point.y))
    }
}

/// Apply WPF work-area bounds and place the actual panel at the trigger position.
pub fn prepare_panel(panel: &SuperPanel, anchor: Option<(i32, i32)>) {
    unsafe {
        use windows_sys::Win32::{Foundation::POINT, Graphics::Gdi::*, UI::WindowsAndMessaging::*};
        let hwnd = window_by_title("WebTools Super Panel");
        if hwnd == 0 {
            return;
        }
        panel_noactivate();
        let Some((x, y)) = anchor else {
            return;
        };
        let point = POINT { x, y };
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return;
        }
        let scale = panel.window().scale_factor().max(0.5);
        let work = info.rcWork;
        panel.set_available_width(
            ((work.right - work.left) as f32 / scale - 16.0).clamp(1.0, 330.0),
        );
        panel.set_available_height(
            ((work.bottom - work.top) as f32 / scale - 16.0).clamp(1.0, 560.0),
        );
        let mut rect = std::mem::zeroed();
        if GetWindowRect(hwnd as _, &mut rect) == 0 {
            return;
        }
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        let x = (point.x - width / 2).clamp(work.left, (work.right - width).max(work.left));
        let gap = (12.0 * scale).round() as i32;
        let y = if point.y + gap + height <= work.bottom {
            point.y + gap
        } else {
            point.y - gap - height
        };
        let y = y.clamp(work.top, (work.bottom - height).max(work.top));
        SetWindowPos(
            hwnd as _,
            HWND_TOPMOST,
            x,
            y,
            0,
            0,
            SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}
