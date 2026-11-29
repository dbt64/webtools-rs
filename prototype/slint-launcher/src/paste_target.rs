//! The application and input control that owned focus before a quick surface.
use windows_sys::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct PasteTarget {
    pub window: isize,
    process: u32,
    thread: u32,
    focus: isize,
}

fn input_ready(window: isize, expected_focus: isize, foreground: isize, focus: isize) -> bool {
    foreground == window && focus != 0 && (expected_focus == 0 || focus == expected_focus)
}

/// 现代浏览器 / Electron / VS Code 等进程内自绘焦点的应用可能不暴露独立 Win32 hwndFocus，
/// 或在重新激活时重建子控件句柄；仅当不存在明确切换的另一子控件句柄，且目标顶层窗口稳定前台 >= 80ms 时允许继续粘贴。
fn modern_foreground_fallback_ready(
    window: isize,
    expected_focus: isize,
    foreground: isize,
    focus: isize,
    stable_foreground_ms: u128,
) -> bool {
    if expected_focus != 0 && focus != 0 && focus != expected_focus {
        return false;
    }
    window != 0 && foreground == window && stable_foreground_ms >= 80
}

fn should_capture_target_pid(
    window: isize,
    thread: u32,
    process: u32,
    own_pid: u32,
    excluded_pid: Option<u32>,
    class_name: &str,
) -> bool {
    if window == 0 || thread == 0 || process == 0 || process == own_pid {
        return false;
    }
    if excluded_pid == Some(process) {
        return false;
    }
    !matches!(
        class_name,
        "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "NotifyIconOverflowWindow"
            | "TopLevelWindowForOverflowXamlIsland"
    )
}

fn window_class_name(window: isize) -> String {
    let mut buf = [0u16; 128];
    let len = unsafe { GetClassNameW(window as _, buf.as_mut_ptr(), buf.len() as i32) };
    String::from_utf16_lossy(&buf[..len.max(0) as usize])
}

impl PasteTarget {
    pub fn capture(window: isize) -> Option<Self> {
        Self::capture_excluding(window, None)
    }

    /// 记录触发 WebTools 前的外部活动窗口，同时排除 WebTools 与 Electron 自身窗口及任务栏。
    pub fn capture_excluding(window: isize, excluded_pid: Option<u32>) -> Option<Self> {
        let mut process = 0;
        let thread = unsafe { GetWindowThreadProcessId(window as _, &mut process) };
        let class_name = if window != 0 {
            window_class_name(window)
        } else {
            String::new()
        };
        if !should_capture_target_pid(
            window,
            thread,
            process,
            std::process::id(),
            excluded_pid,
            &class_name,
        ) {
            return None;
        }
        let mut info: GUITHREADINFO = unsafe { std::mem::zeroed() };
        info.cbSize = std::mem::size_of::<GUITHREADINFO>() as u32;
        let focus = if unsafe { GetGUIThreadInfo(thread, &mut info) } != 0 {
            info.hwndFocus as isize
        } else {
            0
        };
        Some(Self {
            window,
            process,
            thread,
            focus,
        })
    }

    pub fn paste_text(self, text: &str) -> bool {
        self.activate_and_paste(|| crate::clipboard::set_text(text))
    }

    /// 保持当前系统剪贴板中的图像或文件列表，直接激活原活动窗口并发送 Ctrl+V。
    pub fn paste_current_clipboard(self) -> bool {
        self.activate_and_paste(|| true)
    }

    fn activate_and_paste(self, prepare_clipboard: impl FnOnce() -> bool) -> bool {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
        let mut process = 0;
        if self.window == 0
            || unsafe { IsWindow(self.window as _) } == 0
            || unsafe { IsIconic(self.window as _) } != 0
            || unsafe { GetWindowThreadProcessId(self.window as _, &mut process) } != self.thread
            || process != self.process
        {
            return false;
        }

        let _ = crate::visual::focus_window_for_capture(self.window);
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(450);
        let mut foreground_since: Option<std::time::Instant> = None;
        let mut retried_focus = false;
        loop {
            let fg = crate::visual::current_foreground();
            if fg == self.window {
                let since = *foreground_since.get_or_insert_with(std::time::Instant::now);
                let mut info: GUITHREADINFO = unsafe { std::mem::zeroed() };
                info.cbSize = std::mem::size_of::<GUITHREADINFO>() as u32;
                let focus_hwnd = if unsafe { GetGUIThreadInfo(self.thread, &mut info) } != 0 {
                    info.hwndFocus as isize
                } else {
                    0
                };
                if input_ready(self.window, self.focus, fg, focus_hwnd)
                    || modern_foreground_fallback_ready(
                        self.window,
                        self.focus,
                        fg,
                        focus_hwnd,
                        since.elapsed().as_millis(),
                    )
                {
                    break;
                }
            } else {
                foreground_since = None;
                if !retried_focus
                    && deadline
                        .saturating_duration_since(std::time::Instant::now())
                        .as_millis()
                        < 260
                {
                    retried_focus = true;
                    let _ = crate::visual::focus_window_for_capture(self.window);
                }
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        // 等待触发快捷键的修饰键释放，避免 Alt+1..9 或热键触发粘贴时误发为 Ctrl+Alt+V
        let modifiers = [VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN];
        for _ in 0..25 {
            let held = modifiers
                .iter()
                .any(|key| unsafe { GetAsyncKeyState(*key as i32) as u16 & 0x8000 != 0 });
            if !held {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        if !prepare_clipboard() || crate::visual::current_foreground() != self.window {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(30));
        if crate::visual::current_foreground() != self.window {
            return false;
        }
        if self.focus != 0 {
            let mut info: GUITHREADINFO = unsafe { std::mem::zeroed() };
            info.cbSize = std::mem::size_of::<GUITHREADINFO>() as u32;
            if unsafe { GetGUIThreadInfo(self.thread, &mut info) } != 0 {
                let focus_hwnd = info.hwndFocus as isize;
                if focus_hwnd != 0 && focus_hwnd != self.focus {
                    return false;
                }
            }
        }
        let key = |vk, flags| INPUT {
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
            key(VK_CONTROL, 0),
            key(b'V' as u16, 0),
            key(b'V' as u16, KEYEVENTF_KEYUP),
            key(VK_CONTROL, KEYEVENTF_KEYUP),
        ];
        unsafe {
            SendInput(
                inputs.len() as u32,
                inputs.as_ptr(),
                std::mem::size_of::<INPUT>() as i32,
            ) == inputs.len() as u32
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{input_ready, modern_foreground_fallback_ready, should_capture_target_pid};

    #[test]
    fn foreground_without_the_original_input_focus_is_not_ready_for_paste() {
        assert!(!input_ready(10, 11, 10, 0));
        assert!(!input_ready(10, 11, 10, 12));
        assert!(!input_ready(10, 11, 20, 11));
        assert!(input_ready(10, 11, 10, 11));
        assert!(!input_ready(10, 0, 10, 0));
        assert!(input_ready(10, 0, 10, 11));
    }

    #[test]
    fn excludes_electron_host_and_taskbar_and_supports_modern_foreground_fallback() {
        assert!(!should_capture_target_pid(100, 1, 500, 500, None, "Notepad"));
        assert!(!should_capture_target_pid(100, 1, 600, 500, Some(600), "Chrome_WidgetWin_1"));
        assert!(!should_capture_target_pid(100, 1, 700, 500, Some(600), "Shell_TrayWnd"));
        assert!(should_capture_target_pid(100, 1, 700, 500, Some(600), "Chrome_WidgetWin_1"));

        assert!(!modern_foreground_fallback_ready(10, 0, 10, 0, 40));
        assert!(!modern_foreground_fallback_ready(10, 0, 20, 0, 120));
        assert!(modern_foreground_fallback_ready(10, 0, 10, 0, 80));
        assert!(modern_foreground_fallback_ready(10, 11, 10, 0, 80));
        assert!(!modern_foreground_fallback_ready(10, 11, 10, 12, 120));
    }
}
