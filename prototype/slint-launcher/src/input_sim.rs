//! 原生受控键鼠模拟与像素取色模块（纯 Win32 API，零子进程 spawn）。
//!
//! 严格遵守安全边界：
//! - 仅接受闭集虚拟键码与修饰键白名单；
//! - 显式拒绝受保护/高风险系统快捷键（Ctrl+Alt+Del、Win+L、Win+R、Win+X、Alt+F4）；
//! - `type_text` 实行单次长度（<= 4096 字符）与 60 秒滚动吞吐配额（<= 12,000 字符）双限。

use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::POINT;
use windows_sys::Win32::Graphics::Gdi::{GetDC, GetPixel, ReleaseDC};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
    MOUSEINPUT, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F1, VK_HOME,
    VK_INSERT, VK_LEFT, VK_LWIN, VK_MENU, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT,
    VK_SPACE, VK_TAB, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetCursorPos, SetCursorPos};

pub const MAX_TYPE_TEXT_CHARS: usize = 4096;
pub const TYPE_TEXT_WINDOW_SECS: u64 = 60;
pub const TYPE_TEXT_WINDOW_MAX_CHARS: usize = 12_000;
const CLR_INVALID: u32 = 0xFFFF_FFFF;

struct TextThroughputBudget {
    entries: VecDeque<(Instant, usize)>,
    total: usize,
}

impl TextThroughputBudget {
    fn new() -> Self {
        Self {
            entries: VecDeque::new(),
            total: 0,
        }
    }

    fn try_consume(&mut self, now: Instant, chars: usize, limit: usize) -> bool {
        let cutoff = now.checked_sub(Duration::from_secs(TYPE_TEXT_WINDOW_SECS));
        self.try_consume_with_cutoff(now, cutoff, chars, limit)
    }

    /// 当 `cutoff` 为 `None`（系统开机未满 60 秒）时不清空任何历史记录，保持严格累加计数。
    fn try_consume_with_cutoff(
        &mut self,
        now: Instant,
        cutoff: Option<Instant>,
        chars: usize,
        limit: usize,
    ) -> bool {
        if let Some(cutoff) = cutoff {
            while let Some((ts, count)) = self.entries.front() {
                if *ts <= cutoff {
                    self.total = self.total.saturating_sub(*count);
                    self.entries.pop_front();
                } else {
                    break;
                }
            }
        }
        if self.total.saturating_add(chars) > limit {
            return false;
        }
        self.entries.push_back((now, chars));
        self.total += chars;
        true
    }
}

fn global_text_budget() -> &'static Mutex<TextThroughputBudget> {
    static BUDGET: OnceLock<Mutex<TextThroughputBudget>> = OnceLock::new();
    BUDGET.get_or_init(|| Mutex::new(TextThroughputBudget::new()))
}

/// 将白名单按键名映射为 Win32 虚拟键码与扩展键标志。
pub fn resolve_vk(key: &str) -> Option<(u16, bool)> {
    let lower = key.to_ascii_lowercase();
    if lower.len() == 1 {
        let b = lower.as_bytes()[0];
        if b.is_ascii_lowercase() {
            return Some(((b - b'a' + b'A') as u16, false));
        }
        if b.is_ascii_digit() {
            return Some((b as u16, false));
        }
    }
    match lower.as_str() {
        "f1" => Some((VK_F1, false)),
        "f2" => Some((VK_F1 + 1, false)),
        "f3" => Some((VK_F1 + 2, false)),
        "f4" => Some((VK_F1 + 3, false)),
        "f5" => Some((VK_F1 + 4, false)),
        "f6" => Some((VK_F1 + 5, false)),
        "f7" => Some((VK_F1 + 6, false)),
        "f8" => Some((VK_F1 + 7, false)),
        "f9" => Some((VK_F1 + 8, false)),
        "f10" => Some((VK_F1 + 9, false)),
        "f11" => Some((VK_F1 + 10, false)),
        "f12" => Some((VK_F1 + 11, false)),
        "enter" => Some((VK_RETURN, false)),
        "tab" => Some((VK_TAB, false)),
        "escape" => Some((VK_ESCAPE, false)),
        "space" => Some((VK_SPACE, false)),
        "backspace" => Some((VK_BACK, false)),
        "delete" => Some((VK_DELETE, true)),
        "insert" => Some((VK_INSERT, true)),
        "home" => Some((VK_HOME, true)),
        "end" => Some((VK_END, true)),
        "pageup" => Some((VK_PRIOR, true)),
        "pagedown" => Some((VK_NEXT, true)),
        "up" => Some((VK_UP, true)),
        "down" => Some((VK_DOWN, true)),
        "left" => Some((VK_LEFT, true)),
        "right" => Some((VK_RIGHT, true)),
        _ => None,
    }
}

fn resolve_modifier_vk(modifier: &str) -> Option<(u16, bool)> {
    match modifier.to_ascii_lowercase().as_str() {
        "ctrl" => Some((VK_CONTROL, false)),
        "shift" => Some((VK_SHIFT, false)),
        "alt" => Some((VK_MENU, false)),
        "meta" => Some((VK_LWIN, true)),
        _ => None,
    }
}

/// 基于已解析的虚拟键码 `(key_vk, mod_vks)` 判定是否属于受保护/危险系统快捷键黑名单：
/// Ctrl+Alt+Del（Win32 SAS 安全桌面硬保护）、Win+L、Win+R、Win+X、Alt+F4。
pub fn is_forbidden_vk_combo(key_vk: u16, mod_vks: &[u16]) -> bool {
    const VK_F4: u16 = VK_F1 + 3;
    let has = |target: u16| mod_vks.iter().any(|vk| *vk == target);
    if key_vk == VK_DELETE && has(VK_CONTROL) && has(VK_MENU) {
        return true;
    }
    if has(VK_LWIN) && matches!(key_vk, 0x4C | 0x52 | 0x58) {
        return true;
    }
    if key_vk == VK_F4 && has(VK_MENU) {
        return true;
    }
    false
}

/// 判断是否属于受保护/危险系统快捷键黑名单（先解析为虚拟键码再判定，杜绝字符串别名绕过）。
pub fn is_forbidden_combo(key: &str, modifiers: &[String]) -> bool {
    let Some((key_vk, _)) = resolve_vk(key) else {
        return false;
    };
    let mod_vks: Vec<u16> = modifiers
        .iter()
        .filter_map(|m| resolve_modifier_vk(m).map(|(vk, _)| vk))
        .collect();
    is_forbidden_vk_combo(key_vk, &mod_vks)
}

fn make_key_input(vk: u16, scan: u16, flags: u32) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn send_inputs_raw(inputs: &[INPUT]) -> usize {
    if inputs.is_empty() {
        return 0;
    }
    unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            std::mem::size_of::<INPUT>() as i32,
        ) as usize
    }
}

fn send_inputs(inputs: &[INPUT]) -> Result<(), (&'static str, String)> {
    if inputs.is_empty() {
        return Ok(());
    }
    let sent = send_inputs_raw(inputs);
    if sent != inputs.len() {
        return Err((
            "INPUT_ERROR",
            format!("SendInput only delivered {sent}/{} events.", inputs.len()),
        ));
    }
    Ok(())
}

/// 根据已实际发出的键盘事件切片，提取所有已按下但尚未配对释放的按键，并逆序构造补偿 KEYUP。
fn build_compensation_keyups(delivered: &[INPUT]) -> Vec<INPUT> {
    let mut pressed: Vec<(u16, u32)> = Vec::new();
    for input in delivered {
        if input.r#type != INPUT_KEYBOARD {
            continue;
        }
        let ki = unsafe { input.Anonymous.ki };
        let ext = ki.dwFlags & KEYEVENTF_EXTENDEDKEY;
        if (ki.dwFlags & KEYEVENTF_KEYUP) == 0 {
            pressed.push((ki.wVk, ext));
        } else if let Some(pos) = pressed.iter().rposition(|(vk, _)| *vk == ki.wVk) {
            pressed.remove(pos);
        }
    }
    pressed
        .into_iter()
        .rev()
        .map(|(vk, ext)| make_key_input(vk, 0, KEYEVENTF_KEYUP | ext))
        .collect()
}

fn keyboard_tap_with_sender<F>(
    key: &str,
    modifiers: &[String],
    mut send: F,
) -> Result<(), (&'static str, String)>
where
    F: FnMut(&[INPUT]) -> usize,
{
    let Some((key_vk, key_ext)) = resolve_vk(key) else {
        return Err(("INVALID_REQUEST", format!("Unsupported key: {key}")));
    };
    let mut mod_vks = Vec::with_capacity(modifiers.len());
    for m in modifiers {
        let Some(vk) = resolve_modifier_vk(m) else {
            return Err(("INVALID_REQUEST", format!("Unsupported modifier: {m}")));
        };
        mod_vks.push(vk);
    }
    let plain_mod_vks: Vec<u16> = mod_vks.iter().map(|(vk, _)| *vk).collect();
    if is_forbidden_vk_combo(key_vk, &plain_mod_vks) {
        return Err((
            "UNSUPPORTED_COMBINATION",
            "Protected or dangerous system key combination is disallowed.".into(),
        ));
    }

    let mut inputs = Vec::with_capacity(mod_vks.len() * 2 + 2);
    for (vk, ext) in &mod_vks {
        let flags = if *ext { KEYEVENTF_EXTENDEDKEY } else { 0 };
        inputs.push(make_key_input(*vk, 0, flags));
    }
    let key_down = if key_ext { KEYEVENTF_EXTENDEDKEY } else { 0 };
    inputs.push(make_key_input(key_vk, 0, key_down));
    inputs.push(make_key_input(key_vk, 0, key_down | KEYEVENTF_KEYUP));
    for (vk, ext) in mod_vks.iter().rev() {
        let flags = KEYEVENTF_KEYUP | if *ext { KEYEVENTF_EXTENDEDKEY } else { 0 };
        inputs.push(make_key_input(*vk, 0, flags));
    }
    let sent = send(&inputs);
    if sent != inputs.len() {
        let delivered = &inputs[..sent.min(inputs.len())];
        let compensate = build_compensation_keyups(delivered);
        if !compensate.is_empty() {
            let _ = send(&compensate);
        }
        return Err((
            "INPUT_ERROR",
            format!("SendInput only delivered {sent}/{} events.", inputs.len()),
        ));
    }
    Ok(())
}

/// 发送单次受控按键或组合键。
pub fn keyboard_tap(key: &str, modifiers: &[String]) -> Result<(), (&'static str, String)> {
    keyboard_tap_with_sender(key, modifiers, send_inputs_raw)
}

/// 通过 Win32 `KEYEVENTF_UNICODE` 注入受控文本，受单次长度与 60 秒滚动配额双限。
pub fn type_text(text: &str) -> Result<(), (&'static str, String)> {
    let char_count = text.chars().count();
    if char_count == 0 {
        return Err(("INVALID_REQUEST", "Text cannot be empty.".into()));
    }
    if char_count > MAX_TYPE_TEXT_CHARS {
        return Err((
            "LIMIT_EXCEEDED",
            format!("Text exceeds {MAX_TYPE_TEXT_CHARS} characters."),
        ));
    }
    if text
        .chars()
        .any(|c| (c <= '\u{1f}' && c != '\t' && c != '\n' && c != '\r') || c == '\u{7f}')
    {
        return Err((
            "INVALID_REQUEST",
            "Text contains disallowed control characters.".into(),
        ));
    }
    {
        let mut budget = global_text_budget()
            .lock()
            .map_err(|_| ("INPUT_ERROR", "Input budget lock poisoned.".into()))?;
        if !budget.try_consume(Instant::now(), char_count, TYPE_TEXT_WINDOW_MAX_CHARS) {
            return Err((
                "LIMIT_EXCEEDED",
                "Text input throughput quota exceeded (12000 chars / 60s).".into(),
            ));
        }
    }

    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut inputs = Vec::with_capacity(normalized.encode_utf16().count() * 2);
    for ch in normalized.chars() {
        if ch == '\n' {
            inputs.push(make_key_input(VK_RETURN, 0, 0));
            inputs.push(make_key_input(VK_RETURN, 0, KEYEVENTF_KEYUP));
        } else if ch == '\t' {
            inputs.push(make_key_input(VK_TAB, 0, 0));
            inputs.push(make_key_input(VK_TAB, 0, KEYEVENTF_KEYUP));
        } else {
            let mut buf = [0u16; 2];
            for unit in ch.encode_utf16(&mut buf) {
                inputs.push(make_key_input(0, *unit, KEYEVENTF_UNICODE));
                inputs.push(make_key_input(0, *unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
            }
        }
    }
    // 分批发送，避免单次大文本触发 Win32 SendInput 队列溢出
    for chunk in inputs.chunks(256) {
        send_inputs(chunk)?;
    }
    Ok(())
}

/// 将系统光标移动到指定屏幕坐标（支持多显示器虚拟桌面负坐标）。
pub fn mouse_move(x: i32, y: i32) -> Result<(), (&'static str, String)> {
    if !(-32768..=32768).contains(&x) || !(-32768..=32768).contains(&y) {
        return Err(("INVALID_REQUEST", "Mouse coordinates out of range.".into()));
    }
    let ok = unsafe { SetCursorPos(x, y) };
    if ok == 0 {
        return Err(("INPUT_ERROR", "SetCursorPos failed.".into()));
    }
    Ok(())
}

/// 在当前光标位置发送受控鼠标单击或双击。
pub fn mouse_click(button: &str, double: bool) -> Result<(), (&'static str, String)> {
    let (down, up) = match button {
        "left" => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
        "right" => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
        "middle" => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
        _ => return Err(("INVALID_REQUEST", format!("Unsupported mouse button: {button}"))),
    };
    let make_mouse = |flags: u32| INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let count = if double { 2 } else { 1 };
    let mut inputs = Vec::with_capacity(count * 2);
    for _ in 0..count {
        inputs.push(make_mouse(down));
        inputs.push(make_mouse(up));
    }
    send_inputs(&inputs)
}

/// 读取当前全局光标坐标。
pub fn get_cursor_point() -> Result<(i32, i32), String> {
    let mut point = POINT { x: 0, y: 0 };
    let ok = unsafe { GetCursorPos(&mut point) };
    if ok == 0 {
        return Err("GetCursorPos failed.".into());
    }
    Ok((point.x.clamp(-32768, 32768), point.y.clamp(-32768, 32768)))
}

/// 解码 Win32 COLORREF（0x00BBGGRR）为 RGB 与 `#RRGGBB`。
pub fn decode_colorref(color: u32) -> (u8, u8, u8, String) {
    let r = (color & 0xFF) as u8;
    let g = ((color >> 8) & 0xFF) as u8;
    let b = ((color >> 16) & 0xFF) as u8;
    (r, g, b, format!("#{r:02X}{g:02X}{b:02X}"))
}

/// 读取指定屏幕坐标像素颜色（原子取色，零常驻截图开销）。
pub fn get_pixel_color(x: i32, y: i32) -> Result<(u8, u8, u8, String), String> {
    if !(-32768..=32768).contains(&x) || !(-32768..=32768).contains(&y) {
        return Err("Pixel coordinates out of range.".into());
    }
    let hdc = unsafe { GetDC(std::ptr::null_mut()) };
    if hdc.is_null() {
        return Err("GetDC failed.".into());
    }
    let raw = unsafe { GetPixel(hdc, x, y) };
    unsafe { ReleaseDC(std::ptr::null_mut(), hdc) };
    if raw == CLR_INVALID {
        return Err("GetPixel returned CLR_INVALID (coordinate outside display bounds).".into());
    }
    Ok(decode_colorref(raw))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_whitelist_and_forbidden_combos_are_enforced() {
        assert!(resolve_vk("a").is_some());
        assert!(resolve_vk("F12").is_some());
        assert!(resolve_vk("enter").is_some());
        assert!(resolve_vk("pageup").is_some());
        assert!(resolve_vk("f13").is_none());
        assert!(resolve_vk("power").is_none());

        assert!(is_forbidden_combo("delete", &["ctrl".into(), "alt".into()]));
        assert!(is_forbidden_combo("DELETE", &["ALT".into(), "CTRL".into()]));
        assert!(is_forbidden_combo("l", &["meta".into()]));
        assert!(is_forbidden_combo("R", &["Meta".into()]));
        assert!(is_forbidden_combo("x", &["meta".into()]));
        assert!(is_forbidden_combo("f4", &["alt".into()]));

        assert!(!is_forbidden_combo("c", &["ctrl".into()]));
        assert!(!is_forbidden_combo("v", &["ctrl".into()]));
        assert!(!is_forbidden_combo("f4", &["ctrl".into()]));
        assert!(!is_forbidden_combo("delete", &["ctrl".into()]));
    }

    #[test]
    fn keyboard_tap_rejects_f04_and_f_plus_4_as_unknown_and_blocks_alt_f4() {
        assert!(resolve_vk("f04").is_none());
        assert!(resolve_vk("f+4").is_none());
        assert_eq!(resolve_vk("f4"), Some((VK_F1 + 3, false)));

        let err_f04 = keyboard_tap("f04", &["alt".into()]).unwrap_err();
        assert_eq!(err_f04.0, "INVALID_REQUEST");

        let err_f_plus_4 = keyboard_tap("f+4", &["alt".into()]).unwrap_err();
        assert_eq!(err_f_plus_4.0, "INVALID_REQUEST");

        let err_alt_f4 = keyboard_tap("f4", &["alt".into()]).unwrap_err();
        assert_eq!(err_alt_f4.0, "UNSUPPORTED_COMBINATION");

        assert!(is_forbidden_vk_combo(VK_F1 + 3, &[VK_MENU]));
        assert!(!is_forbidden_vk_combo(VK_F1 + 3, &[VK_CONTROL]));
    }

    #[test]
    fn text_throughput_budget_tracks_rolling_window() {
        let mut budget = TextThroughputBudget::new();
        let t0 = Instant::now();
        assert!(budget.try_consume(t0, 4000, 12_000));
        assert!(budget.try_consume(t0 + Duration::from_secs(10), 4000, 12_000));
        assert!(budget.try_consume(t0 + Duration::from_secs(20), 4000, 12_000));
        assert!(!budget.try_consume(t0 + Duration::from_secs(30), 1, 12_000));
        // 60 秒窗口滑过后最老一批释放
        assert!(budget.try_consume(t0 + Duration::from_secs(61), 4000, 12_000));
    }

    #[test]
    fn text_throughput_budget_preserves_records_when_window_under_60s() {
        let mut budget = TextThroughputBudget::new();
        let t0 = Instant::now();
        // 模拟系统开机未满 60 秒时 checked_sub 返回 None 的场景：必须保留全部历史计数
        assert!(budget.try_consume_with_cutoff(t0, None, 4000, TYPE_TEXT_WINDOW_MAX_CHARS));
        assert!(budget.try_consume_with_cutoff(
            t0 + Duration::from_secs(5),
            None,
            4000,
            TYPE_TEXT_WINDOW_MAX_CHARS
        ));
        assert!(budget.try_consume_with_cutoff(
            t0 + Duration::from_secs(10),
            None,
            4000,
            TYPE_TEXT_WINDOW_MAX_CHARS
        ));
        assert!(!budget.try_consume_with_cutoff(
            t0 + Duration::from_secs(15),
            None,
            1,
            TYPE_TEXT_WINDOW_MAX_CHARS
        ));
    }

    #[test]
    fn keyboard_tap_releases_pressed_keys_on_partial_send_failure() {
        // 序列为 [Ctrl↓, Shift↓, A↓, A↑, Shift↑, Ctrl↑]，共 6 个事件
        let expected_vks_per_sent: [(usize, Vec<u16>); 6] = [
            (0, vec![]),
            (1, vec![VK_CONTROL]),
            (2, vec![VK_SHIFT, VK_CONTROL]),
            (3, vec![b'A' as u16, VK_SHIFT, VK_CONTROL]),
            (4, vec![VK_SHIFT, VK_CONTROL]),
            (5, vec![VK_CONTROL]),
        ];
        for (partial_sent, expected_vks) in expected_vks_per_sent {
            let mut call_index = 0usize;
            let mut compensated: Vec<(u16, u32)> = Vec::new();
            let err = keyboard_tap_with_sender("a", &["ctrl".into(), "shift".into()], |batch| {
                call_index += 1;
                if call_index == 1 {
                    assert_eq!(batch.len(), 6);
                    partial_sent
                } else {
                    for item in batch {
                        let ki = unsafe { item.Anonymous.ki };
                        compensated.push((ki.wVk, ki.dwFlags));
                    }
                    batch.len()
                }
            })
            .unwrap_err();
            assert_eq!(err.0, "INPUT_ERROR");
            let actual_vks: Vec<u16> = compensated.iter().map(|(vk, _)| *vk).collect();
            assert_eq!(actual_vks, expected_vks, "partial_sent={partial_sent}");
            assert!(
                compensated.iter().all(|(_, flags)| (*flags & KEYEVENTF_KEYUP) != 0),
                "all compensation events must carry KEYEVENTF_KEYUP"
            );
            if expected_vks.is_empty() {
                assert_eq!(call_index, 1);
            } else {
                assert_eq!(call_index, 2);
            }
        }
    }

    #[test]
    fn decode_colorref_extracts_rgb_and_uppercase_hex() {
        let (r, g, b, hex) = decode_colorref(0x00_33_22_11);
        assert_eq!((r, g, b), (0x11, 0x22, 0x33));
        assert_eq!(hex, "#112233");
    }
}
