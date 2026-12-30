use std::cell::RefCell;
use std::mem::size_of;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{BOOL, COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DwmSetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
    CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, EnumDisplayMonitors, FillRect,
    GetMonitorInfoW, GetStockObject, InvalidateRect, LineTo, MoveToEx, Rectangle, SelectObject,
    SetBkMode, SetTextColor, StretchDIBits, UpdateWindow, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS, DT_CENTER, DT_SINGLELINE, DT_VCENTER, HDC, HGDIOBJ, HMONITOR, MONITORINFO,
    NULL_BRUSH, PAINTSTRUCT, PS_SOLID, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, ReleaseCapture, SetCapture, VK_ESCAPE, VK_RETURN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EnumWindows, GetCursorPos,
    GetMessageW, GetSystemMetrics, GetWindowLongW, GetWindowRect, GetWindowTextW, IsIconic,
    IsWindowVisible, LoadCursorW, PeekMessageW, PostQuitMessage, RegisterClassW,
    SetForegroundWindow, SetWindowDisplayAffinity, SetWindowPos, ShowWindow, TranslateMessage,
    CS_HREDRAW, CS_VREDRAW, GWL_EXSTYLE, HWND_TOPMOST, IDC_CROSS, MSG, PM_REMOVE, SM_CXSCREEN,
    SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_SHOW, WDA_EXCLUDEFROMCAPTURE, WM_CAPTURECHANGED,
    WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT,
    WM_RBUTTONDOWN, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    WS_VISIBLE,
};

use crate::i18n::{is_en, tr};
use crate::types::{diag_log, CapturedImage, RectI32};

const MONITORINFOF_PRIMARY_FLAG: u32 = 1;

#[derive(Debug, Clone)]
pub struct WindowCandidate {
    pub rect: RectI32,
    pub title: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OverlayMode {
    Region,
    Window,
    Freeform,
    ColorPicker,
}

#[derive(Debug, Clone)]
enum OverlayResult {
    Region(RectI32),
    Freeform(Vec<(i32, i32)>),
    Color(String),
}

struct MonitorOverlay {
    hwnd: HWND,
    rect: RectI32,
    is_primary: bool,
    bright_bgra: Vec<u8>,
    dim_bgra: Vec<u8>,
}

struct OverlayState {
    mode: OverlayMode,
    /// Virtual desktop bounding rect covered by `frozen_desktop`.
    bounds: RectI32,
    prompt: String,
    /// Full frozen image in top-down RGBA8 (used by magnifier loupe + hex readout).
    frozen_rgba: Vec<u8>,
    /// Full frozen image in top-down BGRA8 (used by magnifier loupe).
    frozen_bgra: Vec<u8>,
    monitors: Vec<MonitorOverlay>,
    windows: Vec<WindowCandidate>,
    hovered_window: Option<usize>,
    dragging: bool,
    /// Selection & cursor positions stored in **virtual desktop coordinates**.
    start_x: i32,
    start_y: i32,
    cur_x: i32,
    cur_y: i32,
    freeform_pts: Vec<(i32, i32)>,
    result: Option<OverlayResult>,
    closing: bool,
}

thread_local! {
    static OVERLAY_STATE: RefCell<Option<OverlayState>> = const { RefCell::new(None) };
}

/// Enumerates visible, uncloaked top-level desktop windows in front-to-back Z-order
/// using DWM extended frame bounds (excludes invisible shadow margins).
pub fn enumerate_visible_windows(exclude_hwnds: &[HWND]) -> Vec<WindowCandidate> {
    struct EnumCtx<'a> {
        exclude: &'a [HWND],
        out: Vec<WindowCandidate>,
    }

    unsafe extern "system" fn enum_win_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut EnumCtx<'_>);
        if ctx.exclude.contains(&hwnd) {
            return BOOL(1);
        }
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return BOOL(1);
        }
        let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if (ex_style & WS_EX_TOOLWINDOW.0) != 0 {
            return BOOL(1);
        }

        // Skip UWP cloaked / virtual-desktop-hidden windows
        let mut cloaked: u32 = 0;
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut _,
            size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
        {
            return BOOL(1);
        }

        let mut rc = RECT::default();
        let got_rect = DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut rc as *mut RECT as *mut _,
            size_of::<RECT>() as u32,
        )
        .is_ok()
            || GetWindowRect(hwnd, &mut rc).is_ok();
        if !got_rect {
            return BOOL(1);
        }

        let r = RectI32::new(rc.left, rc.top, rc.right, rc.bottom);
        if r.width() < 40 || r.height() < 40 {
            return BOOL(1);
        }

        let mut title_buf = [0u16; 128];
        let len = GetWindowTextW(hwnd, &mut title_buf);
        let title = if len > 0 {
            String::from_utf16_lossy(&title_buf[..len as usize])
        } else {
            String::new()
        };
        if title.is_empty() || title == "Program Manager" {
            return BOOL(1);
        }

        ctx.out.push(WindowCandidate { rect: r, title });
        BOOL(1)
    }

    let mut ctx = EnumCtx {
        exclude: exclude_hwnds,
        out: Vec::new(),
    };
    unsafe {
        let _ = EnumWindows(Some(enum_win_proc), LPARAM(&mut ctx as *mut EnumCtx<'_> as isize));
    }
    ctx.out
}

fn find_hovered_window(windows: &[WindowCandidate], x: i32, y: i32) -> Option<usize> {
    windows
        .iter()
        .position(|w| x >= w.rect.left && x < w.rect.right && y >= w.rect.top && y < w.rect.bottom)
}

fn enumerate_monitor_rects(bounds: RectI32) -> Vec<(RectI32, bool)> {
    unsafe extern "system" fn enum_proc(
        hmon: HMONITOR,
        _hdc: HDC,
        _lprc: *mut RECT,
        dwdata: LPARAM,
    ) -> BOOL {
        let list = &mut *(dwdata.0 as *mut Vec<(RectI32, bool)>);
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            let r = RectI32::new(
                mi.rcMonitor.left,
                mi.rcMonitor.top,
                mi.rcMonitor.right,
                mi.rcMonitor.bottom,
            );
            let is_primary = (mi.dwFlags & MONITORINFOF_PRIMARY_FLAG) != 0;
            if !r.is_empty() {
                list.push((r, is_primary));
            }
        }
        BOOL(1)
    }

    let mut raw: Vec<(RectI32, bool)> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(enum_proc),
            LPARAM(&mut raw as *mut Vec<(RectI32, bool)> as isize),
        );
    }

    let mut clipped: Vec<(RectI32, bool)> = raw
        .into_iter()
        .filter_map(|(r, primary)| r.intersect(bounds).map(|hit| (hit, primary)))
        .collect();

    if clipped.is_empty() {
        clipped.push((bounds, true));
    }
    clipped
}

/// Extract a top-down BGRA8 sub-rectangle from `full_bgra` (`full_w × full_h`).
fn extract_bgra_subrect(
    full_bgra: &[u8],
    full_w: usize,
    x: usize,
    y: usize,
    w: usize,
    h: usize,
) -> Vec<u8> {
    let mut out = vec![0u8; w * h * 4];
    let src_stride = full_w * 4;
    let dst_stride = w * 4;
    for row in 0..h {
        let s_off = (y + row) * src_stride + x * 4;
        let d_off = row * dst_stride;
        out[d_off..d_off + dst_stride].copy_from_slice(&full_bgra[s_off..s_off + dst_stride]);
    }
    out
}

fn make_dimmed_bgra(bright: &[u8]) -> Vec<u8> {
    let mut dim = vec![0u8; bright.len()];
    for (src, dst) in bright.chunks_exact(4).zip(dim.chunks_exact_mut(4)) {
        dst[0] = ((src[0] as u16 * 115) >> 8) as u8;
        dst[1] = ((src[1] as u16 * 115) >> 8) as u8;
        dst[2] = ((src[2] as u16 * 115) >> 8) as u8;
        dst[3] = 255;
    }
    dim
}

/// Shows a freeze-frame rectangle selection overlay across all active monitors.
pub fn select_region_overlay(
    frozen_desktop: &CapturedImage,
    prompt: &str,
) -> Result<Option<RectI32>> {
    match run_overlay(frozen_desktop, prompt, OverlayMode::Region, Vec::new())? {
        Some(OverlayResult::Region(r)) => Ok(Some(r)),
        _ => Ok(None),
    }
}

/// Shows a freeze-frame Window Capture overlay: hover over any window to highlight, click to capture.
pub fn select_window_overlay(
    frozen_desktop: &CapturedImage,
    windows: Vec<WindowCandidate>,
    prompt: &str,
) -> Result<Option<RectI32>> {
    match run_overlay(frozen_desktop, prompt, OverlayMode::Window, windows)? {
        Some(OverlayResult::Region(r)) => Ok(Some(r)),
        _ => Ok(None),
    }
}

/// Shows a freeze-frame Freeform Lasso overlay and returns a cropped RGBA image with
/// transparent alpha (`A=0`) outside the drawn polygon.
pub fn select_freeform_overlay(
    frozen_desktop: &CapturedImage,
    prompt: &str,
) -> Result<Option<CapturedImage>> {
    match run_overlay(frozen_desktop, prompt, OverlayMode::Freeform, Vec::new())? {
        Some(OverlayResult::Freeform(pts)) => Ok(crop_freeform_polygon(frozen_desktop, &pts)),
        _ => Ok(None),
    }
}

/// Shows a freeze-frame Color Picker overlay with 8x pixel loupe + HEX/RGB/HSL readout.
/// Returns the selected color string (e.g. `#38BDF8` or `rgb(56, 189, 248)`).
pub fn pick_color_overlay(frozen_desktop: &CapturedImage) -> Result<Option<String>> {
    match run_overlay(
        frozen_desktop,
        tr(
            "클릭: HEX 복사 · Shift+클릭: RGB · Esc: 취소",
            "Click: HEX · Shift+Click: RGB · Esc: Cancel",
        ),
        OverlayMode::ColorPicker,
        Vec::new(),
    )? {
        Some(OverlayResult::Color(s)) => Ok(Some(s)),
        _ => Ok(None),
    }
}

/// Scanline even-odd polygon crop: pixels inside `pts` keep their frozen color, outside become transparent.
pub fn crop_freeform_polygon(
    frozen: &CapturedImage,
    pts_world: &[(i32, i32)],
) -> Option<CapturedImage> {
    if pts_world.len() < 3 || frozen.width == 0 || frozen.height == 0 {
        return None;
    }
    let mut min_x = i32::MAX;
    let mut max_x = i32::MIN;
    let mut min_y = i32::MAX;
    let mut max_y = i32::MIN;

    let mut local_pts: Vec<(f32, f32)> = Vec::with_capacity(pts_world.len());
    for &(wx, wy) in pts_world {
        let lx = (wx - frozen.origin_x).clamp(0, frozen.width as i32 - 1);
        let ly = (wy - frozen.origin_y).clamp(0, frozen.height as i32 - 1);
        min_x = min_x.min(lx);
        max_x = max_x.max(lx);
        min_y = min_y.min(ly);
        max_y = max_y.max(ly);
        local_pts.push((lx as f32, ly as f32));
    }

    let cw = (max_x - min_x + 1) as u32;
    let ch = (max_y - min_y + 1) as u32;
    if cw < 4 || ch < 4 {
        return None;
    }

    let mut out = CapturedImage::new_blank(cw, ch, frozen.origin_x + min_x, frozen.origin_y + min_y);
    out.hdr_tonemapped = frozen.hdr_tonemapped;

    let n = local_pts.len();
    let mut xs: Vec<f32> = Vec::with_capacity(16);

    for row in 0..ch {
        let py = (min_y + row as i32) as f32 + 0.5;
        xs.clear();
        for i in 0..n {
            let (x0, y0) = local_pts[i];
            let (x1, y1) = local_pts[(i + 1) % n];
            if (y0 <= py && y1 > py) || (y1 <= py && y0 > py) {
                let t = (py - y0) / (y1 - y0);
                xs.push(x0 + t * (x1 - x0));
            }
        }
        xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));

        let mut k = 0;
        while k + 1 < xs.len() {
            let x_start = (xs[k].ceil() as i32).clamp(min_x, max_x);
            let x_end = (xs[k + 1].floor() as i32).clamp(min_x, max_x);
            for lx in x_start..=x_end {
                let mut px = frozen.pixel(lx as u32, (min_y + row as i32) as u32);
                px[3] = 255;
                out.set_pixel((lx - min_x) as u32, row, px);
            }
            k += 2;
        }
    }

    Some(out)
}

/// Convert RGB8 to HSL `(hue_deg 0..360, sat_pct 0..100, light_pct 0..100)`.
pub fn rgb_to_hsl(r: u8, g: u8, b: u8) -> (u16, u8, u8) {
    let rf = r as f32 / 255.0;
    let gf = g as f32 / 255.0;
    let bf = b as f32 / 255.0;
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let l = (max + min) * 0.5;
    let d = max - min;
    if d <= 1e-5 {
        return (0, 0, (l * 100.0).round() as u8);
    }
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let mut h = if (max - rf).abs() < 1e-5 {
        (gf - bf) / d + if gf < bf { 6.0 } else { 0.0 }
    } else if (max - gf).abs() < 1e-5 {
        (bf - rf) / d + 2.0
    } else {
        (rf - gf) / d + 4.0
    };
    h *= 60.0;
    (
        (h.round() as u16) % 360,
        (s * 100.0).round().clamp(0.0, 100.0) as u8,
        (l * 100.0).round().clamp(0.0, 100.0) as u8,
    )
}

fn run_overlay(
    frozen_desktop: &CapturedImage,
    prompt: &str,
    mode: OverlayMode,
    windows: Vec<WindowCandidate>,
) -> Result<Option<OverlayResult>> {
    let w = frozen_desktop.width as i32;
    let h = frozen_desktop.height as i32;
    if w <= 0 || h <= 0 {
        return Err(anyhow!("Frozen desktop image is empty"));
    }

    let bounds = RectI32::from_xywh(frozen_desktop.origin_x, frozen_desktop.origin_y, w, h);
    let frozen_bgra = frozen_desktop.to_bgra_top_down();
    let monitor_rects = enumerate_monitor_rects(bounds);
    diag_log(&format!(
        "[overlay] open mode={:?} bounds=({},{}) {}x{}, per_monitor_windows={}",
        mode,
        bounds.left,
        bounds.top,
        bounds.width(),
        bounds.height(),
        monitor_rects.len()
    ));

    let mut monitors = Vec::with_capacity(monitor_rects.len());
    for (mrect, is_primary) in &monitor_rects {
        let lx = (mrect.left - bounds.left) as usize;
        let ly = (mrect.top - bounds.top) as usize;
        let mw = mrect.width() as usize;
        let mh = mrect.height() as usize;
        let bright = extract_bgra_subrect(&frozen_bgra, w as usize, lx, ly, mw, mh);
        let dim = if mode == OverlayMode::ColorPicker {
            bright.clone() // Color picker shows true full-brightness colors!
        } else {
            make_dimmed_bgra(&bright)
        };
        monitors.push(MonitorOverlay {
            hwnd: HWND::default(),
            rect: *mrect,
            is_primary: *is_primary,
            bright_bgra: bright,
            dim_bgra: dim,
        });
    }

    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    let init_x = pt.x.clamp(bounds.left, bounds.right - 1);
    let init_y = pt.y.clamp(bounds.top, bounds.bottom - 1);
    let hovered_window = if mode == OverlayMode::Window {
        find_hovered_window(&windows, init_x, init_y)
    } else {
        None
    };

    OVERLAY_STATE.with(|cell| {
        *cell.borrow_mut() = Some(OverlayState {
            mode,
            bounds,
            prompt: prompt.to_string(),
            frozen_rgba: frozen_desktop.rgba.clone(),
            frozen_bgra,
            monitors,
            windows,
            hovered_window,
            dragging: false,
            start_x: init_x,
            start_y: init_y,
            cur_x: init_x,
            cur_y: init_y,
            freeform_pts: Vec::new(),
            result: None,
            closing: false,
        });
    });

    unsafe {
        let hinstance = GetModuleHandleW(None)?;
        let class_name = w!("ScanoutCaptureFreezeOverlayMon");

        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(overlay_wnd_proc),
            hInstance: hinstance.into(),
            hCursor: LoadCursorW(None, IDC_CROSS)?,
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let mut created_hwnds: Vec<HWND> = Vec::with_capacity(monitor_rects.len());
        let mut focus_hwnd: Option<HWND> = None;

        for (idx, (mrect, is_primary)) in monitor_rects.iter().enumerate() {
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                class_name,
                w!("Select Region"),
                WS_POPUP,
                mrect.left,
                mrect.top,
                mrect.width(),
                mrect.height(),
                None,
                None,
                hinstance,
                None,
            )?;

            created_hwnds.push(hwnd);
            OVERLAY_STATE.with(|cell| {
                if let Some(s) = cell.borrow_mut().as_mut() {
                    if let Some(m) = s.monitors.get_mut(idx) {
                        m.hwnd = hwnd;
                    }
                }
            });

            let contains_cursor = init_x >= mrect.left
                && init_x < mrect.right
                && init_y >= mrect.top
                && init_y < mrect.bottom;
            if contains_cursor || (*is_primary && focus_hwnd.is_none()) {
                focus_hwnd = Some(hwnd);
            }
        }

        for (idx, &hwnd) in created_hwnds.iter().enumerate() {
            let mrect = monitor_rects[idx].0;
            let flags = if Some(hwnd) == focus_hwnd {
                SWP_SHOWWINDOW
            } else {
                SWP_SHOWWINDOW | SWP_NOACTIVATE
            };
            let _ = SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                mrect.left,
                mrect.top,
                mrect.width(),
                mrect.height(),
                flags,
            );
            let _ = InvalidateRect(hwnd, None, false);
            let _ = UpdateWindow(hwnd);
        }

        if let Some(fh) = focus_hwnd.or_else(|| created_hwnds.first().copied()) {
            let _ = ShowWindow(fh, SW_SHOW);
            let _ = SetForegroundWindow(fh);
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    let selected = OVERLAY_STATE.with(|cell| cell.borrow_mut().take().and_then(|s| s.result));
    diag_log(&format!("[overlay] closed mode={:?} has_result={}", mode, selected.is_some()));
    Ok(selected)
}

#[inline]
fn lparam_xy(lparam: LPARAM) -> (i32, i32) {
    let x = (lparam.0 & 0xFFFF) as i16 as i32;
    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
    (x, y)
}

fn event_virtual_pos(s: &OverlayState, hwnd: HWND, lparam: LPARAM) -> (i32, i32) {
    let (lx, ly) = lparam_xy(lparam);
    if let Some(m) = s.monitors.iter().find(|m| m.hwnd == hwnd) {
        let vx = (m.rect.left + lx).clamp(s.bounds.left, s.bounds.right - 1);
        let vy = (m.rect.top + ly).clamp(s.bounds.top, s.bounds.bottom - 1);
        return (vx, vy);
    }
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    (
        pt.x.clamp(s.bounds.left, s.bounds.right - 1),
        pt.y.clamp(s.bounds.top, s.bounds.bottom - 1),
    )
}

unsafe fn close_all_overlays() {
    let hwnds: Vec<HWND> = OVERLAY_STATE.with(|cell| {
        let mut borrow = cell.borrow_mut();
        if let Some(s) = borrow.as_mut() {
            if s.closing {
                return Vec::new();
            }
            s.closing = true;
            s.monitors.iter().map(|m| m.hwnd).collect()
        } else {
            Vec::new()
        }
    });

    if !hwnds.is_empty() {
        for h in hwnds {
            if !h.is_invalid() {
                let _ = DestroyWindow(h);
            }
        }
        PostQuitMessage(0);
    }
}

unsafe fn invalidate_all_overlays() {
    OVERLAY_STATE.with(|cell| {
        if let Some(s) = cell.borrow().as_ref() {
            for m in &s.monitors {
                if !m.hwnd.is_invalid() {
                    let _ = InvalidateRect(m.hwnd, None, false);
                }
            }
        }
    });
}

fn sample_color_at(s: &OverlayState, vx: i32, vy: i32) -> (u8, u8, u8) {
    let fw = s.bounds.width();
    let fh = s.bounds.height();
    let gx = (vx - s.bounds.left).clamp(0, fw - 1) as usize;
    let gy = (vy - s.bounds.top).clamp(0, fh - 1) as usize;
    let pi = (gy * (fw as usize) + gx) * 4;
    (s.frozen_rgba[pi], s.frozen_rgba[pi + 1], s.frozen_rgba[pi + 2])
}

unsafe extern "system" fn overlay_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_CAPTURECHANGED => {
            OVERLAY_STATE.with(|cell| {
                if let Some(s) = cell.borrow_mut().as_mut() {
                    s.dragging = false;
                }
            });
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            if vk == VK_ESCAPE.0 {
                OVERLAY_STATE.with(|cell| {
                    if let Some(s) = cell.borrow_mut().as_mut() {
                        s.result = None;
                    }
                });
                close_all_overlays();
                return LRESULT(0);
            } else if vk == VK_RETURN.0 {
                OVERLAY_STATE.with(|cell| {
                    if let Some(s) = cell.borrow_mut().as_mut() {
                        match s.mode {
                            OverlayMode::Region => {
                                let r =
                                    RectI32::new(s.start_x, s.start_y, s.cur_x, s.cur_y).normalized();
                                if s.dragging && r.width() >= 8 && r.height() >= 8 {
                                    s.result = Some(OverlayResult::Region(r));
                                } else {
                                    let mon = s.monitors.iter().find(|m| {
                                        s.cur_x >= m.rect.left
                                            && s.cur_x < m.rect.right
                                            && s.cur_y >= m.rect.top
                                            && s.cur_y < m.rect.bottom
                                    });
                                    s.result = Some(OverlayResult::Region(
                                        mon.map(|m| m.rect).unwrap_or(s.bounds),
                                    ));
                                }
                            }
                            OverlayMode::Window => {
                                if let Some(idx) = s.hovered_window {
                                    if let Some(r) = s.windows[idx].rect.intersect(s.bounds) {
                                        s.result = Some(OverlayResult::Region(r));
                                    }
                                }
                            }
                            OverlayMode::ColorPicker => {
                                let (r, g, b) = sample_color_at(s, s.cur_x, s.cur_y);
                                s.result = Some(OverlayResult::Color(format!(
                                    "#{:02X}{:02X}{:02X}",
                                    r, g, b
                                )));
                            }
                            OverlayMode::Freeform => {}
                        }
                    }
                });
                close_all_overlays();
                return LRESULT(0);
            }
            LRESULT(0)
        }
        WM_RBUTTONDOWN => {
            OVERLAY_STATE.with(|cell| {
                if let Some(s) = cell.borrow_mut().as_mut() {
                    s.result = None;
                }
            });
            close_all_overlays();
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let mut immediate_close = false;
            let mut want_capture = false;
            OVERLAY_STATE.with(|cell| {
                if let Some(s) = cell.borrow_mut().as_mut() {
                    let (vx, vy) = event_virtual_pos(s, hwnd, lparam);
                    s.cur_x = vx;
                    s.cur_y = vy;
                    match s.mode {
                        OverlayMode::Region => {
                            s.dragging = true;
                            s.start_x = vx;
                            s.start_y = vy;
                            want_capture = true;
                        }
                        OverlayMode::Window => {
                            s.hovered_window = find_hovered_window(&s.windows, vx, vy);
                            if let Some(idx) = s.hovered_window {
                                if let Some(r) = s.windows[idx].rect.intersect(s.bounds) {
                                    s.result = Some(OverlayResult::Region(r));
                                    immediate_close = true;
                                }
                            }
                        }
                        OverlayMode::Freeform => {
                            s.dragging = true;
                            s.start_x = vx;
                            s.start_y = vy;
                            s.freeform_pts.clear();
                            s.freeform_pts.push((vx, vy));
                            want_capture = true;
                        }
                        OverlayMode::ColorPicker => {
                            let (r, g, b) = sample_color_at(s, vx, vy);
                            let shift = (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
                            let txt = if shift {
                                format!("rgb({}, {}, {})", r, g, b)
                            } else {
                                format!("#{:02X}{:02X}{:02X}", r, g, b)
                            };
                            s.result = Some(OverlayResult::Color(txt));
                            immediate_close = true;
                        }
                    }
                }
            });
            if immediate_close {
                close_all_overlays();
            } else {
                if want_capture {
                    let _ = SetCapture(hwnd);
                }
                invalidate_all_overlays();
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            OVERLAY_STATE.with(|cell| {
                if let Some(s) = cell.borrow_mut().as_mut() {
                    let (vx, vy) = event_virtual_pos(s, hwnd, lparam);
                    s.cur_x = vx;
                    s.cur_y = vy;
                    match s.mode {
                        OverlayMode::Window => {
                            s.hovered_window = find_hovered_window(&s.windows, vx, vy);
                        }
                        OverlayMode::Freeform if s.dragging => {
                            let push = s
                                .freeform_pts
                                .last()
                                .map(|&(px, py)| (vx - px).abs() + (vy - py).abs() >= 3)
                                .unwrap_or(true);
                            if push {
                                s.freeform_pts.push((vx, vy));
                            }
                        }
                        _ => {}
                    }
                }
            });
            invalidate_all_overlays();
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            // IMPORTANT: Commit selection BEFORE calling ReleaseCapture(), because ReleaseCapture()
            // synchronously dispatches WM_CAPTURECHANGED which clears `s.dragging`!
            let mut should_close = false;
            let mut was_dragging = false;
            OVERLAY_STATE.with(|cell| {
                if let Some(s) = cell.borrow_mut().as_mut() {
                    if s.dragging {
                        was_dragging = true;
                        s.dragging = false;
                        let (vx, vy) = event_virtual_pos(s, hwnd, lparam);
                        s.cur_x = vx;
                        s.cur_y = vy;
                        match s.mode {
                            OverlayMode::Region => {
                                let r = RectI32::new(s.start_x, s.start_y, s.cur_x, s.cur_y)
                                    .normalized();
                                if r.width() >= 8 && r.height() >= 8 {
                                    s.result = Some(OverlayResult::Region(r));
                                    should_close = true;
                                }
                            }
                            OverlayMode::Freeform => {
                                s.freeform_pts.push((vx, vy));
                                if s.freeform_pts.len() >= 3 {
                                    s.result = Some(OverlayResult::Freeform(s.freeform_pts.clone()));
                                    should_close = true;
                                }
                            }
                            _ => {}
                        }
                    }
                }
            });
            if was_dragging {
                let _ = ReleaseCapture();
            }
            if should_close {
                close_all_overlays();
            } else {
                invalidate_all_overlays();
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            OVERLAY_STATE.with(|cell| {
                if let Some(s) = cell.borrow().as_ref() {
                    if let Some(mon_idx) = s.monitors.iter().position(|m| m.hwnd == hwnd) {
                        paint_monitor_overlay(hdc, s, mon_idx);
                    }
                }
            });
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        0x0318 /* WM_PRINTCLIENT */ => {
            let hdc = HDC(wparam.0 as *mut _);
            OVERLAY_STATE.with(|cell| {
                if let Some(s) = cell.borrow().as_ref() {
                    if let Some(mon_idx) = s.monitors.iter().position(|m| m.hwnd == hwnd) {
                        paint_monitor_overlay(hdc, s, mon_idx);
                    }
                }
            });
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Renders one monitor's overlay window using the proven `CreateCompatibleBitmap` + `StretchDIBits`
/// + `BitBlt` double-buffered GDI pipeline.
unsafe fn paint_monitor_overlay(hdc: HDC, s: &OverlayState, mon_idx: usize) {
    let mon = &s.monitors[mon_idx];
    let mw = mon.rect.width().max(1);
    let mh = mon.rect.height().max(1);

    let mem_dc = CreateCompatibleDC(hdc);
    let bmp = CreateCompatibleBitmap(hdc, mw, mh);
    let old_bmp = SelectObject(mem_dc, bmp);

    // 1. Paint dimmed (or bright for ColorPicker) frozen monitor backdrop
    let full_bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: mw,
            biHeight: -mh,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    StretchDIBits(
        mem_dc,
        0,
        0,
        mw,
        mh,
        0,
        0,
        mw,
        mh,
        Some(mon.dim_bgra.as_ptr() as *const _),
        &full_bmi,
        DIB_RGB_COLORS,
        SRCCOPY,
    );

    // 2. Highlight rectangle (Region drag OR Window hover)
    let highlight_rect: Option<(RectI32, Option<&str>)> = match s.mode {
        OverlayMode::Region if s.dragging => {
            Some((RectI32::new(s.start_x, s.start_y, s.cur_x, s.cur_y).normalized(), None))
        }
        OverlayMode::Window => s
            .hovered_window
            .and_then(|idx| s.windows.get(idx))
            .and_then(|w| w.rect.intersect(s.bounds).map(|r| (r, Some(w.title.as_str())))),
        _ => None,
    };

    if let Some((sel, _)) = highlight_rect {
        if let Some(hit) = sel.intersect(mon.rect) {
            let lx = (hit.left - mon.rect.left) as usize;
            let ly = (hit.top - mon.rect.top) as usize;
            let lw = hit.width() as usize;
            let lh = hit.height() as usize;
            if lw > 0 && lh > 0 {
                let patch = extract_bgra_subrect(&mon.bright_bgra, mw as usize, lx, ly, lw, lh);
                let patch_bmi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: lw as i32,
                        biHeight: -(lh as i32),
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB.0,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                StretchDIBits(
                    mem_dc,
                    lx as i32,
                    ly as i32,
                    lw as i32,
                    lh as i32,
                    0,
                    0,
                    lw as i32,
                    lh as i32,
                    Some(patch.as_ptr() as *const _),
                    &patch_bmi,
                    DIB_RGB_COLORS,
                    SRCCOPY,
                );
            }
        }
    }

    // 3. Draw mode-specific overlays (selection border, window title badge, freeform lasso, or crosshairs)
    let font = CreateFontW(
        -15,
        0,
        0,
        0,
        600,
        0,
        0,
        0,
        1,
        0,
        0,
        5,
        0,
        PCWSTR(w!("Segoe UI").as_ptr()),
    );
    let old_font = SelectObject(mem_dc, font);
    SetBkMode(mem_dc, TRANSPARENT);

    if let Some((sel, title_opt)) = highlight_rect {
        if sel.width() >= 2 && sel.height() >= 2 && sel.intersect(mon.rect).is_some() {
            let l_left = sel.left - mon.rect.left;
            let l_top = sel.top - mon.rect.top;
            let l_right = sel.right - mon.rect.left;
            let l_bottom = sel.bottom - mon.rect.top;

            let border_w = 2;
            let pen = CreatePen(PS_SOLID, border_w, COLORREF(0x00D47800)); // Windows 11 accent #0078D4
            let old_pen = SelectObject(mem_dc, pen);
            let old_brush = SelectObject(mem_dc, GetStockObject(NULL_BRUSH));
            let _ = Rectangle(mem_dc, l_left, l_top, l_right, l_bottom);
            SelectObject(mem_dc, old_brush);
            SelectObject(mem_dc, old_pen);
            let _ = DeleteObject(pen);

            if sel.left >= mon.rect.left
                && sel.left < mon.rect.right
                && sel.top >= mon.rect.top
                && sel.top < mon.rect.bottom
            {
                let badge = if let Some(title) = title_opt {
                    let short: String = title.chars().take(28).collect();
                    format!("{}  ({} × {})", short, sel.width(), sel.height())
                } else {
                    format!("{} × {}", sel.width(), sel.height())
                };
                let bw = if title_opt.is_some() {
                    ((badge.chars().count() as i32) * 9 + 24).clamp(150, (mw - 16).min(420))
                } else {
                    114
                };
                let bh = 26;
                let bx = l_left.clamp(8, (mw - bw - 8).max(8));
                let by = if l_top >= bh + 8 {
                    l_top - bh - 6
                } else {
                    l_top + 6
                };
                draw_pill(mem_dc, bx, by, bw, bh, &badge);
            }
        }
    } else if s.mode == OverlayMode::Freeform && s.dragging && s.freeform_pts.len() >= 2 {
        // Draw crisp freeform lasso path in restrained Windows 11 accent blue
        let pen = CreatePen(PS_SOLID, 2, COLORREF(0x00D47800));
        let old_pen = SelectObject(mem_dc, pen);
        let (x0, y0) = s.freeform_pts[0];
        let _ = MoveToEx(mem_dc, x0 - mon.rect.left, y0 - mon.rect.top, None);
        for &(px, py) in &s.freeform_pts[1..] {
            let _ = LineTo(mem_dc, px - mon.rect.left, py - mon.rect.top);
        }
        // Subtle closing line preview back to start
        let close_pen = CreatePen(PS_SOLID, 1, COLORREF(0x00E6E6E6));
        SelectObject(mem_dc, close_pen);
        let _ = LineTo(mem_dc, x0 - mon.rect.left, y0 - mon.rect.top);
        SelectObject(mem_dc, old_pen);
        let _ = DeleteObject(pen);
        let _ = DeleteObject(close_pen);
    } else if s.mode == OverlayMode::Region || s.mode == OverlayMode::Freeform {
        let guide_pen = CreatePen(PS_SOLID, 1, COLORREF(0x008A8A8A));
        let old_pen = SelectObject(mem_dc, guide_pen);
        if s.cur_x >= mon.rect.left && s.cur_x < mon.rect.right {
            let lx = s.cur_x - mon.rect.left;
            let _ = MoveToEx(mem_dc, lx, 0, None);
            let _ = LineTo(mem_dc, lx, mh);
        }
        if s.cur_y >= mon.rect.top && s.cur_y < mon.rect.bottom {
            let ly = s.cur_y - mon.rect.top;
            let _ = MoveToEx(mem_dc, 0, ly, None);
            let _ = LineTo(mem_dc, mw, ly);
        }
        SelectObject(mem_dc, old_pen);
        let _ = DeleteObject(guide_pen);
    }

    // 4. Top instruction banner
    let cursor_on_this = s.cur_x >= mon.rect.left
        && s.cur_x < mon.rect.right
        && s.cur_y >= mon.rect.top
        && s.cur_y < mon.rect.bottom;
    if mon.is_primary || cursor_on_this {
        let banner_w = 580.min((mw - 20).max(120));
        let banner_x = ((mw - banner_w) / 2).max(10);
        draw_pill(mem_dc, banner_x, 18, banner_w, 34, &s.prompt);
    }

    // 5. 8x pixel magnifier loupe (expanded with RGB/HSL swatch in ColorPicker mode!)
    if cursor_on_this && s.mode != OverlayMode::Window {
        draw_magnifier(mem_dc, s, mon, s.mode == OverlayMode::ColorPicker);
    }

    SelectObject(mem_dc, old_font);
    let _ = DeleteObject(font);

    let _ = BitBlt(hdc, 0, 0, mw, mh, mem_dc, 0, 0, SRCCOPY);
    SelectObject(mem_dc, old_bmp);
    let _ = DeleteObject(bmp);
    let _ = DeleteDC(mem_dc);
}

unsafe fn draw_pill(hdc: HDC, x: i32, y: i32, w: i32, h: i32, text: &str) {
    let mut rc = RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    };
    let bg = CreateSolidBrush(COLORREF(0x002B2B2B));
    let border_pen = CreatePen(PS_SOLID, 1, COLORREF(0x003E3E3E));
    let old_pen = SelectObject(hdc, border_pen);
    let old_brush = SelectObject(hdc, bg);
    let _ = windows::Win32::Graphics::Gdi::RoundRect(hdc, rc.left, rc.top, rc.right, rc.bottom, 8, 8);
    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    let _ = DeleteObject(border_pen);
    let _ = DeleteObject(bg);

    SetTextColor(hdc, COLORREF(0x00F3F3F3));
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    DrawTextW(
        hdc,
        &mut wide,
        &mut rc,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
    );
}

unsafe fn draw_magnifier(hdc: HDC, s: &OverlayState, mon: &MonitorOverlay, rich_color_card: bool) {
    const SAMPLE_RAD: i32 = 7; // 15x15 pixels
    const SAMPLE_DIM: i32 = SAMPLE_RAD * 2 + 1;
    const ZOOM: i32 = 8;
    const LOUPE_SIZE: i32 = SAMPLE_DIM * ZOOM; // 120px
    let info_h = if rich_color_card { 68 } else { 28 };
    let card_w = if rich_color_card { 172 } else { LOUPE_SIZE };

    let mw = mon.rect.width();
    let mh = mon.rect.height();
    let local_cx = s.cur_x - mon.rect.left;
    let local_cy = s.cur_y - mon.rect.top;

    let mut lx = local_cx + 24;
    let mut ly = local_cy + 24;
    if lx + card_w + 8 > mw {
        lx = local_cx - card_w - 24;
    }
    if ly + LOUPE_SIZE + info_h + 8 > mh {
        ly = local_cy - LOUPE_SIZE - info_h - 24;
    }
    lx = lx.clamp(8, (mw - card_w - 8).max(8));
    ly = ly.clamp(8, (mh - LOUPE_SIZE - info_h - 8).max(8));

    let fw = s.bounds.width();
    let fh = s.bounds.height();
    let global_x = s.cur_x - s.bounds.left;
    let global_y = s.cur_y - s.bounds.top;

    let mut patch = vec![0u8; (SAMPLE_DIM * SAMPLE_DIM * 4) as usize];
    for dy in 0..SAMPLE_DIM {
        let sy = (global_y - SAMPLE_RAD + dy).clamp(0, fh - 1);
        for dx in 0..SAMPLE_DIM {
            let sx = (global_x - SAMPLE_RAD + dx).clamp(0, fw - 1);
            let si = ((sy as usize) * (fw as usize) + (sx as usize)) * 4;
            let di = ((dy as usize) * (SAMPLE_DIM as usize) + (dx as usize)) * 4;
            patch[di..di + 4].copy_from_slice(&s.frozen_bgra[si..si + 4]);
        }
    }

    let patch_bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: SAMPLE_DIM,
            biHeight: -SAMPLE_DIM,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    StretchDIBits(
        hdc,
        lx,
        ly,
        LOUPE_SIZE,
        LOUPE_SIZE,
        0,
        0,
        SAMPLE_DIM,
        SAMPLE_DIM,
        Some(patch.as_ptr() as *const _),
        &patch_bmi,
        DIB_RGB_COLORS,
        SRCCOPY,
    );

    let cx = lx + SAMPLE_RAD * ZOOM;
    let cy = ly + SAMPLE_RAD * ZOOM;
    let outer_pen = CreatePen(PS_SOLID, 1, COLORREF(0x003E3E3E));
    let old_pen = SelectObject(hdc, outer_pen);
    let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH));
    let _ = Rectangle(hdc, lx, ly, lx + LOUPE_SIZE, ly + LOUPE_SIZE);
    let cross_pen = CreatePen(PS_SOLID, 1, COLORREF(0x00D47800));
    SelectObject(hdc, cross_pen);
    let _ = Rectangle(hdc, cx, cy, cx + ZOOM + 1, cy + ZOOM + 1);
    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    let _ = DeleteObject(cross_pen);
    let _ = DeleteObject(outer_pen);

    let (r, g, b) = sample_color_at(s, s.cur_x, s.cur_y);
    if rich_color_card {
        // Live color swatch right beside the loupe
        let sw_rc = RECT {
            left: lx + LOUPE_SIZE,
            top: ly,
            right: lx + card_w,
            bottom: ly + LOUPE_SIZE,
        };
        let cref = COLORREF((r as u32) | ((g as u32) << 8) | ((b as u32) << 16));
        let sw_br = CreateSolidBrush(cref);
        FillRect(hdc, &sw_rc, sw_br);
        let _ = DeleteObject(sw_br);

        let b_pen = CreatePen(PS_SOLID, 1, COLORREF(0x003E3E3E));
        let op = SelectObject(hdc, b_pen);
        let ob = SelectObject(hdc, GetStockObject(NULL_BRUSH));
        let _ = Rectangle(hdc, sw_rc.left, sw_rc.top, sw_rc.right, sw_rc.bottom);
        SelectObject(hdc, ob);
        SelectObject(hdc, op);
        let _ = DeleteObject(b_pen);

        let (h, sat, lit) = rgb_to_hsl(r, g, b);
        let info_rc = RECT {
            left: lx,
            top: ly + LOUPE_SIZE,
            right: lx + card_w,
            bottom: ly + LOUPE_SIZE + info_h,
        };
        let bg = CreateSolidBrush(COLORREF(0x002B2B2B));
        FillRect(hdc, &info_rc, bg);
        let _ = DeleteObject(bg);

        let b_pen2 = CreatePen(PS_SOLID, 1, COLORREF(0x003E3E3E));
        let op2 = SelectObject(hdc, b_pen2);
        let ob2 = SelectObject(hdc, GetStockObject(NULL_BRUSH));
        let _ = Rectangle(hdc, info_rc.left, info_rc.top, info_rc.right, info_rc.bottom);
        SelectObject(hdc, ob2);
        SelectObject(hdc, op2);
        let _ = DeleteObject(b_pen2);

        let small_font = CreateFontW(
            -13,
            0,
            0,
            0,
            600,
            0,
            0,
            0,
            1,
            0,
            0,
            5,
            0,
            PCWSTR(w!("Segoe UI").as_ptr()),
        );
        let of = SelectObject(hdc, small_font);
        SetTextColor(hdc, COLORREF(0x00F3F3F3));

        let lines = [
            format!("HEX  #{:02X}{:02X}{:02X}", r, g, b),
            format!("RGB  {}, {}, {}", r, g, b),
            format!("HSL  {}°, {}%, {}%", h, sat, lit),
        ];
        for (i, line) in lines.iter().enumerate() {
            let mut lrc = RECT {
                left: lx + 8,
                top: ly + LOUPE_SIZE + 4 + (i as i32) * 20,
                right: lx + card_w - 6,
                bottom: ly + LOUPE_SIZE + 24 + (i as i32) * 20,
            };
            let mut wide: Vec<u16> = line.encode_utf16().collect();
            DrawTextW(hdc, &mut wide, &mut lrc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        }
        SelectObject(hdc, of);
        let _ = DeleteObject(small_font);
    } else {
        let info = format!("#{:02X}{:02X}{:02X}", r, g, b);
        draw_pill(hdc, lx, ly + LOUPE_SIZE, LOUPE_SIZE, info_h, &info);
    }
    let _ = HGDIOBJ::default();
}

// ---------------------------------------------------------------------------
// Delay Countdown HUD (WDA_EXCLUDEFROMCAPTURE — for capturing menus/tooltips)
// ---------------------------------------------------------------------------

thread_local! {
    static COUNTDOWN_STATE: RefCell<(String, f32)> = const { RefCell::new((String::new(), 1.0)) };
}

/// Formats the localized countdown HUD label for capture or screen recording.
pub fn format_countdown_text(rem_secs: u32, is_recording: bool, en: bool) -> String {
    match (is_recording, en) {
        (true, true) => format!("Recording in {}s · Esc Cancel", rem_secs),
        (true, false) => format!("{}초 후 녹화 시작 · Esc 취소", rem_secs),
        (false, true) => format!("Capture in {}s · Esc Cancel", rem_secs),
        (false, false) => format!("{}초 후 캡쳐 · Esc 취소", rem_secs),
    }
}

unsafe extern "system" fn countdown_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_PAINT {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        let mut rc = RECT::default();
        let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut rc);

        let bg = CreateSolidBrush(COLORREF(0x002B2B2B));
        FillRect(hdc, &rc, bg);
        let _ = DeleteObject(bg);

        let (text, progress) = COUNTDOWN_STATE.with(|c| c.borrow().clone());

        // Restrained 2px Windows 11 progress bar along bottom edge
        let track_rc = RECT {
            left: rc.left,
            top: rc.bottom - 2,
            right: rc.right,
            bottom: rc.bottom,
        };
        let track = CreateSolidBrush(COLORREF(0x003E3E3E));
        FillRect(hdc, &track_rc, track);
        let _ = DeleteObject(track);

        let pw = ((rc.right - rc.left) as f32 * progress.clamp(0.0, 1.0)).round() as i32;
        if pw > 0 {
            let accent = CreateSolidBrush(COLORREF(0x00D47800));
            let prog_rc = RECT {
                left: rc.left,
                top: rc.bottom - 2,
                right: rc.left + pw,
                bottom: rc.bottom,
            };
            FillRect(hdc, &prog_rc, accent);
            let _ = DeleteObject(accent);
        }

        let font = CreateFontW(
            -16,
            0,
            0,
            0,
            600,
            0,
            0,
            0,
            1,
            0,
            0,
            5,
            0,
            PCWSTR(w!("Segoe UI").as_ptr()),
        );
        let old_f = SelectObject(hdc, font);
        SetBkMode(hdc, TRANSPARENT);
        SetTextColor(hdc, COLORREF(0x00F3F3F3));

        let mut wide: Vec<u16> = text.encode_utf16().collect();
        let mut trc = rc;
        trc.bottom -= 2;
        DrawTextW(hdc, &mut wide, &mut trc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);

        SelectObject(hdc, old_f);
        let _ = DeleteObject(font);
        let _ = EndPaint(hwnd, &ps);
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// Runs a non-intrusive on-screen countdown (`WDA_EXCLUDEFROMCAPTURE`) for `seconds` seconds.
/// Returns `true` when the countdown completes, or `false` if the user pressed `Esc` to cancel.
pub fn run_delay_countdown(seconds: u32) -> bool {
    run_countdown_hud(seconds, false, None)
}

/// Runs the post-selection countdown HUD right before MP4 or GIF recording starts.
/// Positioned above `region` when available (clamped to the virtual desktop).
pub fn run_recording_countdown(seconds: u32, region: Option<RectI32>) -> bool {
    run_countdown_hud(seconds, true, region)
}

fn run_countdown_hud(seconds: u32, is_recording: bool, region: Option<RectI32>) -> bool {
    if seconds == 0 {
        return true;
    }

    // Clear stale Escape key state
    unsafe {
        let _ = GetAsyncKeyState(VK_ESCAPE.0 as i32);
    }

    let hwnd = unsafe {
        let hinstance = match GetModuleHandleW(None) {
            Ok(h) => h,
            Err(_) => return true,
        };
        let class_name = w!("ScanoutCaptureDelayHud");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(countdown_wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let w = 290;
        let h = 48;
        let (x, y) = if let Some(r) = region {
            let r = r.normalized();
            let vx = GetSystemMetrics(windows::Win32::UI::WindowsAndMessaging::SM_XVIRTUALSCREEN);
            let vy = GetSystemMetrics(windows::Win32::UI::WindowsAndMessaging::SM_YVIRTUALSCREEN);
            let vw = GetSystemMetrics(windows::Win32::UI::WindowsAndMessaging::SM_CXVIRTUALSCREEN).max(800);
            let px = ((r.left + r.right) / 2 - w / 2)
                .clamp(vx + 16, (vx + vw - w - 16).max(vx + 16));
            let py = if r.top >= vy + h + 18 {
                r.top - h - 10
            } else {
                vy + 16
            };
            (px, py)
        } else {
            let screen_w = GetSystemMetrics(SM_CXSCREEN).max(800);
            ((screen_w - w) / 2, 76)
        };

        let hwnd = match CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class_name,
            w!("Countdown"),
            WS_POPUP | WS_VISIBLE,
            x,
            y,
            w,
            h,
            None,
            None,
            hinstance,
            None,
        ) {
            Ok(h) => h,
            Err(_) => return true,
        };

        let round_pref = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &round_pref as *const _ as *const _,
            size_of::<u32>() as u32,
        );
        let border_col: u32 = 0x003E3E3E;
        let _ = DwmSetWindowAttribute(
            hwnd,
            windows::Win32::Graphics::Dwm::DWMWA_BORDER_COLOR,
            &border_col as *const _ as *const _,
            size_of::<u32>() as u32,
        );
        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        hwnd
    };

    let total = Duration::from_secs(seconds as u64);
    let total_f = total.as_secs_f32().max(0.001);
    let start = Instant::now();
    let mut cancelled = false;
    let mut last_paint = Instant::now() - Duration::from_secs(1);

    while start.elapsed() < total {
        unsafe {
            if (GetAsyncKeyState(VK_ESCAPE.0 as i32) as u16 & 0x8001) != 0 {
                cancelled = true;
                break;
            }
        }
        let elapsed = start.elapsed();
        let rem = (total - elapsed).as_secs() as u32 + 1;
        let progress = (1.0 - elapsed.as_secs_f32() / total_f).clamp(0.0, 1.0);
        COUNTDOWN_STATE.with(|c| {
            *c.borrow_mut() = (format_countdown_text(rem, is_recording, is_en()), progress);
        });
        if last_paint.elapsed() >= Duration::from_millis(50) {
            unsafe {
                let _ = InvalidateRect(hwnd, None, false);
                let _ = UpdateWindow(hwnd);
            }
            last_paint = Instant::now();
        }
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, hwnd, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        thread::sleep(Duration::from_millis(25));
    }

    unsafe {
        let _ = DestroyWindow(hwnd);
    }
    if !cancelled {
        thread::sleep(Duration::from_millis(50));
    }
    !cancelled
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Gdi::{GetDC, GetDIBits, ReleaseDC};
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowExW, GetWindowRect, IsWindowVisible, PostMessageW, SendMessageW, WM_KEYDOWN,
    };

    fn make_lparam(x: i32, y: i32) -> LPARAM {
        let lx = (x as i16 as u16) as usize;
        let ly = (y as i16 as u16) as usize;
        LPARAM(((ly << 16) | lx) as isize)
    }

    #[test]
    fn freeform_polygon_crop_preserves_inside_and_masks_outside_transparent() {
        let mut frozen = CapturedImage::new_blank(100, 100, 0, 0);
        for y in 0..100 {
            for x in 0..100 {
                frozen.set_pixel(x, y, [120, 200, 60, 255]);
            }
        }
        // Triangle covering (20,20) -> (80,20) -> (50,80)
        let pts = vec![(20, 20), (80, 20), (50, 80)];
        let cropped = crop_freeform_polygon(&frozen, &pts).expect("crop should succeed");
        assert_eq!(cropped.width, 61);
        assert_eq!(cropped.height, 61);
        // Center of triangle (30, 15) should be opaque green
        assert_eq!(cropped.pixel(30, 15), [120, 200, 60, 255]);
        // Bottom-left corner outside triangle (2, 58) should be fully transparent
        assert_eq!(cropped.pixel(2, 58)[3], 0);
    }

    #[test]
    fn rgb_to_hsl_conversions_are_accurate() {
        assert_eq!(rgb_to_hsl(255, 0, 0), (0, 100, 50));
        assert_eq!(rgb_to_hsl(0, 255, 0), (120, 100, 50));
        assert_eq!(rgb_to_hsl(0, 0, 255), (240, 100, 50));
        assert_eq!(rgb_to_hsl(255, 255, 255), (0, 0, 100));
        assert_eq!(rgb_to_hsl(0, 0, 0), (0, 0, 0));
    }

    #[test]
    fn countdown_labels_distinguish_capture_and_recording() {
        assert_eq!(
            format_countdown_text(3, true, false),
            "3초 후 녹화 시작 · Esc 취소"
        );
        assert_eq!(
            format_countdown_text(5, true, true),
            "Recording in 5s · Esc Cancel"
        );
        assert_eq!(
            format_countdown_text(3, false, false),
            "3초 후 캡쳐 · Esc 취소"
        );
        assert_eq!(
            format_countdown_text(10, false, true),
            "Capture in 10s · Esc Cancel"
        );
        assert!(run_recording_countdown(0, None));
    }

    #[test]
    fn live_overlay_windows_render_and_complete_mouse_drag_selection() {
        unsafe {
            let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
                windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            );
        }
        let mut frozen = CapturedImage::new_blank(6400, 1080, -1920, 0);
        for y in 0..1080u32 {
            for x in 0..6400u32 {
                let col = if x < 1920 {
                    [220, 70, 70, 255]
                } else if x < 4480 {
                    [70, 190, 110, 255]
                } else {
                    [70, 110, 220, 255]
                };
                frozen.set_pixel(x, y, col);
            }
        }

        let probe_handle = std::thread::spawn(|| {
            let start = std::time::Instant::now();
            loop {
                let mut count = 0;
                unsafe {
                    let mut after = HWND::default();
                    loop {
                        match FindWindowExW(
                            HWND::default(),
                            after,
                            w!("ScanoutCaptureFreezeOverlayMon"),
                            PCWSTR::null(),
                        ) {
                            Ok(h) if !h.is_invalid() => {
                                count += 1;
                                after = h;
                            }
                            _ => break,
                        }
                    }
                }
                if count >= 3 || start.elapsed() > std::time::Duration::from_secs(4) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
            let mut report = Vec::new();
            let mut primary_hwnd = HWND::default();
            unsafe {
                let mut after = HWND::default();
                let screen_dc = GetDC(None);
                loop {
                    let h = match FindWindowExW(
                        HWND::default(),
                        after,
                        w!("ScanoutCaptureFreezeOverlayMon"),
                        PCWSTR::null(),
                    ) {
                        Ok(h) if !h.is_invalid() => h,
                        _ => break,
                    };
                    let mut wr = RECT::default();
                    let _ = GetWindowRect(h, &mut wr);
                    if wr.left == 0 && wr.top == 0 {
                        primary_hwnd = h;
                    }
                    let vis = IsWindowVisible(h).as_bool();
                    let w = (wr.right - wr.left).max(1);
                    let ht = (wr.bottom - wr.top).max(1);

                    let mdc = CreateCompatibleDC(screen_dc);
                    let bmp = CreateCompatibleBitmap(screen_dc, w, ht);
                    let old = SelectObject(mdc, bmp);
                    let _ = SendMessageW(h, 0x0318, WPARAM(mdc.0 as usize), LPARAM(0x04));
                    let mut bmi = BITMAPINFO {
                        bmiHeader: BITMAPINFOHEADER {
                            biSize: size_of::<BITMAPINFOHEADER>() as u32,
                            biWidth: w,
                            biHeight: -ht,
                            biPlanes: 1,
                            biBitCount: 32,
                            biCompression: BI_RGB.0,
                            ..Default::default()
                        },
                        ..Default::default()
                    };
                    let mut px = vec![0u8; (w as usize) * (ht as usize) * 4];
                    let _ = GetDIBits(
                        mdc,
                        bmp,
                        0,
                        ht as u32,
                        Some(px.as_mut_ptr() as *mut _),
                        &mut bmi,
                        DIB_RGB_COLORS,
                    );
                    let non_black = px
                        .chunks_exact(4)
                        .step_by(64)
                        .filter(|p| p[0] > 10 || p[1] > 10 || p[2] > 10)
                        .count();
                    let total_sampled = (w as usize * ht as usize) / 64;
                    report.push(format!(
                        "hwnd={:?} vis={} rect=({},{})-({},{}) non_black={}/{}",
                        h, vis, wr.left, wr.top, wr.right, wr.bottom, non_black, total_sampled
                    ));
                    SelectObject(mdc, old);
                    let _ = DeleteObject(bmp);
                    let _ = DeleteDC(mdc);
                    after = h;
                }
                let _ = ReleaseDC(None, screen_dc);

                if !primary_hwnd.is_invalid() {
                    let _ = PostMessageW(primary_hwnd, WM_LBUTTONDOWN, WPARAM(1), make_lparam(200, 150));
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    let _ = PostMessageW(primary_hwnd, WM_MOUSEMOVE, WPARAM(1), make_lparam(900, 650));
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    let _ = PostMessageW(primary_hwnd, WM_LBUTTONUP, WPARAM(0), make_lparam(900, 650));
                }
            }
            let _ = WM_KEYDOWN;
            report
        });

        let selected = select_region_overlay(&frozen, "Live Drag Test").unwrap();
        let report = probe_handle.join().unwrap();
        for line in &report {
            println!("LIVE PROBE: {}", line);
        }
        assert!(report.len() >= 1);
        let region = selected.expect("Mouse drag MUST return Some(region)!");
        assert_eq!(region, RectI32::new(200, 150, 900, 650));
    }

    #[test]
    fn per_monitor_overlay_paints_visible_non_black_pixels_across_three_monitors() {
        let mut frozen = CapturedImage::new_blank(640, 108, -192, 0);
        for y in 0..108u32 {
            for x in 0..640u32 {
                let col = if x < 192 {
                    [220, 80, 80, 255]
                } else if x < 448 {
                    [80, 200, 120, 255]
                } else {
                    [80, 120, 230, 255]
                };
                frozen.set_pixel(x, y, col);
            }
        }

        let bounds = RectI32::from_xywh(-192, 0, 640, 108);
        let frozen_bgra = frozen.to_bgra_top_down();
        let mon_rects = [
            (RectI32::new(-192, 0, 0, 108), false),
            (RectI32::new(0, 0, 256, 108), true),
            (RectI32::new(256, 0, 448, 108), false),
        ];

        let mut monitors = Vec::new();
        for (mrect, is_primary) in mon_rects {
            let lx = (mrect.left - bounds.left) as usize;
            let ly = (mrect.top - bounds.top) as usize;
            let mw = mrect.width() as usize;
            let mh = mrect.height() as usize;
            let bright = extract_bgra_subrect(&frozen_bgra, 640, lx, ly, mw, mh);
            let dim = make_dimmed_bgra(&bright);
            monitors.push(MonitorOverlay {
                hwnd: HWND::default(),
                rect: mrect,
                is_primary,
                bright_bgra: bright,
                dim_bgra: dim,
            });
        }

        let state = OverlayState {
            mode: OverlayMode::Region,
            bounds,
            prompt: "Test Overlay".to_string(),
            frozen_rgba: frozen.rgba.clone(),
            frozen_bgra,
            monitors,
            windows: Vec::new(),
            hovered_window: None,
            dragging: true,
            start_x: -50,
            start_y: 20,
            cur_x: 100,
            cur_y: 80,
            freeform_pts: Vec::new(),
            result: None,
            closing: false,
        };

        unsafe {
            let screen_dc = GetDC(None);
            for (idx, m) in state.monitors.iter().enumerate() {
                let mw = m.rect.width();
                let mh = m.rect.height();
                let target_dc = CreateCompatibleDC(screen_dc);
                let target_bmp = CreateCompatibleBitmap(screen_dc, mw, mh);
                let old = SelectObject(target_dc, target_bmp);

                paint_monitor_overlay(target_dc, &state, idx);

                let mut bmi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: mw,
                        biHeight: -mh,
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB.0,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut out = vec![0u8; (mw as usize) * (mh as usize) * 4];
                let lines = GetDIBits(
                    target_dc,
                    target_bmp,
                    0,
                    mh as u32,
                    Some(out.as_mut_ptr() as *mut _),
                    &mut bmi,
                    DIB_RGB_COLORS,
                );
                assert_eq!(lines, mh);
                let non_black = out
                    .chunks_exact(4)
                    .filter(|px| px[0] > 10 || px[1] > 10 || px[2] > 10)
                    .count();
                assert!(non_black > (mw as usize * mh as usize) / 2);

                SelectObject(target_dc, old);
                let _ = DeleteObject(target_bmp);
                let _ = DeleteDC(target_dc);
            }
            let _ = ReleaseDC(None, screen_dc);
        }
    }
}
