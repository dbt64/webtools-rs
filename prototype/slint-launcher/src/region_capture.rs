//! NativeHost's user-driven region picker. Only a completed drag emits bytes.
//! Screen pixels and the frozen frame never cross the process boundary.
use std::{
    io::{Read, Write},
    ptr::{null, null_mut},
    time::Instant,
};
use windows_sys::{
    core::w,
    Win32::{
        Foundation::*,
        Graphics::{Dwm::DwmFlush, Gdi::*},
        System::{LibraryLoader::GetModuleHandleW, Threading::CreateMutexW},
        UI::{
            HiDpi::*,
            Input::KeyboardAndMouse::{SetCapture, VK_ESCAPE},
            WindowsAndMessaging::*,
        },
    },
};

#[derive(Clone, Copy)]
struct Screen {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Area {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

impl Screen {
    // Always convert absolute physical pixels to a top-down bitmap once.
    fn local(self, (x, y): (i32, i32)) -> (i32, i32) {
        (
            x.saturating_sub(self.x).clamp(0, self.width - 1),
            y.saturating_sub(self.y).clamp(0, self.height - 1),
        )
    }
    fn selection(self, a: (i32, i32), b: (i32, i32)) -> Option<Area> {
        let (x, y) = self.local(a);
        let (u, v) = self.local(b);
        if x == u || y == v {
            return None;
        }
        Some(Area {
            x: x.min(u),
            y: y.min(v),
            width: (x - u).abs() + 1,
            height: (y - v).abs() + 1,
        })
    }
}

fn encode(pixels: &[u8], stride: i32, a: Area) -> Result<Vec<u8>, &'static str> {
    if stride <= 0
        || a.x < 0
        || a.y < 0
        || !(1..=16384).contains(&a.width)
        || !(1..=16384).contains(&a.height)
        || a.width * a.height > 67_108_864
        || a.x > stride - a.width
        || a.y as usize + a.height as usize > pixels.len() / (stride as usize * 4)
    {
        return Err("invalid region dimensions");
    }
    let mut rgb = Vec::with_capacity((a.width * a.height * 3) as usize);
    for row in a.y..a.y + a.height {
        let i = (row as usize * stride as usize + a.x as usize) * 4;
        for p in pixels[i..i + a.width as usize * 4].chunks_exact(4) {
            rgb.extend_from_slice(&[p[2], p[1], p[0]]);
        }
    }
    let mut buffer = Vec::new();
    let mut encoder = png::Encoder::new(&mut buffer, a.width as u32, a.height as u32);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder.write_header().map_err(|_| "PNG header")?;
    writer.write_image_data(&rgb).map_err(|_| "PNG data")?;
    writer.finish().map_err(|_| "PNG finish")?;
    if buffer.len() > 20 * 1024 * 1024 {
        return Err("region exceeds 20 MiB");
    }
    Ok(buffer)
}

struct Frame {
    screen: Screen,
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    pixels: *mut u8,
}

impl Drop for Frame {
    fn drop(&mut self) {
        unsafe {
            if !self.previous.is_null() {
                SelectObject(self.dc, self.previous);
            }
            if !self.bitmap.is_null() {
                DeleteObject(self.bitmap);
            }
            if !self.dc.is_null() {
                DeleteDC(self.dc);
            }
        }
    }
}

impl Frame {
    unsafe fn from_dc(source: HDC, screen: Screen, raster: u32) -> Result<Self, &'static str> {
        let Screen {
            x,
            y,
            width,
            height,
        } = screen;
        if width <= 0 || height <= 0 || i64::from(width) * i64::from(height) > 67_108_864 {
            return Err("unsupported virtual desktop size");
        }
        let mut frame = Self {
            screen,
            dc: CreateCompatibleDC(source),
            bitmap: null_mut(),
            previous: null_mut(),
            pixels: null_mut(),
        };
        if frame.dc.is_null() {
            return Err("memory DC");
        }
        let mut info = BITMAPINFO::default();
        info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = width;
        info.bmiHeader.biHeight = -height;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = BI_RGB;
        let mut bits = null_mut();
        frame.bitmap = CreateDIBSection(source, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if frame.bitmap.is_null() || bits.is_null() {
            return Err("screen bitmap");
        }
        frame.pixels = bits.cast();
        frame.previous = SelectObject(frame.dc, frame.bitmap);
        if frame.previous.is_null()
            || BitBlt(frame.dc, 0, 0, width, height, source, x, y, raster) == 0
            || GdiFlush() == 0
        {
            return Err("screen transfer");
        }
        Ok(frame)
    }

    unsafe fn uninitialized(source: HDC, screen: Screen) -> Result<Self, &'static str> {
        let Screen { width, height, .. } = screen;
        if width <= 0 || height <= 0 || i64::from(width) * i64::from(height) > 67_108_864 {
            return Err("unsupported virtual desktop size");
        }
        let mut frame = Self {
            screen,
            dc: CreateCompatibleDC(source),
            bitmap: null_mut(),
            previous: null_mut(),
            pixels: null_mut(),
        };
        if frame.dc.is_null() {
            return Err("memory DC");
        }
        let mut info = BITMAPINFO::default();
        info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = width;
        info.bmiHeader.biHeight = -height;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = BI_RGB;
        let mut bits = null_mut();
        frame.bitmap = CreateDIBSection(source, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if frame.bitmap.is_null() || bits.is_null() {
            return Err("offscreen bitmap");
        }
        frame.pixels = bits.cast();
        frame.previous = SelectObject(frame.dc, frame.bitmap);
        if frame.previous.is_null() {
            return Err("select offscreen bitmap");
        }
        Ok(frame)
    }

    /// Pre-bake the darkened background once in memory (`alpha = 145 / 255` over black)
    /// and copy an identical initial frame into a dedicated offscreen back buffer.
    /// Eliminates all per-mousemove fullscreen black fills and fullscreen AlphaBlend passes.
    unsafe fn create_offscreen_pair(&self) -> Result<(Self, Self), &'static str> {
        let dimmed = Self::uninitialized(self.dc, self.screen)?;
        let back = Self::uninitialized(self.dc, self.screen)?;
        let byte_len = (self.screen.width as usize)
            .saturating_mul(self.screen.height as usize)
            .saturating_mul(4);
        let src = std::slice::from_raw_parts(self.pixels, byte_len);
        let dim_dst = std::slice::from_raw_parts_mut(dimmed.pixels, byte_len);
        for (d, s) in dim_dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
            d[0] = ((u32::from(s[0]) * 145 + 127) / 255) as u8;
            d[1] = ((u32::from(s[1]) * 145 + 127) / 255) as u8;
            d[2] = ((u32::from(s[2]) * 145 + 127) / 255) as u8;
            d[3] = 0;
        }
        std::ptr::copy_nonoverlapping(dimmed.pixels, back.pixels, byte_len);
        let _ = GdiFlush();
        Ok((dimmed, back))
    }

    fn cropped(&self, area: Area) -> Result<Vec<u8>, &'static str> {
        let n = (self.screen.width * self.screen.height * 4) as usize;
        // The DIB is top-down, 32bpp, and owned by self until encoding finishes.
        let bytes = unsafe { std::slice::from_raw_parts(self.pixels, n) };
        encode(bytes, self.screen.width, area)
    }
}

fn clamp_rect(r: RECT, width: i32, height: i32) -> Option<RECT> {
    let left = r.left.clamp(0, width);
    let top = r.top.clamp(0, height);
    let right = r.right.clamp(0, width);
    let bottom = r.bottom.clamp(0, height);
    if right > left && bottom > top {
        Some(RECT {
            left,
            top,
            right,
            bottom,
        })
    } else {
        None
    }
}

fn union_rect(a: Option<RECT>, b: Option<RECT>) -> Option<RECT> {
    match (a, b) {
        (Some(x), Some(y)) => Some(RECT {
            left: x.left.min(y.left),
            top: x.top.min(y.top),
            right: x.right.max(y.right),
            bottom: x.bottom.max(y.bottom),
        }),
        (Some(x), None) => Some(x),
        (None, Some(y)) => Some(y),
        (None, None) => None,
    }
}

struct SolidBrushGuard(HBRUSH);
const BORDER_COLOR: u32 = 0x00e7cf35;

impl Drop for SolidBrushGuard {
    fn drop(&mut self) {
        unsafe {
            if !self.0.is_null() {
                DeleteObject(self.0.cast());
            }
        }
    }
}

struct Overlay<'a> {
    frame: &'a Frame,
    dimmed: Frame,
    back: Frame,
    border_brush: SolidBrushGuard,
    start: Option<(i32, i32)>,
    cursor: (i32, i32),
    prev_sel_dirty: Option<RECT>,
    prev_label_dirty: Option<RECT>,
}

impl<'a> Overlay<'a> {
    unsafe fn new(
        frame: &'a Frame,
        start: Option<(i32, i32)>,
        cursor: (i32, i32),
    ) -> Result<Self, &'static str> {
        let (dimmed, back) = frame.create_offscreen_pair()?;
        let brush = CreateSolidBrush(BORDER_COLOR);
        if brush.is_null() {
            return Err("border brush");
        }
        let mut overlay = Self {
            frame,
            dimmed,
            back,
            border_brush: SolidBrushGuard(brush),
            start,
            cursor,
            prev_sel_dirty: None,
            prev_label_dirty: None,
        };
        overlay.compose_back_buffer();
        Ok(overlay)
    }

    fn area(&self) -> Option<Area> {
        self.frame.screen.selection(self.start?, self.cursor)
    }

    /// Compose the entire next visual state inside `self.back.dc` (offscreen memory DC)
    /// by restoring only previous dirty regions from pre-baked `self.dimmed.dc`,
    /// then drawing the current crisp selection and HUD label.
    /// Returns the unioned dirty rectangles that changed since the previous frame.
    unsafe fn compose_back_buffer(&mut self) -> (Option<RECT>, Option<RECT>) {
        let s = self.frame.screen;
        for dirty in [self.prev_sel_dirty, self.prev_label_dirty].into_iter().flatten() {
            BitBlt(
                self.back.dc,
                dirty.left,
                dirty.top,
                dirty.right - dirty.left,
                dirty.bottom - dirty.top,
                self.dimmed.dc,
                dirty.left,
                dirty.top,
                SRCCOPY,
            );
        }

        let mut curr_sel_dirty = None;
        let mut outline = None;
        let mut text = String::from("拖动框选   ·   Esc 或右键取消");
        if let Some(a) = self.area() {
            BitBlt(
                self.back.dc,
                a.x,
                a.y,
                a.width,
                a.height,
                self.frame.dc,
                a.x,
                a.y,
                SRCCOPY,
            );
            // Keep the outer stroke visible at the limits of the virtual desktop.
            // Only the preview is bounded here; the crop uses the original frame.
            let border = RECT {
                left: (a.x - 1).max(0),
                top: (a.y - 1).max(0),
                right: (a.x + a.width + 1).min(s.width),
                bottom: (a.y + a.height + 1).min(s.height),
            };
            outline = Some(border);
            curr_sel_dirty = clamp_rect(
                RECT {
                    left: border.left - 1,
                    top: border.top - 1,
                    right: border.right + 1,
                    bottom: border.bottom + 1,
                },
                s.width,
                s.height,
            );
            text = format!(
                "{} × {} px   ·   松开确认   ·   Esc 取消",
                a.width, a.height
            );
        }

        let (cx, cy) = s.local(self.cursor);
        let x = (cx + 16).min((s.width - 324).max(0));
        let y = if cy + 60 > s.height {
            (cy - 52).max(0)
        } else {
            cy + 20
        };
        let mut label = RECT {
            left: x,
            top: y,
            right: x + 320,
            bottom: y + 32,
        };
        let curr_label_dirty = clamp_rect(label, s.width, s.height);
        FillRect(self.back.dc, &label, GetStockObject(BLACK_BRUSH).cast());
        SetTextColor(self.back.dc, 0x00ffffff);
        SetBkMode(self.back.dc, TRANSPARENT as i32);
        let wide: Vec<u16> = text.encode_utf16().collect();
        DrawTextW(
            self.back.dc,
            wide.as_ptr(),
            wide.len() as i32,
            &mut label,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
        // A reverse drag can put the label across the selection boundary.
        if let Some(border) = outline {
            FrameRect(self.back.dc, &border, self.border_brush.0);
        }

        let sel_invalidate = union_rect(self.prev_sel_dirty, curr_sel_dirty);
        let label_invalidate = union_rect(self.prev_label_dirty, curr_label_dirty);
        self.prev_sel_dirty = curr_sel_dirty;
        self.prev_label_dirty = curr_label_dirty;
        (sel_invalidate, label_invalidate)
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        // UpdateWindow sends WM_PAINT synchronously, without going through GetMessage.
        // Use the same blit for these paints and for queued exposure events. Store
        // only the HDC, never a pointer into the mutably borrowed Overlay.
        WM_PAINT => {
            let back = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as HDC;
            if back.is_null() {
                return DefWindowProcW(hwnd, msg, w, l);
            }
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut ps);
            let r = ps.rcPaint;
            if !dc.is_null() && r.right > r.left && r.bottom > r.top {
                BitBlt(
                    dc, r.left, r.top, r.right - r.left, r.bottom - r.top,
                    back, r.left, r.top, SRCCOPY,
                );
            }
            EndPaint(hwnd, &ps);
            0
        }
        WM_ERASEBKGND => 1,
        WM_CLOSE | WM_CANCELMODE | WM_DISPLAYCHANGE | WM_CAPTURECHANGED | WM_DESTROY => {
            if GetWindowLongPtrW(hwnd, GWLP_USERDATA) != 0 {
                PostQuitMessage(0);
            }
            0
        }
        WM_ACTIVATEAPP if w == 0 && GetWindowLongPtrW(hwnd, GWLP_USERDATA) != 0 => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}

struct PickerWindow(HWND);

impl PickerWindow {
    /// Bind before showing the popup. The backing DC must outlive this guard.
    unsafe fn bind(hwnd: HWND, back: HDC) -> Result<Self, &'static str> {
        let window = Self(hwnd);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, back as isize);
        if GetWindowLongPtrW(hwnd, GWLP_USERDATA) != back as isize {
            return Err("overlay back buffer");
        }
        Ok(window)
    }
}

impl Drop for PickerWindow {
    fn drop(&mut self) {
        unsafe {
            // Disarm cancellation before our own teardown. A stale WM_QUIT would
            // otherwise cancel the next picker on the same thread.
            SetWindowLongPtrW(self.0, GWLP_USERDATA, 0);
            DestroyWindow(self.0);
        }
    }
}

const DEFAULT_INTERACTION_TIMEOUT_MS: u64 = 165_000;
const MIN_INTERACTION_TIMEOUT_MS: u64 = 1_000;
const MAX_INTERACTION_TIMEOUT_MS: u64 = 165_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CaptureRequestHeader {
    emit_v2_events: bool,
    interaction_timeout_ms: u64,
}

fn parse_request_header(line: &str) -> Result<CaptureRequestHeader, &'static str> {
    let trimmed = line.trim_end_matches(['\r', '\n']);
    if trimmed == "WT_REGION_V1" {
        return Ok(CaptureRequestHeader {
            emit_v2_events: false,
            interaction_timeout_ms: DEFAULT_INTERACTION_TIMEOUT_MS,
        });
    }
    if trimmed == "WT_REGION_V2" {
        return Ok(CaptureRequestHeader {
            emit_v2_events: true,
            interaction_timeout_ms: DEFAULT_INTERACTION_TIMEOUT_MS,
        });
    }
    if let Some(raw_ms) = trimmed.strip_prefix("WT_REGION_V2:") {
        let ms: u64 = raw_ms.parse().map_err(|_| "invalid capture budget")?;
        if !(MIN_INTERACTION_TIMEOUT_MS..=MAX_INTERACTION_TIMEOUT_MS).contains(&ms) {
            return Err("capture budget out of range");
        }
        return Ok(CaptureRequestHeader {
            emit_v2_events: true,
            interaction_timeout_ms: ms,
        });
    }
    Err("invalid capture request")
}

fn emit_v2_control_event(enabled: bool, event: &str) {
    if !enabled {
        return;
    }
    let mut stderr = std::io::stderr().lock();
    let _ = writeln!(stderr, "WT_REGION_EVT_V2:{event}");
    let _ = stderr.flush();
}

unsafe fn choose(
    frame: &Frame,
    interaction_timeout_ms: u64,
    emit_v2_events: bool,
) -> Result<Option<Area>, &'static str> {
    let s = frame.screen;
    let instance = GetModuleHandleW(null());
    let class = WNDCLASSW {
        hInstance: instance,
        lpszClassName: w!("WebTools.RegionPicker"),
        lpfnWndProc: Some(window_proc),
        hCursor: LoadCursorW(null_mut(), IDC_CROSS),
        ..Default::default()
    };
    if RegisterClassW(&class) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
        return Err("overlay class");
    }
    let mut point = POINT::default();
    if GetCursorPos(&mut point) == 0 {
        return Err("cursor");
    }
    // Declare the backing bitmap before the HWND guard so it outlives all paints.
    let mut state = Overlay::new(frame, None, (point.x, point.y))?;
    let hwnd = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
        class.lpszClassName,
        w!("WebTools 框选截图"),
        WS_POPUP,
        s.x,
        s.y,
        s.width,
        s.height,
        null_mut(),
        null_mut(),
        instance,
        null(),
    );
    if hwnd.is_null() {
        return Err("overlay creation");
    }
    let _window = PickerWindow::bind(hwnd, state.back.dc)?;
    // The host starts this mode with the console hidden. Explicitly show only
    // the selection popup, independently of STARTUPINFO's initial show flag.
    if SetWindowPos(
        hwnd,
        HWND_TOPMOST,
        s.x,
        s.y,
        s.width,
        s.height,
        SWP_SHOWWINDOW,
    ) == 0
        || IsWindowVisible(hwnd) == 0
    {
        return Err("overlay visibility");
    }
    SetForegroundWindow(hwnd);
    InvalidateRect(hwnd, null(), 0);
    UpdateWindow(hwnd);
    emit_v2_control_event(emit_v2_events, "INTERACTION_STARTED");
    pump(hwnd, &mut state, interaction_timeout_ms)
}

unsafe fn pump(
    hwnd: HWND,
    state: &mut Overlay<'_>,
    interaction_timeout_ms: u64,
) -> Result<Option<Area>, &'static str> {
    let started = Instant::now();
    if SetTimer(hwnd, 1, 200, None) == 0 {
        return Err("overlay timer");
    }
    let mut msg = MSG::default();
    loop {
        match GetMessageW(&mut msg, null_mut(), 0, 0) {
            0 => return Ok(None),
            -1 => return Err("overlay message"),
            _ => {}
        }
        if started.elapsed().as_millis() >= u128::from(interaction_timeout_ms) {
            return Ok(None);
        }
        match msg.message {
            WM_RBUTTONDOWN => return Ok(None),
            WM_KEYDOWN if msg.wParam == VK_ESCAPE as usize => return Ok(None),
            WM_LBUTTONDOWN | WM_MOUSEMOVE | WM_LBUTTONUP => {
                // Coalesce consecutive queued WM_MOUSEMOVE events for the same overlay HWND
                // without ever skipping past WM_LBUTTONUP, clicks, or keyboard messages.
                let mut latest_pt = msg.pt;
                if msg.message == WM_MOUSEMOVE {
                    let mut peeked = MSG::default();
                    while PeekMessageW(&mut peeked, hwnd, 0, 0, PM_NOREMOVE) != 0 {
                        if peeked.hwnd != hwnd || peeked.message != WM_MOUSEMOVE {
                            break;
                        }
                        if PeekMessageW(&mut peeked, hwnd, WM_MOUSEMOVE, WM_MOUSEMOVE, PM_REMOVE) == 0 {
                            break;
                        }
                        latest_pt = peeked.pt;
                    }
                }

                let prev_cursor = state.cursor;
                let prev_start = state.start;
                // MSG.pt is the physical cursor position at the time of this event.
                state.cursor = (latest_pt.x, latest_pt.y);
                if msg.message == WM_LBUTTONDOWN {
                    state.start = Some(state.cursor);
                    SetCapture(hwnd);
                } else if msg.message == WM_LBUTTONUP && state.start.is_some() {
                    return Ok(state.area());
                }
                if state.cursor != prev_cursor || state.start != prev_start {
                    let (sel_dirty, label_dirty) = state.compose_back_buffer();
                    if let Some(r) = sel_dirty {
                        InvalidateRect(hwnd, &r, 0);
                    }
                    if let Some(r) = label_dirty {
                        InvalidateRect(hwnd, &r, 0);
                    }
                    UpdateWindow(hwnd);
                }
            }
            _ => {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

struct SinglePicker(HANDLE);
impl Drop for SinglePicker {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}
fn acquire() -> Result<SinglePicker, &'static str> {
    unsafe {
        let handle = CreateMutexW(null(), 0, w!("Local\\WebTools.NativeHost.RegionPicker.v1"));
        if handle.is_null() {
            return Err("capture mutex");
        }
        let lock = SinglePicker(handle);
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return Err("capture busy");
        }
        Ok(lock)
    }
}

pub fn run() -> Result<(), &'static str> {
    let mut line = Vec::with_capacity(32);
    let mut byte = [0u8; 1];
    loop {
        std::io::stdin()
            .read_exact(&mut byte)
            .map_err(|_| "missing capture request")?;
        line.push(byte[0]);
        if byte[0] == b'\n' {
            break;
        }
        if line.len() > 64 {
            return Err("invalid capture request");
        }
    }
    let header_str = std::str::from_utf8(&line).map_err(|_| "invalid capture request")?;
    let request = parse_request_header(header_str)?;
    let _guard = acquire()?;
    // This NativeHost mode serves one request. With no owner, discard the in-memory frame.
    std::thread::spawn(|| {
        let _ = std::io::stdin().read(&mut [0u8; 1]);
        std::process::exit(0);
    });
    let frame = unsafe {
        if SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2).is_null() {
            return Err("per-monitor DPI unavailable");
        }
        let screen = Screen {
            x: GetSystemMetrics(SM_XVIRTUALSCREEN),
            y: GetSystemMetrics(SM_YVIRTUALSCREEN),
            width: GetSystemMetrics(SM_CXVIRTUALSCREEN),
            height: GetSystemMetrics(SM_CYVIRTUALSCREEN),
        };
        if DwmFlush() < 0 {
            return Err("desktop compositor not ready");
        }
        let src = GetDC(null_mut());
        if src.is_null() {
            return Err("screen DC");
        }
        let result = Frame::from_dc(src, screen, SRCCOPY | CAPTUREBLT);
        ReleaseDC(null_mut(), src);
        result?
    };
    if let Some(region) = unsafe {
        choose(
            &frame,
            request.interaction_timeout_ms,
            request.emit_v2_events,
        )
    }? {
        // 在 PNG 编码和管道传输之前立即发出选区确认帧，让宿主精准起算后置 25s 计算预算。
        emit_v2_control_event(request.emit_v2_events, "SELECTION_CONFIRMED");
        if unsafe { GdiFlush() } == 0 {
            return Err("flush screen bitmap");
        }
        let png = frame.cropped(region)?;
        std::io::stdout()
            .lock()
            .write_all(&png)
            .map_err(|_| "capture output")?;
        let _ = std::io::stdout().lock().flush();
        emit_v2_control_event(request.emit_v2_events, "CAPTURE_COMPLETED");
    } else {
        emit_v2_control_event(request.emit_v2_events, "CANCELLED");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Sample the actual target of WM_PAINT. Inspecting the memory bitmap alone
    // cannot catch a missed presentation (e.g. UpdateWindow bypasses GetMessage).
    unsafe fn window_pixel(hwnd: HWND, x: i32, y: i32) -> u32 {
        let dc = GetDC(hwnd);
        assert!(!dc.is_null());
        let color = GetPixel(dc, x, y);
        ReleaseDC(hwnd, dc);
        color
    }

    #[test]
    fn hidden_window_cancels_without_returning_the_synthetic_frame() {
        unsafe {
            let screen = Screen {
                x: 0,
                y: 0,
                width: 12,
                height: 12,
            };
            let src = CreateCompatibleDC(null_mut());
            let frame = Frame::from_dc(src, screen, BLACKNESS).unwrap();
            DeleteDC(src);
            let hwnd = CreateWindowExW(
                0,
                w!("STATIC"),
                null(),
                WS_POPUP,
                0,
                0,
                12,
                12,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            assert!(!hwnd.is_null());
            let _window = PickerWindow(hwnd);
            for (message, key) in [(WM_KEYDOWN, VK_ESCAPE as usize), (WM_RBUTTONDOWN, 0)] {
                assert_ne!(PostMessageW(hwnd, message, key, 0), 0);
                let mut state = Overlay::new(&frame, Some((1, 1)), (7, 7)).unwrap();
                assert_eq!(pump(hwnd, &mut state, DEFAULT_INTERACTION_TIMEOUT_MS).unwrap(), None);
                assert_eq!(IsWindowVisible(hwnd), 0);
            }
        }
    }

    #[test]
    fn real_gdi_blit_crops_the_right_pixel_without_reading_the_desktop() {
        unsafe {
            let s = Screen {
                x: 0,
                y: 0,
                width: 3,
                height: 2,
            };
            let src = CreateCompatibleDC(null_mut());
            assert!(!src.is_null());
            let frame = Frame::from_dc(src, s, BLACKNESS).unwrap();
            DeleteDC(src);
            assert_eq!(SetPixel(frame.dc, 2, 1, 0x00ab3412), 0x00ab3412);
            let copy = Frame::from_dc(frame.dc, s, SRCCOPY).unwrap();
            let bytes = copy
                .cropped(Area {
                    x: 2,
                    y: 1,
                    width: 1,
                    height: 1,
                })
                .unwrap();
            let mut reader = png::Decoder::new(std::io::Cursor::new(bytes))
                .read_info()
                .unwrap();
            let mut rgb = [0; 3];
            reader.next_frame(&mut rgb).unwrap();
            assert_eq!(rgb, [0x12, 0x34, 0xab]);
        }
    }

    #[test]
    fn only_one_overlay_can_hold_the_session_lock() {
        let lock = acquire().unwrap();
        assert!(acquire().is_err());
        drop(lock);
        assert!(acquire().is_ok());
    }

    #[test]
    fn reverse_drag_crosses_negative_origin_and_keeps_edge_pixels() {
        let screen = Screen {
            x: -1920,
            y: -200,
            width: 4480,
            height: 1640,
        };
        assert_eq!(
            screen.selection((1, 1), (-2, -1)),
            Some(Area {
                x: 1918,
                y: 199,
                width: 4,
                height: 3
            })
        );
        assert_eq!(
            screen.selection((-2200, -400), (2600, 1600)),
            Some(Area {
                x: 0,
                y: 0,
                width: 4480,
                height: 1640
            })
        );
        assert_eq!(screen.selection((0, 5), (0, 5)), None);
        assert_eq!(screen.selection((0, 5), (3, 5)), None);
    }

    #[test]
    fn png_contains_only_selected_pixels_in_rgb_order() {
        let pixels = [1, 2, 3, 0, 4, 5, 6, 0, 7, 8, 9, 0, 10, 11, 12, 0];
        let bytes = encode(
            &pixels,
            2,
            Area {
                x: 1,
                y: 0,
                width: 1,
                height: 2,
            },
        )
        .unwrap();
        let mut reader = png::Decoder::new(std::io::Cursor::new(bytes))
            .read_info()
            .unwrap();
        let mut out = [0; 6];
        let info = reader.next_frame(&mut out).unwrap();
        assert_eq!((info.width, info.height), (1, 2));
        assert_eq!(out, [6, 5, 4, 12, 11, 10]);
    }

    #[test]
    fn oversize_or_truncated_frames_are_rejected() {
        assert!(encode(
            &[0; 8],
            2,
            Area {
                x: 0,
                y: 0,
                width: 2,
                height: 2
            }
        )
        .is_err());
        assert!(encode(
            &[],
            1,
            Area {
                x: 0,
                y: 0,
                width: 1,
                height: 16385
            }
        )
        .is_err());
        assert!(encode(
            &[0; 16],
            2,
            Area {
                x: 1,
                y: 0,
                width: 2,
                height: 1
            }
        )
        .is_err());
    }

    #[test]
    fn request_header_supports_v1_v2_and_rejects_out_of_bounds_budget() {
        assert_eq!(
            parse_request_header("WT_REGION_V1\n").unwrap(),
            CaptureRequestHeader {
                emit_v2_events: false,
                interaction_timeout_ms: 165_000,
            }
        );
        assert_eq!(
            parse_request_header("WT_REGION_V2\n").unwrap(),
            CaptureRequestHeader {
                emit_v2_events: true,
                interaction_timeout_ms: 165_000,
            }
        );
        assert_eq!(
            parse_request_header("WT_REGION_V2:45000\n").unwrap(),
            CaptureRequestHeader {
                emit_v2_events: true,
                interaction_timeout_ms: 45_000,
            }
        );
        assert!(parse_request_header("WT_REGION_V2:0\n").is_err());
        assert!(parse_request_header("WT_REGION_V2:165001\n").is_err());
        assert!(parse_request_header("WT_REGION_V2:abc\n").is_err());
        assert!(parse_request_header("WT_REGION_V9\n").is_err());
    }

    #[test]
    fn real_visible_overlay_window_fast_drags_reverse_and_reopen_without_black_flash_or_ghosts() {
        unsafe {
            let screen = Screen {
                x: 40,
                y: 40,
                width: 480,
                height: 320,
            };
            let src = CreateCompatibleDC(null_mut());
            assert!(!src.is_null());
            let frame = Frame::from_dc(src, screen, BLACKNESS).unwrap();
            DeleteDC(src);

            // Fill source frame with a bright non-black pattern (B=100, G=180, R=240).
            let total_bytes = (screen.width * screen.height * 4) as usize;
            let raw = std::slice::from_raw_parts_mut(frame.pixels, total_bytes);
            for px in raw.chunks_exact_mut(4) {
                px[0] = 100;
                px[1] = 180;
                px[2] = 240;
                px[3] = 0;
            }
            let bright_ref: u32 = (100u32 << 16) | (180u32 << 8) | 240u32;
            let dim_b = (100u32 * 145 + 127) / 255;
            let dim_g = (180u32 * 145 + 127) / 255;
            let dim_r = (240u32 * 145 + 127) / 255;
            let dimmed_ref: u32 = (dim_b << 16) | (dim_g << 8) | dim_r;
            assert_ne!(dimmed_ref, 0, "dimmed pixel must never degenerate to pure black");

            let instance = GetModuleHandleW(null());
            let class = WNDCLASSW {
                hInstance: instance,
                lpszClassName: w!("WebTools.RegionPicker"),
                lpfnWndProc: Some(window_proc),
                hCursor: LoadCursorW(null_mut(), IDC_CROSS),
                ..Default::default()
            };
            assert!(
                RegisterClassW(&class) != 0 || GetLastError() == ERROR_CLASS_ALREADY_EXISTS
            );

            // Reopen on the same thread after both cancellation and completion.
            for session_idx in 0..3 {
                let hwnd = CreateWindowExW(
                    WS_EX_TOOLWINDOW,
                    class.lpszClassName,
                    w!("WebTools 框选截图"),
                    WS_POPUP,
                    screen.x,
                    screen.y,
                    screen.width,
                    screen.height,
                    null_mut(),
                    null_mut(),
                    instance,
                    null(),
                );
                assert!(!hwnd.is_null());
                let mut state = Overlay::new(&frame, None, (screen.x + 20, screen.y + 20)).unwrap();
                let _win = PickerWindow::bind(hwnd, state.back.dc).unwrap();

                assert_ne!(
                    SetWindowPos(
                        hwnd,
                        HWND_TOP,
                        screen.x,
                        screen.y,
                        screen.width,
                        screen.height,
                        SWP_SHOWWINDOW | SWP_NOACTIVATE,
                    ),
                    0
                );
                assert_ne!(IsWindowVisible(hwnd), 0);
                InvalidateRect(hwnd, null(), 0);
                UpdateWindow(hwnd);
                assert_eq!(window_pixel(hwnd, 4, 4), dimmed_ref, "session {session_idx}: first frame");

                // 1) Hover moves before pressing mouse button
                for step in 0..25 {
                    state.cursor = (screen.x + 30 + step * 12, screen.y + 25 + step * 6);
                    let (sel_d, lbl_d) = state.compose_back_buffer();
                    assert!(sel_d.is_none());
                    if let Some(r) = lbl_d {
                        InvalidateRect(hwnd, &r, 0);
                    }
                    UpdateWindow(hwnd);
                    // Sample top-left background outside label: never pure black, exact dimmed value.
                    assert_eq!(window_pixel(hwnd, 4, 4), dimmed_ref);
                }

                // 2) Rapid drag across small -> large -> reverse all 4 quadrants around anchor (240, 160)
                let anchor = (screen.x + 240, screen.y + 160);
                state.start = Some(anchor);
                let targets = [
                    (screen.x + 260, screen.y + 180), // small bottom-right
                    (screen.x + 450, screen.y + 300), // large bottom-right
                    (screen.x + 60, screen.y + 40),   // reverse top-left!
                    (screen.x + 430, screen.y + 50),  // reverse top-right!
                    (screen.x + 55, screen.y + 295),  // reverse bottom-left!
                    (screen.x, screen.y),             // touching left and top edges
                    (screen.x + 479, screen.y + 319), // touching right and bottom edges
                    (screen.x + 360, screen.y + 250), // settle bottom-right
                ];
                for &(tx, ty) in &targets {
                    let (sx, sy) = state.cursor;
                    for i in 1..=10 {
                        state.cursor = (sx + (tx - sx) * i / 10, sy + (ty - sy) * i / 10);
                        let (sel_d, lbl_d) = state.compose_back_buffer();
                        if let Some(r) = sel_d {
                            InvalidateRect(hwnd, &r, 0);
                        }
                        if let Some(r) = lbl_d {
                            InvalidateRect(hwnd, &r, 0);
                        }
                        UpdateWindow(hwnd);

                        // A point outside all selections and labels must stay dimmed.
                        assert_eq!(window_pixel(hwnd, 4, 316), dimmed_ref);
                        if let Some(a) = state.area() {
                            if a.width >= 6 && a.height >= 6 {
                                let mid_x = a.x + a.width / 2;
                                let mid_y = a.y + a.height / 2;
                                for (x, y) in [
                                    (mid_x, (a.y - 1).max(0)),
                                    (mid_x, (a.y + a.height).min(screen.height - 1)),
                                    ((a.x - 1).max(0), mid_y),
                                    ((a.x + a.width).min(screen.width - 1), mid_y),
                                ] {
                                    assert_eq!(window_pixel(hwnd, x, y), BORDER_COLOR,
                                        "session {session_idx}: missing outline at {x},{y}");
                                }
                                // Ensure midpoint isn't covered by the HUD label
                                let lbl = state.prev_label_dirty.unwrap_or_default();
                                let in_lbl = mid_x >= lbl.left
                                    && mid_x < lbl.right
                                    && mid_y >= lbl.top
                                    && mid_y < lbl.bottom;
                                if !in_lbl {
                                    assert_eq!(
                                        window_pixel(hwnd, mid_x, mid_y),
                                        bright_ref,
                                        "selected interior must display full-brightness crisp source pixel"
                                    );
                                }
                            }
                        }
                    }
                }

                // The old top/left borders must have been restored after reversal.
                assert_eq!(window_pixel(hwnd, 120, 0), dimmed_ref);
                assert_eq!(window_pixel(hwnd, 0, 80), dimmed_ref);
                if session_idx == 0 {
                    // First session: cancel via Escape
                    assert_ne!(PostMessageW(hwnd, WM_KEYDOWN, VK_ESCAPE as usize, 0), 0);
                    assert_eq!(pump(hwnd, &mut state, DEFAULT_INTERACTION_TIMEOUT_MS).unwrap(), None);
                } else if session_idx == 1 {
                    // Second session: burst 15 queued WM_MOUSEMOVE events followed by WM_LBUTTONUP
                    // to verify coalescing never drops or delays WM_LBUTTONUP!
                    state.start = Some((screen.x + 50, screen.y + 60));
                    for step in 1..=15 {
                        assert_ne!(
                            PostMessageW(
                                hwnd,
                                WM_MOUSEMOVE,
                                0,
                                (((60 + step * 8) << 16) | (50 + step * 10)) as isize,
                            ),
                            0
                        );
                    }
                    assert_ne!(PostMessageW(hwnd, WM_LBUTTONUP, 0, 0), 0);
                    let picked = pump(hwnd, &mut state, DEFAULT_INTERACTION_TIMEOUT_MS).unwrap();
                    assert!(picked.is_some(), "coalesced drag must still deliver final selection on WM_LBUTTONUP");
                } else {
                    assert_ne!(PostMessageW(hwnd, WM_RBUTTONDOWN, 0, 0), 0);
                    assert_eq!(pump(hwnd, &mut state, DEFAULT_INTERACTION_TIMEOUT_MS).unwrap(), None);
                }
            }
        }
    }
}
