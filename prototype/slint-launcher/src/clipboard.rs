//! 系统剪贴板读写工具：支持文本（CF_UNICODETEXT）、文件列表（CF_HDROP）与位图编解码/PNG 落盘。

use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};

const CF_BITMAP: u32 = 2;
const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;
const CF_HDROP: u32 = 15;
const CF_DIBV5: u32 = 17;

/// 通过模拟器或剪贴板捕获并无损落盘的图像摘要与预览像素
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapturedImage {
    pub png_path: String,
    pub width: u32,
    pub height: u32,
    pub preview_rgba: Vec<u8>,
    pub preview_width: u32,
    pub preview_height: u32,
    pub byte_len: u64,
}

/// 搜索框读取到的剪贴板载荷类型（按文件 → 图像 → 文本优先级判定）
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClipboardPayload {
    Files(Vec<String>),
    Image {
        width: u32,
        height: u32,
        png_path: Option<String>,
    },
    Text(String),
}

impl ClipboardPayload {
    /// 返回胶囊类型标识（供 Slint UI 图标与交互分支使用）
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Files(_) => "files",
            Self::Image { .. } => "image",
            Self::Text(_) => "text",
        }
    }

    /// 生成胶囊内展示的精简摘要标签
    pub fn capsule_label(&self) -> String {
        match self {
            Self::Files(paths) => {
                let first = paths
                    .first()
                    .and_then(|p| std::path::Path::new(p).file_name())
                    .and_then(|n| n.to_str())
                    .or_else(|| paths.first().map(String::as_str))
                    .unwrap_or("文件");
                if paths.len() <= 1 {
                    truncate_chars(first, 18)
                } else {
                    format!("{} 等 {} 项", truncate_chars(first, 12), paths.len())
                }
            }
            Self::Image { width, height, .. } => {
                if *width > 0 && *height > 0 {
                    format!("图像 {width}×{height}")
                } else {
                    "剪贴板图像".to_owned()
                }
            }
            Self::Text(text) => {
                let single = text
                    .lines()
                    .find(|line| !line.trim().is_empty())
                    .unwrap_or(text)
                    .trim();
                truncate_chars(single, 18)
            }
        }
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

/// 获取系统剪贴板全局序列号（每次复制自增，0ms 内存读取）
pub fn sequence_number() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

/// 内部写入剪贴板后的默认静默时长，用于屏蔽异步到达的 WM_CLIPBOARDUPDATE 避免自触发。
const SELF_WRITE_MUTE_DURATION: std::time::Duration = std::time::Duration::from_millis(300);

/// 剪贴板“最近用户复制”新鲜度状态机：基于系统序列号、单调时钟 TTL、一次性消费与内部写静默。
#[derive(Debug)]
struct ClipboardFreshnessTracker {
    last_seq: u32,
    last_copy_at: Option<std::time::Instant>,
    mute_until: Option<std::time::Instant>,
    capture_mute_depth: u32,
    watcher_count: u32,
}

impl ClipboardFreshnessTracker {
    fn new(initial_seq: u32) -> Self {
        Self {
            last_seq: initial_seq,
            last_copy_at: None,
            mute_until: None,
            capture_mute_depth: 0,
            watcher_count: 0,
        }
    }

    fn is_muted(&self, now: std::time::Instant) -> bool {
        self.capture_mute_depth > 0 || self.mute_until.is_some_and(|until| now < until)
    }

    fn extend_mute_until(&mut self, deadline: std::time::Instant) {
        self.mute_until = Some(match self.mute_until {
            Some(existing) if existing > deadline => existing,
            _ => deadline,
        });
    }

    fn set_watcher_registered(&mut self, current_seq: u32) {
        if self.watcher_count == 0 {
            if current_seq != 0 {
                self.last_seq = current_seq;
            }
            self.last_copy_at = None;
        }
        self.watcher_count = self.watcher_count.saturating_add(1);
    }

    fn set_watcher_unregistered(&mut self) {
        self.watcher_count = self.watcher_count.saturating_sub(1);
        if self.watcher_count == 0 {
            self.last_copy_at = None;
        }
    }

    /// 收到原生 WM_CLIPBOARDUPDATE 时记录用户复制时间（静默期内忽略），返回是否为真实用户复制。
    fn on_clipboard_update(&mut self, seq: u32, now: std::time::Instant) -> bool {
        if seq == 0 || seq == self.last_seq {
            return false;
        }
        self.last_seq = seq;
        if self.is_muted(now) {
            return false;
        }
        self.last_copy_at = Some(now);
        true
    }

    /// 内部写剪贴板前清零新鲜度并开启 300ms 静默窗。
    fn mute_self_write(&mut self, now: std::time::Instant) {
        self.last_copy_at = None;
        self.extend_mute_until(now + SELF_WRITE_MUTE_DURATION);
    }

    /// 内部写剪贴板后同步最新序列号并延续静默窗，防止延迟到达的 WM_CLIPBOARDUPDATE 回流。
    fn sync_after_self_write(&mut self, current_seq: u32, now: std::time::Instant) {
        if current_seq != 0 {
            self.last_seq = current_seq;
        }
        self.last_copy_at = None;
        self.extend_mute_until(now + SELF_WRITE_MUTE_DURATION);
    }

    fn begin_internal_capture(&mut self) {
        self.capture_mute_depth = self.capture_mute_depth.saturating_add(1);
        self.last_copy_at = None;
    }

    fn end_internal_capture(&mut self, current_seq: u32, now: std::time::Instant) {
        self.capture_mute_depth = self.capture_mute_depth.saturating_sub(1);
        if current_seq != 0 {
            self.last_seq = current_seq;
        }
        self.last_copy_at = None;
        self.extend_mute_until(now + SELF_WRITE_MUTE_DURATION);
    }

    /// 手动消费当前剪贴板（如用户按 Ctrl+V 或从临时窗口返回）并同步序列号基线。
    fn mark_consumed(&mut self, current_seq: u32) {
        if current_seq != 0 {
            self.last_seq = current_seq;
        }
        self.last_copy_at = None;
    }

    /// 打开搜索框时判定当前剪贴板是否为有效期内的新鲜用户复制，并一次性消费。
    fn consume_fresh(
        &mut self,
        current_seq: u32,
        ttl: std::time::Duration,
        now: std::time::Instant,
    ) -> bool {
        let copied_at = self.last_copy_at.take();
        if ttl.is_zero() || current_seq == 0 {
            if current_seq != 0 {
                self.last_seq = current_seq;
            }
            return false;
        }
        if self.is_muted(now) {
            self.last_seq = current_seq;
            return false;
        }
        if current_seq != self.last_seq {
            self.last_seq = current_seq;
            // 原生监听已启用但用户刚 Ctrl+C 后极短时间内呼出搜索框、WM_CLIPBOARDUPDATE 尚未调度到托盘线程的竞态兜底
            return self.watcher_count > 0;
        }
        copied_at.is_some_and(|at| now.saturating_duration_since(at) < ttl)
    }
}

fn freshness_tracker() -> &'static std::sync::Mutex<ClipboardFreshnessTracker> {
    static TRACKER: std::sync::OnceLock<std::sync::Mutex<ClipboardFreshnessTracker>> =
        std::sync::OnceLock::new();
    TRACKER.get_or_init(|| std::sync::Mutex::new(ClipboardFreshnessTracker::new(sequence_number())))
}

/// 标记原生 WM_CLIPBOARDUPDATE 监听器已成功挂载，并同步启动基线序列号与常驻后台采集线程。
pub fn register_watcher() {
    let seq = sequence_number();
    if let Ok(mut tracker) = freshness_tracker().lock() {
        tracker.set_watcher_registered(seq);
    }
    ensure_capture_worker(seq);
}

/// 反注册原生剪贴板监听器。
pub fn unregister_watcher() {
    if let Ok(mut tracker) = freshness_tracker().lock() {
        tracker.set_watcher_unregistered();
    }
}

/// 判断当前是否处于内部写剪贴板或选区捕获静默期。
fn is_capture_muted() -> bool {
    freshness_tracker()
        .lock()
        .map(|tracker| tracker.is_muted(std::time::Instant::now()))
        .unwrap_or(false)
}

/// 供托盘 WndProc 在收到 WM_CLIPBOARDUPDATE 时调用，实时记录用户复制时间戳并异步投递至常驻剪贴板历史采集线程。
pub fn record_clipboard_update(seq: u32) {
    let accepted = freshness_tracker()
        .lock()
        .map(|mut tracker| tracker.on_clipboard_update(seq, std::time::Instant::now()))
        .unwrap_or(false);
    if accepted {
        notify_capture_worker(seq);
    }
}

/// 打开搜索框时检查当前剪贴板是否在有效期内且未被消费，判完立即清零。
pub fn consume_fresh_copy(ttl: std::time::Duration) -> bool {
    let current_seq = sequence_number();
    freshness_tracker()
        .lock()
        .map(|mut tracker| tracker.consume_fresh(current_seq, ttl, std::time::Instant::now()))
        .unwrap_or(false)
}

/// 标记当前剪贴板已被显式消费（如手动 Ctrl+V、面板已接管或从临时窗口返回）。
pub fn mark_consumed() {
    let current_seq = sequence_number();
    if let Ok(mut tracker) = freshness_tracker().lock() {
        tracker.mark_consumed(current_seq);
    }
}

/// 内部写剪贴板前调用：清零新鲜度并开启 300ms 静默窗。
pub fn mute_self_write() {
    if let Ok(mut tracker) = freshness_tracker().lock() {
        tracker.mute_self_write(std::time::Instant::now());
    }
}

/// 内部写剪贴板完成后调用：同步序列号并延续 300ms 静默窗。
pub fn sync_after_self_write() {
    let current_seq = sequence_number();
    if let Ok(mut tracker) = freshness_tracker().lock() {
        tracker.sync_after_self_write(current_seq, std::time::Instant::now());
    }
}

/// 内部模拟 Ctrl+C 捕获选区时的 RAII 静默守卫，Drop 时自动同步序列号并附加尾部静默期。
pub struct InternalCaptureMuteGuard;

impl Drop for InternalCaptureMuteGuard {
    fn drop(&mut self) {
        let current_seq = sequence_number();
        if let Ok(mut tracker) = freshness_tracker().lock() {
            tracker.end_internal_capture(current_seq, std::time::Instant::now());
        }
    }
}

/// 在执行模拟 Ctrl+C 选区捕获前开启静默守卫，避免污染搜索框剪贴板自动带入。
pub fn begin_internal_capture() -> InternalCaptureMuteGuard {
    if let Ok(mut tracker) = freshness_tracker().lock() {
        tracker.begin_internal_capture();
    }
    InternalCaptureMuteGuard
}

#[repr(C)]
struct DropFiles {
    offset: u32,
    x: i32,
    y: i32,
    non_client_area: i32,
    wide: i32,
}

/// 带短重试的 OpenClipboard，避免与剪贴板监听进程短暂撞锁导致写入失败
fn open_clipboard_with_retry() -> bool {
    for attempt in 0..5 {
        if unsafe { OpenClipboard(std::ptr::null_mut()) } != 0 {
            return true;
        }
        if attempt < 4 {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    false
}

pub fn set_text(text: &str) -> bool {
    mute_self_write();
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = wide.len() * std::mem::size_of::<u16>();
    let ok = unsafe {
        if !open_clipboard_with_retry() {
            return false;
        }
        EmptyClipboard();
        let handle = GlobalAlloc(GMEM_MOVEABLE, bytes);
        if handle.is_null() {
            CloseClipboard();
            return false;
        }
        let target = GlobalLock(handle);
        if target.is_null() {
            CloseClipboard();
            return false;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), target as *mut u16, wide.len());
        GlobalUnlock(handle);
        let stored = SetClipboardData(CF_UNICODETEXT, handle);
        CloseClipboard();
        !stored.is_null()
    };
    sync_after_self_write();
    ok
}

pub fn set_file(path: &str) -> bool {
    set_files(&[path.to_owned()])
}

pub fn set_files(paths: &[String]) -> bool {
    if paths.is_empty() {
        return false;
    }
    mute_self_write();
    let files: Vec<u16> = paths
        .iter()
        .flat_map(|path| path.encode_utf16().chain(Some(0)))
        .chain(Some(0))
        .collect();
    let offset = std::mem::size_of::<DropFiles>();
    let bytes = offset + files.len() * std::mem::size_of::<u16>();
    let effect_name: Vec<u16> = "Preferred DropEffect"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let ok = unsafe {
        if !open_clipboard_with_retry() {
            return false;
        }
        EmptyClipboard();
        let handle = GlobalAlloc(GMEM_MOVEABLE, bytes);
        if handle.is_null() {
            CloseClipboard();
            return false;
        }
        let target = GlobalLock(handle);
        if target.is_null() {
            CloseClipboard();
            return false;
        }
        let drop = DropFiles {
            offset: offset as u32,
            x: 0,
            y: 0,
            non_client_area: 0,
            wide: 1,
        };
        std::ptr::write(target as *mut DropFiles, drop);
        std::ptr::copy_nonoverlapping(
            files.as_ptr(),
            (target as *mut u8).add(offset) as *mut u16,
            files.len(),
        );
        GlobalUnlock(handle);
        let stored = SetClipboardData(CF_HDROP, handle);

        // 写入 Windows 资源管理器复制标记 DROPEFFECT_COPY (1)，确保资源管理器/微信/QQ 稳定接收文件
        if !stored.is_null() {
            let effect_fmt = RegisterClipboardFormatW(effect_name.as_ptr());
            if effect_fmt != 0 {
                let effect_handle = GlobalAlloc(GMEM_MOVEABLE, 4);
                if !effect_handle.is_null() {
                    let effect_ptr = GlobalLock(effect_handle) as *mut u32;
                    if !effect_ptr.is_null() {
                        *effect_ptr = 1u32;
                        GlobalUnlock(effect_handle);
                        SetClipboardData(effect_fmt, effect_handle);
                    }
                }
            }
        }
        CloseClipboard();
        !stored.is_null()
    };
    sync_after_self_write();
    ok
}

pub fn read_files() -> Option<Vec<String>> {
    use windows_sys::Win32::UI::Shell::DragQueryFileW;
    unsafe {
        if !open_clipboard_with_retry() { return None; }
        let handle = GetClipboardData(CF_HDROP);
        if handle.is_null() { CloseClipboard(); return Some(Vec::new()); }
        let count = DragQueryFileW(handle as _, u32::MAX, std::ptr::null_mut(), 0);
        let mut paths = Vec::new();
        for i in 0..count {
            let len = DragQueryFileW(handle as _, i, std::ptr::null_mut(), 0);
            let mut buffer = vec![0u16; len as usize + 1];
            if DragQueryFileW(handle as _, i, buffer.as_mut_ptr(), len + 1) == len {
                paths.push(String::from_utf16_lossy(&buffer[..len as usize]));
            }
        }
        CloseClipboard(); Some(paths)
    }
}

fn parse_utf16_raw_slice(bytes: &[u8]) -> Option<String> {
    let unit_count = (bytes.len() / std::mem::size_of::<u16>()).min(262_144);
    if unit_count == 0 {
        return None;
    }
    let mut units = Vec::with_capacity(unit_count);
    for chunk in bytes[..unit_count * 2].chunks_exact(2) {
        let code_unit = u16::from_le_bytes([chunk[0], chunk[1]]);
        if code_unit == 0 {
            break;
        }
        units.push(code_unit);
    }
    Some(String::from_utf16_lossy(&units))
}

fn parse_utf16_clipboard_slice(bytes: &[u8]) -> Option<String> {
    let raw = parse_utf16_raw_slice(bytes)?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else if raw.contains('\n') {
        Some(raw)
    } else {
        Some(trimmed.to_owned())
    }
}

fn parse_dib_dimensions_slice(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 12 {
        return None;
    }
    let bi_size = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    if bi_size >= 16 {
        let w = i32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]).unsigned_abs();
        let h = i32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]).unsigned_abs();
        Some((w, h))
    } else {
        Some((0, 0))
    }
}

/// 读取当前剪贴板原始纯文本（CF_UNICODETEXT），保留前后空白与换行，严格按 GlobalSize 限制边界
pub fn read_raw_text() -> Option<String> {
    unsafe {
        if IsClipboardFormatAvailable(CF_UNICODETEXT) == 0 {
            return None;
        }
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return None;
        }
        let handle = GetClipboardData(CF_UNICODETEXT);
        if handle.is_null() {
            CloseClipboard();
            return None;
        }
        let byte_size = GlobalSize(handle);
        let ptr = GlobalLock(handle) as *const u8;
        let text = if ptr.is_null() || byte_size < 2 {
            None
        } else {
            let max_bytes = byte_size.min(262_144 * std::mem::size_of::<u16>());
            let slice = std::slice::from_raw_parts(ptr, max_bytes);
            parse_utf16_raw_slice(slice)
        };
        if !ptr.is_null() {
            GlobalUnlock(handle);
        }
        CloseClipboard();
        text
    }
}

/// 读取当前剪贴板纯文本（CF_UNICODETEXT），空白内容返回 None
pub fn read_text() -> Option<String> {
    let raw = read_raw_text()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else if raw.contains('\n') {
        Some(raw)
    } else {
        Some(trimmed.to_owned())
    }
}

/// 读取当前剪贴板位图尺寸（从 CF_DIB 的 BITMAPINFOHEADER 读取，无需像素解码）
pub fn read_image_dimensions() -> Option<(u32, u32)> {
    unsafe {
        let has_dib = IsClipboardFormatAvailable(CF_DIB) != 0;
        let has_bmp = IsClipboardFormatAvailable(CF_BITMAP) != 0;
        if !has_dib && !has_bmp {
            return None;
        }
        if !has_dib {
            return Some((0, 0));
        }
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return None;
        }
        let handle = GetClipboardData(CF_DIB);
        let dims = if handle.is_null() {
            None
        } else {
            let byte_size = GlobalSize(handle);
            let ptr = GlobalLock(handle) as *const u8;
            let result = if ptr.is_null() || byte_size < 12 {
                None
            } else {
                let slice = std::slice::from_raw_parts(ptr, byte_size.min(64));
                parse_dib_dimensions_slice(slice)
            };
            if !ptr.is_null() {
                GlobalUnlock(handle);
            }
            result
        };
        CloseClipboard();
        dims
    }
}

/// 按「文件 → 图像 → 文本」优先级读取剪贴板，供搜索框自动吸附或 Ctrl+V 转为胶囊
pub fn read_paste_payload() -> Option<ClipboardPayload> {
    if let Some(paths) = read_files() {
        if !paths.is_empty() {
            return Some(ClipboardPayload::Files(paths));
        }
    }
    if let Some((width, height)) = read_image_dimensions() {
        return Some(ClipboardPayload::Image {
            width,
            height,
            png_path: None,
        });
    }
    read_text().map(ClipboardPayload::Text)
}

/// 将剪贴板原生位图（CF_DIB / CF_DIBV5）补全 BITMAPFILEHEADER，转换为标准 BMP 内存流
pub(crate) fn dib_bytes_to_bmp_stream(dib: &[u8]) -> Option<Vec<u8>> {
    if dib.len() < 40 {
        return None;
    }
    let bi_size = u32::from_le_bytes([dib[0], dib[1], dib[2], dib[3]]);
    if bi_size < 40 || bi_size as usize > dib.len() {
        return None;
    }
    let bi_bit_count = u16::from_le_bytes([dib[14], dib[15]]);
    let bi_compression = u32::from_le_bytes([dib[16], dib[17], dib[18], dib[19]]);
    let bi_clr_used = u32::from_le_bytes([dib[32], dib[33], dib[34], dib[35]]);
    let palette_entries = if bi_clr_used > 0 {
        bi_clr_used
    } else if bi_bit_count <= 8 {
        1u32.checked_shl(bi_bit_count as u32).unwrap_or(0)
    } else {
        0
    };
    let palette_bytes = palette_entries.saturating_mul(4);
    let bitfields_bytes = if bi_size == 40 && bi_compression == 3 {
        12u32
    } else {
        0u32
    };
    let bf_off_bits = 14u32
        .checked_add(bi_size)?
        .checked_add(palette_bytes)?
        .checked_add(bitfields_bytes)?;
    let bf_size = u32::try_from(14usize.checked_add(dib.len())?).ok()?;
    let mut bmp = Vec::with_capacity(bf_size as usize);
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&bf_size.to_le_bytes());
    bmp.extend_from_slice(&0u16.to_le_bytes());
    bmp.extend_from_slice(&0u16.to_le_bytes());
    bmp.extend_from_slice(&bf_off_bits.to_le_bytes());
    bmp.extend_from_slice(dib);
    Some(bmp)
}

fn copy_clipboard_hglobal_bytes(format: u32) -> Option<Vec<u8>> {
    unsafe {
        let handle = GetClipboardData(format);
        if handle.is_null() {
            return None;
        }
        let size = GlobalSize(handle);
        if size == 0 || size > 64 * 1024 * 1024 {
            return None;
        }
        let ptr = GlobalLock(handle) as *const u8;
        if ptr.is_null() {
            return None;
        }
        let bytes = std::slice::from_raw_parts(ptr, size).to_vec();
        GlobalUnlock(handle);
        Some(bytes)
    }
}

fn hbitmap_to_dib_bytes(hbitmap: *mut core::ffi::c_void) -> Option<Vec<u8>> {
    use windows_sys::Win32::Graphics::Gdi::{
        GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
        DIB_RGB_COLORS,
    };
    if hbitmap.is_null() {
        return None;
    }
    unsafe {
        let mut bmp: BITMAP = std::mem::zeroed();
        if GetObjectW(
            hbitmap,
            std::mem::size_of::<BITMAP>() as i32,
            (&mut bmp as *mut BITMAP).cast(),
        ) == 0
        {
            return None;
        }
        let width = bmp.bmWidth;
        let height = bmp.bmHeight.abs();
        if width <= 0 || height <= 0 {
            return None;
        }
        let header_size = std::mem::size_of::<BITMAPINFOHEADER>();
        let pixel_bytes = (width as usize).checked_mul(height as usize)?.checked_mul(4)?;
        if pixel_bytes > 64 * 1024 * 1024 {
            return None;
        }
        let mut out = vec![0u8; header_size + pixel_bytes];
        let header = BITMAPINFOHEADER {
            biSize: header_size as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: pixel_bytes as u32,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        };
        std::ptr::copy_nonoverlapping(
            (&header as *const BITMAPINFOHEADER).cast::<u8>(),
            out.as_mut_ptr(),
            header_size,
        );
        let hdc = GetDC(std::ptr::null_mut());
        if hdc.is_null() {
            return None;
        }
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader = header;
        let lines = GetDIBits(
            hdc,
            hbitmap,
            0,
            height as u32,
            out.as_mut_ptr().add(header_size).cast(),
            &mut bmi,
            DIB_RGB_COLORS,
        );
        ReleaseDC(std::ptr::null_mut(), hdc);
        if lines == 0 {
            return None;
        }
        Some(out)
    }
}

/// 使用 IEEE 802.3 多项式计算标准 PNG 块 CRC-32 校验和
fn png_crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320u32 & mask);
        }
    }
    !crc
}

/// 按 RFC 1950 计算 Adler-32 校验和
fn zlib_adler32(data: &[u8]) -> u32 {
    const MOD_ADLER: u32 = 65521;
    let mut s1 = 1u32;
    let mut s2 = 0u32;
    for &byte in data {
        s1 = (s1 + byte as u32) % MOD_ADLER;
        s2 = (s2 + s1) % MOD_ADLER;
    }
    (s2 << 16) | s1
}

fn push_png_chunk(out: &mut Vec<u8>, tag: &[u8; 4], body: &[u8]) {
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    let crc_start = out.len();
    out.extend_from_slice(tag);
    out.extend_from_slice(body);
    let crc = png_crc32(&out[crc_start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

/// 将全尺寸 32bpp RGBA 像素无损编码为标准 PNG 字节流（零外部 crate 依赖）
fn encode_rgba_as_png(width: u32, height: u32, rgba: &[u8]) -> Option<Vec<u8>> {
    let row_bytes = (width as usize).checked_mul(4)?;
    let expected = row_bytes.checked_mul(height as usize)?;
    if width == 0 || height == 0 || rgba.len() < expected {
        return None;
    }
    let scanline_len = row_bytes.checked_add(1)?;
    let raw_len = scanline_len.checked_mul(height as usize)?;
    let mut raw = Vec::with_capacity(raw_len);
    for y in 0..height as usize {
        raw.push(0u8);
        let start = y * row_bytes;
        raw.extend_from_slice(&rgba[start..start + row_bytes]);
    }

    let mut zlib = Vec::with_capacity(raw.len() + (raw.len() / 65535 + 1) * 5 + 6);
    zlib.extend_from_slice(&[0x78, 0x01]);
    let mut offset = 0usize;
    while offset < raw.len() {
        let remain = raw.len() - offset;
        let block_len = remain.min(65535);
        let is_final = if offset + block_len >= raw.len() { 1u8 } else { 0u8 };
        let len16 = block_len as u16;
        zlib.push(is_final);
        zlib.extend_from_slice(&len16.to_le_bytes());
        zlib.extend_from_slice(&(!len16).to_le_bytes());
        zlib.extend_from_slice(&raw[offset..offset + block_len]);
        offset += block_len;
    }
    if raw.is_empty() {
        zlib.extend_from_slice(&[0x01, 0x00, 0x00, 0xFF, 0xFF]);
    }
    zlib.extend_from_slice(&zlib_adler32(&raw).to_be_bytes());

    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // bit depth
    ihdr[9] = 6; // color type RGBA
    ihdr[10] = 0; // compression method
    ihdr[11] = 0; // filter method
    ihdr[12] = 0; // interlace method

    let mut png = Vec::with_capacity(8 + 25 + zlib.len() + 12 + 12);
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    push_png_chunk(&mut png, b"IHDR", &ihdr);
    push_png_chunk(&mut png, b"IDAT", &zlib);
    push_png_chunk(&mut png, b"IEND", &[]);
    Some(png)
}

/// 使用 WIC 解码原始图像字节流，无损写入 PNG 文件、生成 280px 缩略图 RGBA 像素并同时产出 PNG 缩略图字节
pub(crate) fn decode_and_save_png_with_thumb(
    raw_bytes: &[u8],
    already_png: bool,
    output_path: &std::path::Path,
) -> Option<(CapturedImage, Option<Vec<u8>>)> {
    use windows::Win32::{
        Graphics::Imaging::*,
        System::Com::*,
        UI::Shell::SHCreateMemStream,
    };
    struct Apartment(bool);
    impl Drop for Apartment {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }
    if let Some(parent) = output_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    unsafe {
        let _apartment = Apartment(CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok());
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let stream = SHCreateMemStream(Some(raw_bytes))?;
        let decoder = factory
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnLoad)
            .ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let (mut width, mut height) = (0u32, 0u32);
        frame.GetSize(&mut width, &mut height).ok()?;
        if width == 0 || height == 0 {
            return None;
        }

        if already_png {
            std::fs::write(output_path, raw_bytes).ok()?;
        } else {
            let full_converter = factory.CreateFormatConverter().ok()?;
            full_converter
                .Initialize(
                    &frame,
                    &GUID_WICPixelFormat32bppRGBA,
                    WICBitmapDitherTypeNone,
                    None::<&IWICPalette>,
                    0.0,
                    WICBitmapPaletteTypeCustom,
                )
                .ok()?;
            let full_len = (width as usize).checked_mul(height as usize)?.checked_mul(4)?;
            let mut full_rgba = vec![0u8; full_len];
            full_converter
                .CopyPixels(std::ptr::null(), width * 4, &mut full_rgba)
                .ok()?;
            let png_bytes = encode_rgba_as_png(width, height, &full_rgba)?;
            std::fs::write(output_path, png_bytes).ok()?;
        }

        let scale = (280.0 / width.max(height) as f32).min(1.0);
        let preview_width = (width as f32 * scale).round().max(1.0) as u32;
        let preview_height = (height as f32 * scale).round().max(1.0) as u32;
        let scaler = factory.CreateBitmapScaler().ok()?;
        scaler
            .Initialize(
                &frame,
                preview_width,
                preview_height,
                WICBitmapInterpolationModeFant,
            )
            .ok()?;
        let converter = factory.CreateFormatConverter().ok()?;
        converter
            .Initialize(
                &scaler,
                &GUID_WICPixelFormat32bppRGBA,
                WICBitmapDitherTypeNone,
                None::<&IWICPalette>,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .ok()?;
        let mut preview_rgba = vec![0u8; (preview_width as usize) * (preview_height as usize) * 4];
        converter
            .CopyPixels(std::ptr::null(), preview_width * 4, &mut preview_rgba)
            .ok()?;

        // 使用既有纯 Rust PNG 编码器直接将 280px 缩略图 RGBA 编码为标准 PNG（免去 Electron 打开窗口时现解码缩放）
        let thumb_png = encode_rgba_as_png(preview_width, preview_height, &preview_rgba);

        let byte_len = std::fs::metadata(output_path)
            .map(|meta| meta.len())
            .unwrap_or(0);
        Some((
            CapturedImage {
                png_path: output_path.to_string_lossy().into_owned(),
                width,
                height,
                preview_rgba,
                preview_width,
                preview_height,
                byte_len,
            },
            thumb_png,
        ))
    }
}

/// 使用 WIC 解码原始图像字节流，无损写入 PNG 文件并生成 280px 缩略图 RGBA 像素
pub(crate) fn decode_and_save_png(
    raw_bytes: &[u8],
    already_png: bool,
    output_path: &std::path::Path,
) -> Option<CapturedImage> {
    decode_and_save_png_with_thumb(raw_bytes, already_png, output_path).map(|(img, _)| img)
}

fn prune_capture_temp_dir(dir: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let now = std::time::SystemTime::now();
    let max_age = std::time::Duration::from_secs(2 * 60 * 60);
    let mut kept = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        if !name.starts_with("capture-") || !name.ends_with(".png") {
            continue;
        }
        let modified = entry
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(now);
        if now.duration_since(modified).unwrap_or_default() > max_age {
            let _ = std::fs::remove_file(&path);
        } else {
            kept.push((modified, path));
        }
    }
    if kept.len() > 24 {
        kept.sort_by_key(|(time, _)| *time);
        let remove_count = kept.len() - 24;
        for (_, path) in kept.into_iter().take(remove_count) {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// 读取当前系统剪贴板中的图像并无损保存为临时 PNG，供 Super Panel、快捷键与搜索框胶囊复用
pub fn capture_clipboard_image_to_temp() -> Option<CapturedImage> {
    let png_name: Vec<u16> = "PNG".encode_utf16().chain(std::iter::once(0)).collect();
    let (raw_bytes, already_png, seq) = unsafe {
        let png_fmt = RegisterClipboardFormatW(png_name.as_ptr());
        let mut opened = false;
        for _ in 0..3 {
            if OpenClipboard(std::ptr::null_mut()) != 0 {
                opened = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        if !opened {
            return None;
        }
        let seq = GetClipboardSequenceNumber();
        let extracted = if png_fmt != 0 && IsClipboardFormatAvailable(png_fmt) != 0 {
            copy_clipboard_hglobal_bytes(png_fmt).map(|bytes| (bytes, true))
        } else if IsClipboardFormatAvailable(CF_DIB) != 0 {
            copy_clipboard_hglobal_bytes(CF_DIB)
                .and_then(|dib| dib_bytes_to_bmp_stream(&dib))
                .map(|bmp| (bmp, false))
        } else if IsClipboardFormatAvailable(CF_DIBV5) != 0 {
            copy_clipboard_hglobal_bytes(CF_DIBV5)
                .and_then(|dib| dib_bytes_to_bmp_stream(&dib))
                .map(|bmp| (bmp, false))
        } else if IsClipboardFormatAvailable(CF_BITMAP) != 0 {
            let hbmp = GetClipboardData(CF_BITMAP);
            hbitmap_to_dib_bytes(hbmp)
                .and_then(|dib| dib_bytes_to_bmp_stream(&dib))
                .map(|bmp| (bmp, false))
        } else {
            None
        };
        CloseClipboard();
        let (bytes, already_png) = extracted?;
        (bytes, already_png, seq)
    };

    let dir = std::env::temp_dir().join("webtools-captures");
    let _ = std::fs::create_dir_all(&dir);
    let unix_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let output_path = dir.join(format!("capture-{unix_ms}-{seq}.png"));
    let captured = decode_and_save_png(&raw_bytes, already_png, &output_path)?;
    prune_capture_temp_dir(&dir);
    Some(captured)
}

/// 解析当前 Windows 用户的桌面真实目录（支持自定义重定向桌面路径）
pub fn resolve_desktop_dir() -> Option<std::path::PathBuf> {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY_CURRENT_USER, KEY_READ, REG_EXPAND_SZ,
        REG_SZ,
    };
    let subkey: Vec<u16> = r"Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders"
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let value_name: Vec<u16> = "Desktop".encode_utf16().chain(Some(0)).collect();
    unsafe {
        let mut key = std::ptr::null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut key) == 0 {
            let mut value_type = 0u32;
            let mut buf = [0u16; 1024];
            let mut buf_bytes = (buf.len() * 2) as u32;
            let status = RegQueryValueExW(
                key,
                value_name.as_ptr(),
                std::ptr::null(),
                &mut value_type,
                buf.as_mut_ptr().cast(),
                &mut buf_bytes,
            );
            RegCloseKey(key);
            if status == 0 && (value_type == REG_SZ || value_type == REG_EXPAND_SZ) {
                let len = (buf_bytes as usize / 2).min(buf.len());
                let raw = String::from_utf16_lossy(&buf[..len])
                    .trim_end_matches('\0')
                    .to_owned();
                if !raw.is_empty() {
                    let expanded = if let Some(profile) = std::env::var_os("USERPROFILE") {
                        raw.replace("%USERPROFILE%", &profile.to_string_lossy())
                    } else {
                        raw
                    };
                    let path = std::path::PathBuf::from(expanded);
                    if path.exists() {
                        return Some(path);
                    }
                }
            }
        }
    }
    std::env::var_os("USERPROFILE")
        .map(|profile| std::path::PathBuf::from(profile).join("Desktop"))
        .filter(|path| path.exists())
}

/// 将已捕获的临时 PNG 图像复制到用户桌面（自动避让重名文件）
pub fn save_captured_image_to_desktop(png_path: &str) -> Option<std::path::PathBuf> {
    let source = std::path::Path::new(png_path);
    if !source.is_file() {
        return None;
    }
    let desktop = resolve_desktop_dir()?;
    let unix_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut target = desktop.join(format!("WebTools-Image-{unix_secs}.png"));
    let mut suffix = 1u32;
    while target.exists() {
        target = desktop.join(format!("WebTools-Image-{unix_secs}-{suffix}.png"));
        suffix += 1;
    }
    std::fs::copy(source, &target).ok()?;
    Some(target)
}

const CAPTURE_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(45);
const CAPTURE_MAX_TEXT_CHARS: usize = 200_000;
const CAPTURE_MAX_TEXT_UTF8_BYTES: usize = 800_000;

/// 按三端契约裁剪剪贴板文件列表（最多 256 条，单路径 UTF-8 <= 4096 字节且无控制字符）。
pub(crate) fn sanitize_captured_file_paths(paths: Vec<String>) -> Vec<String> {
    crate::clipboard_history::sanitize_file_paths(paths)
}

/// 同时按字符数与 UTF-8 字节预算截断采集文本，与 Electron/SDK 三端上限对齐。
pub(crate) fn truncate_captured_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(CAPTURE_MAX_TEXT_UTF8_BYTES));
    let mut chars = 0usize;
    let mut bytes = 0usize;
    for ch in raw.chars() {
        let len = ch.len_utf8();
        if chars >= CAPTURE_MAX_TEXT_CHARS || bytes + len > CAPTURE_MAX_TEXT_UTF8_BYTES {
            break;
        }
        out.push(ch);
        chars += 1;
        bytes += len;
    }
    out
}

#[derive(Debug, Default)]
struct CaptureWorkerState {
    pending_seq: u32,
    pending_since: Option<std::time::Instant>,
    flush_requested: bool,
    in_flight_seq: u32,
    processed_seq: u32,
    shutdown: bool,
}

/// 剪贴板后台采集协调器：常规更新合并防抖（空闲 0% CPU），查询前按需唤醒跳过剩余防抖并有界等待落盘。
struct CaptureCoordinator {
    state: std::sync::Mutex<CaptureWorkerState>,
    cv: std::sync::Condvar,
}

impl CaptureCoordinator {
    fn new() -> Self {
        Self {
            state: std::sync::Mutex::new(CaptureWorkerState::default()),
            cv: std::sync::Condvar::new(),
        }
    }

    fn notify(&self, seq: u32) {
        if seq == 0 {
            return;
        }
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        if seq == state.processed_seq || seq == state.in_flight_seq || seq == state.pending_seq {
            return;
        }
        state.pending_seq = seq;
        state.pending_since = Some(std::time::Instant::now());
        self.cv.notify_all();
    }

    /// 查询剪贴板历史前按需冲刷挂起采集：
    /// - 若无待采/采集中任务且 `current_seq` 已追平（或处于静默期），0 ms 直接返回 `true`；
    /// - 若存在待采或正在采集，立即跳过剩余防抖并最多等待 `timeout`，超时安全放行返回 `false`。
    fn flush(&self, current_seq: u32, muted: bool, timeout: std::time::Duration) -> bool {
        let mut state = match self.state.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        if !muted
            && current_seq != 0
            && current_seq != state.processed_seq
            && current_seq != state.in_flight_seq
            && current_seq != state.pending_seq
        {
            state.pending_seq = current_seq;
            state.pending_since = Some(std::time::Instant::now());
        }
        if state.pending_seq == 0 && state.in_flight_seq == 0 {
            return true;
        }
        state.flush_requested = true;
        self.cv.notify_all();
        if timeout.is_zero() {
            return false;
        }
        let deadline = std::time::Instant::now() + timeout;
        while state.pending_seq != 0 || state.in_flight_seq != 0 {
            let Some(remaining) = deadline.checked_duration_since(std::time::Instant::now()) else {
                return false;
            };
            if remaining.is_zero() {
                return false;
            }
            let (guard, wait_res) = match self.cv.wait_timeout(state, remaining) {
                Ok(pair) => pair,
                Err(poisoned) => poisoned.into_inner(),
            };
            state = guard;
            if wait_res.timed_out() && (state.pending_seq != 0 || state.in_flight_seq != 0) {
                return false;
            }
        }
        true
    }

    #[cfg(test)]
    fn shutdown(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.shutdown = true;
            self.cv.notify_all();
        }
    }

    fn run_loop<F>(&self, debounce: std::time::Duration, mut capture_fn: F)
    where
        F: FnMut(u32) -> u32,
    {
        let mut state = match self.state.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        loop {
            while state.pending_seq == 0 && !state.shutdown {
                state = match self.cv.wait(state) {
                    Ok(guard) => guard,
                    Err(poisoned) => poisoned.into_inner(),
                };
            }
            if state.shutdown && state.pending_seq == 0 {
                break;
            }
            while !state.flush_requested && !state.shutdown {
                let since = state.pending_since.unwrap_or_else(std::time::Instant::now);
                let elapsed = since.elapsed();
                if elapsed >= debounce {
                    break;
                }
                let remaining = debounce - elapsed;
                let (guard, _) = match self.cv.wait_timeout(state, remaining) {
                    Ok(pair) => pair,
                    Err(poisoned) => poisoned.into_inner(),
                };
                state = guard;
            }
            if state.shutdown && state.pending_seq == 0 {
                break;
            }
            let seq = state.pending_seq;
            state.pending_seq = 0;
            state.pending_since = None;
            state.flush_requested = false;
            if seq == 0 || seq == state.processed_seq {
                self.cv.notify_all();
                continue;
            }
            state.in_flight_seq = seq;
            drop(state);

            let done_seq = capture_fn(seq);

            state = match self.state.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            state.in_flight_seq = 0;
            state.processed_seq = if done_seq != 0 { done_seq } else { seq };
            self.cv.notify_all();
        }
    }
}

fn capture_coordinator() -> &'static std::sync::OnceLock<std::sync::Arc<CaptureCoordinator>> {
    static COORDINATOR: std::sync::OnceLock<std::sync::Arc<CaptureCoordinator>> =
        std::sync::OnceLock::new();
    &COORDINATOR
}

/// 启动常驻后台剪贴板历史采集线程（事件驱动，空闲 0% CPU），并采集开机初始剪贴板快照。
fn ensure_capture_worker(initial_seq: u32) {
    let coordinator = capture_coordinator().get_or_init(|| {
        let coord = std::sync::Arc::new(CaptureCoordinator::new());
        let worker_coord = std::sync::Arc::clone(&coord);
        let _ = std::thread::Builder::new()
            .name("wt-clipboard-history".into())
            .spawn(move || run_capture_worker(worker_coord));
        coord
    });
    if initial_seq != 0 {
        coordinator.notify(initial_seq);
    }
}

fn notify_capture_worker(seq: u32) {
    if seq == 0 {
        return;
    }
    if let Some(coordinator) = capture_coordinator().get() {
        coordinator.notify(seq);
    }
}

/// 供历史查询路径在读取前按需冲刷尚未落盘的剪贴板采集（无新内容时 0 ms 返回，有更新时有界等待 `timeout`）。
pub fn flush_pending_capture(timeout: std::time::Duration) -> bool {
    let Some(coordinator) = capture_coordinator().get() else {
        return true;
    };
    let current_seq = sequence_number();
    let muted = is_capture_muted();
    coordinator.flush(current_seq, muted, timeout)
}

fn read_clipboard_image_raw() -> Option<(Vec<u8>, bool)> {
    let png_name: Vec<u16> = "PNG".encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let png_fmt = RegisterClipboardFormatW(png_name.as_ptr());
        if !open_clipboard_with_retry() {
            return None;
        }
        let extracted = if png_fmt != 0 && IsClipboardFormatAvailable(png_fmt) != 0 {
            copy_clipboard_hglobal_bytes(png_fmt).map(|bytes| (bytes, true))
        } else if IsClipboardFormatAvailable(CF_DIB) != 0 {
            copy_clipboard_hglobal_bytes(CF_DIB)
                .and_then(|dib| dib_bytes_to_bmp_stream(&dib))
                .map(|bmp| (bmp, false))
        } else if IsClipboardFormatAvailable(CF_DIBV5) != 0 {
            copy_clipboard_hglobal_bytes(CF_DIBV5)
                .and_then(|dib| dib_bytes_to_bmp_stream(&dib))
                .map(|bmp| (bmp, false))
        } else if IsClipboardFormatAvailable(CF_BITMAP) != 0 {
            let hbmp = GetClipboardData(CF_BITMAP);
            hbitmap_to_dib_bytes(hbmp)
                .and_then(|dib| dib_bytes_to_bmp_stream(&dib))
                .map(|bmp| (bmp, false))
        } else {
            None
        };
        CloseClipboard();
        extracted
    }
}

fn quick_bytes_signature(tag: &str, data: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for b in tag.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    // 大图按步长抽样加长度，保证毫秒级完成
    let step = (data.len() / 2048).max(1);
    let mut idx = 0usize;
    while idx < data.len() {
        hash ^= data[idx] as u64;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
        idx += step;
    }
    hash ^ (data.len() as u64)
}

fn capture_current_clipboard_into_history(seq: u32, last_signature: &mut Option<u64>) {
    let unix_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let stem = format!("{unix_ms:016}-{seq:010}");

    // 优先级 1：文件列表（CF_HDROP），统一按三端契约裁剪（<=256 条、单路径 UTF-8 <=4096B 且无控制字符）
    if let Some(raw_paths) = read_files() {
        let paths = sanitize_captured_file_paths(raw_paths);
        if !paths.is_empty() {
            let joined = paths.join("\n");
            let sig = quick_bytes_signature("files:", joined.as_bytes());
            if *last_signature == Some(sig) {
                return;
            }
            crate::clipboard_history::record_captured_files(paths, unix_ms, sig);
            *last_signature = Some(sig);
            return;
        }
    }

    // 优先级 2：剪贴板图像（PNG / CF_DIB / CF_DIBV5 / CF_BITMAP）
    if let Some((raw_bytes, already_png)) = read_clipboard_image_raw() {
        let sig = quick_bytes_signature("image:", &raw_bytes);
        if *last_signature == Some(sig) {
            return;
        }
        let tmp_png = std::env::temp_dir().join(format!(
            "wt-clip-cap-{}-{stem}.png.tmp",
            std::process::id()
        ));
        if let Some((captured, thumb_png)) = decode_and_save_png_with_thumb(&raw_bytes, already_png, &tmp_png) {
            let stored_png = crate::clipboard_history::record_captured_image(
                &tmp_png,
                thumb_png.as_deref(),
                captured.width,
                captured.height,
                unix_ms,
                sig,
            );
            let _ = std::fs::remove_file(&tmp_png);
            if stored_png.is_some() {
                *last_signature = Some(sig);
            }
        } else {
            let _ = std::fs::remove_file(&tmp_png);
        }
        return;
    }

    // 优先级 3：纯文本（CF_UNICODETEXT）
    if let Some(raw_text) = read_raw_text() {
        if raw_text.trim().is_empty() {
            return;
        }
        let text = truncate_captured_text(&raw_text);
        let sig = quick_bytes_signature("text:", text.as_bytes());
        if *last_signature == Some(sig) {
            return;
        }
        crate::clipboard_history::record_captured_text(text, unix_ms, sig);
        *last_signature = Some(sig);
    }
}

fn run_capture_worker(coordinator: std::sync::Arc<CaptureCoordinator>) {
    let mut last_signature: Option<u64> = None;
    coordinator.run_loop(CAPTURE_DEBOUNCE, |seq| {
        if is_capture_muted() {
            return sequence_number();
        }
        capture_current_clipboard_into_history(seq, &mut last_signature);
        seq
    });
}

#[cfg(test)]
mod tests {
    use super::{
        decode_and_save_png, dib_bytes_to_bmp_stream, parse_dib_dimensions_slice,
        parse_utf16_clipboard_slice, parse_utf16_raw_slice, ClipboardPayload,
    };

    #[test]
    fn bounded_clipboard_readers_reject_truncated_headers_and_unterminated_text() {
        assert_eq!(parse_utf16_clipboard_slice(&[]), None);
        assert_eq!(parse_utf16_clipboard_slice(&[0x41]), None);
        assert_eq!(parse_utf16_raw_slice(&[]), None);
        // 原始读取保留前后空白与无 '\0' 边界
        assert_eq!(
            parse_utf16_raw_slice(&[b' ', 0, b'A', 0, b' ', 0]),
            Some(" A ".to_string())
        );
        // 缺少 '\0' 结束符的 4 字节 UTF-16 切片只能在边界内安全读取到 "AB"
        assert_eq!(
            parse_utf16_clipboard_slice(&[b'A', 0, b'B', 0]),
            Some("AB".to_string())
        );
        assert_eq!(
            parse_utf16_clipboard_slice(&[b' ', 0, b'X', 0, 0, 0, b'Z', 0]),
            Some("X".to_string())
        );

        assert_eq!(parse_dib_dimensions_slice(&[]), None);
        assert_eq!(parse_dib_dimensions_slice(&[40, 0, 0, 0, 10, 0, 0, 0]), None);
        let mut dib = [0u8; 12];
        dib[0..4].copy_from_slice(&40u32.to_le_bytes());
        dib[4..8].copy_from_slice(&320i32.to_le_bytes());
        dib[8..12].copy_from_slice(&(-240i32).to_le_bytes());
        assert_eq!(parse_dib_dimensions_slice(&dib), Some((320, 240)));
    }

    #[test]
    fn capsule_labels_summarize_text_files_and_images() {
        let text = ClipboardPayload::Text("  剪贴板  \n第二行".into());
        assert_eq!(text.kind(), "text");
        assert_eq!(text.capsule_label(), "剪贴板");

        let long_text = ClipboardPayload::Text("https://github.com/dbt64/webtools-plugin".into());
        assert!(long_text.capsule_label().ends_with('…'));

        let files = ClipboardPayload::Files(vec![
            r"D:\Docs\report.pdf".into(),
            r"D:\Docs\slide.pptx".into(),
        ]);
        assert_eq!(files.kind(), "files");
        assert_eq!(files.capsule_label(), "report.pdf 等 2 项");

        let img = ClipboardPayload::Image {
            width: 731,
            height: 639,
            png_path: None,
        };
        assert_eq!(img.kind(), "image");
        assert_eq!(img.capsule_label(), "图像 731×639");
    }

    #[test]
    fn dib_stream_decodes_and_saves_valid_png_with_thumbnail() {
        let width = 4i32;
        let height = 4i32;
        let pixel_bytes = (width * height * 4) as usize;
        let mut dib = vec![0u8; 40 + pixel_bytes];
        dib[0..4].copy_from_slice(&40u32.to_le_bytes());
        dib[4..8].copy_from_slice(&width.to_le_bytes());
        dib[8..12].copy_from_slice(&height.to_le_bytes());
        dib[12..14].copy_from_slice(&1u16.to_le_bytes());
        dib[14..16].copy_from_slice(&32u16.to_le_bytes());
        dib[20..24].copy_from_slice(&(pixel_bytes as u32).to_le_bytes());
        for chunk in dib[40..].chunks_exact_mut(4) {
            chunk.copy_from_slice(&[0x33, 0x66, 0x99, 0xff]);
        }

        let bmp = dib_bytes_to_bmp_stream(&dib).expect("valid 32bpp DIB should become BMP stream");
        let temp_path = std::env::temp_dir().join(format!(
            "webtools-dib-test-{}.png",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&temp_path);

        let (captured, thumb_png) = super::decode_and_save_png_with_thumb(&bmp, false, &temp_path)
            .expect("WIC should decode BMP stream and write PNG");
        assert_eq!(captured.width, 4);
        assert_eq!(captured.height, 4);
        assert_eq!(captured.preview_width, 4);
        assert_eq!(captured.preview_height, 4);
        assert_eq!(captured.preview_rgba.len(), 4 * 4 * 4);
        let thumb_bytes = thumb_png.expect("pre-encoded PNG thumbnail should be produced");
        assert!(thumb_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
        let written = std::fs::read(&temp_path).expect("PNG file should exist");
        assert!(written.starts_with(b"\x89PNG\r\n\x1a\n"));

        let roundtrip_path = std::env::temp_dir().join(format!(
            "webtools-png-roundtrip-{}.png",
            std::process::id()
        ));
        let roundtrip = decode_and_save_png(&written, true, &roundtrip_path)
            .expect("WIC should decode encoded PNG back cleanly");
        assert_eq!(roundtrip.width, 4);
        assert_eq!(roundtrip.height, 4);

        let _ = std::fs::remove_file(&temp_path);
        let _ = std::fs::remove_file(&roundtrip_path);
    }

    #[test]
    fn freshness_tracker_enforces_ttl_one_shot_consumption_and_self_write_mute() {
        use super::{ClipboardFreshnessTracker, SELF_WRITE_MUTE_DURATION};
        use std::time::{Duration, Instant};

        let ttl = Duration::from_secs(3);
        let t0 = Instant::now();
        let mut tracker = ClipboardFreshnessTracker::new(10);
        tracker.set_watcher_registered(10);

        // 启动前已存在的历史剪贴板不触发自动带入
        assert!(!tracker.consume_fresh(10, ttl, t0 + Duration::from_millis(50)));

        // 用户复制后，有效期内首次打开带入，二次打开已被一次性消费
        let t_copy = t0 + Duration::from_secs(1);
        tracker.on_clipboard_update(11, t_copy);
        assert!(tracker.consume_fresh(11, ttl, t_copy + Duration::from_millis(500)));
        assert!(!tracker.consume_fresh(11, ttl, t_copy + Duration::from_millis(800)));

        // 同内容再次复制（序列号递增），在 TTL 内可再次触发
        let t_copy2 = t_copy + Duration::from_secs(2);
        tracker.on_clipboard_update(12, t_copy2);
        assert!(tracker.consume_fresh(12, ttl, t_copy2 + Duration::from_millis(200)));

        // 超过 TTL 后自动失效，不再带入陈年剪贴板
        let t_copy3 = t_copy2 + Duration::from_secs(1);
        tracker.on_clipboard_update(13, t_copy3);
        assert!(!tracker.consume_fresh(13, ttl, t_copy3 + Duration::from_secs(3)));

        // TTL 为 0 时彻底关闭自动带入
        let t_copy4 = t_copy3 + Duration::from_secs(5);
        tracker.on_clipboard_update(14, t_copy4);
        assert!(!tracker.consume_fresh(14, Duration::ZERO, t_copy4 + Duration::from_millis(10)));

        // 内部写剪贴板（300ms 静默窗）不会自触发，静默结束后新复制正常生效
        let t_write = t_copy4 + Duration::from_secs(1);
        tracker.mute_self_write(t_write);
        tracker.on_clipboard_update(15, t_write + Duration::from_millis(100));
        tracker.sync_after_self_write(15, t_write + Duration::from_millis(120));
        assert!(!tracker.consume_fresh(15, ttl, t_write + Duration::from_millis(200)));

        let t_after_mute = t_write + Duration::from_millis(120) + SELF_WRITE_MUTE_DURATION + Duration::from_millis(20);
        tracker.on_clipboard_update(16, t_after_mute);
        assert!(tracker.consume_fresh(16, ttl, t_after_mute + Duration::from_millis(100)));

        // 模拟 Ctrl+C 选区捕获期间及结束后 300ms 延迟到达的剪贴板更新全部静默
        let t_capture = t_after_mute + Duration::from_secs(1);
        tracker.begin_internal_capture();
        tracker.on_clipboard_update(17, t_capture + Duration::from_millis(20));
        tracker.end_internal_capture(18, t_capture + Duration::from_millis(50));
        tracker.on_clipboard_update(19, t_capture + Duration::from_millis(100));
        assert!(!tracker.consume_fresh(19, ttl, t_capture + Duration::from_millis(200)));

        // 刚复制完极短时间内 WM_CLIPBOARDUPDATE 尚未调度到托盘线程：允许竞态消费一次，迟到通知自动去重
        let t_race = t_capture + Duration::from_secs(1);
        assert!(tracker.consume_fresh(20, ttl, t_race));
        tracker.on_clipboard_update(20, t_race + Duration::from_millis(15));
        assert!(!tracker.consume_fresh(20, ttl, t_race + Duration::from_millis(30)));
    }

    #[test]
    fn truncate_captured_text_enforces_char_and_utf8_byte_ceilings() {
        let ascii = "a".repeat(super::CAPTURE_MAX_TEXT_CHARS + 50);
        let truncated_ascii = super::truncate_captured_text(&ascii);
        assert_eq!(truncated_ascii.chars().count(), super::CAPTURE_MAX_TEXT_CHARS);

        // 4 字节表情符号 200_000 个会占 800_000 字节；多出字符必须按 UTF-8 字节上限截断
        let emoji = "😀".repeat(200_010);
        let truncated_emoji = super::truncate_captured_text(&emoji);
        assert!(truncated_emoji.len() <= super::CAPTURE_MAX_TEXT_UTF8_BYTES);
        assert_eq!(truncated_emoji.chars().count(), 200_000);

        let mixed = format!("a{}", "😀".repeat(200_005));
        let truncated_mixed = super::truncate_captured_text(&mixed);
        assert!(truncated_mixed.len() <= super::CAPTURE_MAX_TEXT_UTF8_BYTES);
        assert!(truncated_mixed.chars().count() <= super::CAPTURE_MAX_TEXT_CHARS);
    }

    #[test]
    fn sanitize_captured_file_paths_truncates_to_256_and_drops_oversized_or_control_paths() {
        let mut raw: Vec<String> = (0..300).map(|i| format!(r"C:\files\item-{i}.txt")).collect();
        raw.insert(0, format!(r"C:\huge\{}.txt", "x".repeat(5000)));
        raw.insert(1, "C:\\bad\npath.txt".into());
        raw.insert(2, "C:\\bad\x7fpath.txt".into());

        let cleaned = super::sanitize_captured_file_paths(raw);
        assert_eq!(cleaned.len(), 256);
        assert_eq!(cleaned[0], r"C:\files\item-0.txt");
        assert_eq!(cleaned[255], r"C:\files\item-255.txt");
        assert!(cleaned.iter().all(|p| p.len() <= 4096));
    }

    #[test]
    fn capture_coordinator_flush_returns_immediately_when_idle() {
        use super::CaptureCoordinator;
        use std::time::{Duration, Instant};

        let coord = CaptureCoordinator::new();
        let start = Instant::now();
        // muted 或 seq == 0 且无挂起采集时应 0ms 立即返回
        assert!(coord.flush(0, false, Duration::from_millis(120)));
        assert!(coord.flush(5, true, Duration::from_millis(120)));
        assert!(start.elapsed() < Duration::from_millis(20));
    }

    #[test]
    fn capture_coordinator_flush_bypasses_debounce_and_waits_for_completion() {
        use super::CaptureCoordinator;
        use std::sync::{Arc, Mutex};
        use std::time::{Duration, Instant};

        let coord = Arc::new(CaptureCoordinator::new());
        let captured = Arc::new(Mutex::new(Vec::<u32>::new()));
        let worker_coord = Arc::clone(&coord);
        let worker_captured = Arc::clone(&captured);
        let handle = std::thread::spawn(move || {
            // 故意设置 500ms 长防抖，验证 flush 能立即跳过剩余防抖
            worker_coord.run_loop(Duration::from_millis(500), |seq| {
                worker_captured.lock().unwrap().push(seq);
                seq
            });
        });

        coord.notify(11);
        let start = Instant::now();
        assert!(coord.flush(11, false, Duration::from_millis(150)));
        assert!(
            start.elapsed() < Duration::from_millis(120),
            "flush should skip 500ms debounce, elapsed={:?}",
            start.elapsed()
        );
        assert_eq!(*captured.lock().unwrap(), vec![11]);

        // 未经过 notify 直接 flush 携带新 current_seq（模拟 WM_CLIPBOARDUPDATE 尚未调度到达）也应立刻补采
        let start2 = Instant::now();
        assert!(coord.flush(12, false, Duration::from_millis(150)));
        assert!(start2.elapsed() < Duration::from_millis(120));
        assert_eq!(*captured.lock().unwrap(), vec![11, 12]);

        // 追平后再次 flush 同 seq 应 0ms 直返且不重复采集
        let start3 = Instant::now();
        assert!(coord.flush(12, false, Duration::from_millis(150)));
        assert!(start3.elapsed() < Duration::from_millis(20));
        assert_eq!(*captured.lock().unwrap(), vec![11, 12]);

        coord.shutdown();
        handle.join().unwrap();
    }

    #[test]
    fn capture_coordinator_flush_respects_timeout_without_blocking() {
        use super::CaptureCoordinator;
        use std::sync::Arc;
        use std::time::{Duration, Instant};

        let coord = Arc::new(CaptureCoordinator::new());
        let worker_coord = Arc::clone(&coord);
        let handle = std::thread::spawn(move || {
            worker_coord.run_loop(Duration::from_millis(500), |seq| {
                std::thread::sleep(Duration::from_millis(120));
                seq
            });
        });

        coord.notify(21);
        let start = Instant::now();
        assert!(!coord.flush(21, false, Duration::from_millis(25)));
        let elapsed = start.elapsed();
        assert!(
            elapsed < Duration::from_millis(90),
            "timed-out flush should return promptly, elapsed={elapsed:?}"
        );

        // 等待后台慢采集最终落盘后再校验再次 flush 成功
        assert!(coord.flush(21, false, Duration::from_millis(250)));
        coord.shutdown();
        handle.join().unwrap();
    }
}
