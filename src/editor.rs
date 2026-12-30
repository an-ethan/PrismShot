use std::cell::RefCell;
use std::mem::size_of;
use std::time::{Duration, Instant};

use anyhow::Result;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWINDOWATTRIBUTE};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateDIBSection, CreateFontW,
    CreatePen, CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect,
    GetStockObject, InvalidateRect, Rectangle, RoundRect, SelectObject, SetBkMode,
    SetStretchBltMode, SetTextColor, StretchDIBits, UpdateWindow, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, DIB_RGB_COLORS, DT_CALCRECT, DT_CENTER, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE,
    DT_VCENTER, HALFTONE, NULL_BRUSH, PAINTSTRUCT, PS_DASH, PS_DOT, PS_SOLID, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, MapVirtualKeyW, ReleaseCapture, SetCapture, SetFocus, MAPVK_VSC_TO_VK, VK_BACK,
    VK_CONTROL, VK_DELETE, VK_ESCAPE, VK_PROCESSKEY, VK_RETURN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyWindow, DispatchMessageW, GetClientRect,
    GetMessageW, GetSystemMetrics, GetWindowTextW, LoadCursorW, MessageBoxW, PostQuitMessage,
    RegisterClassW, SendMessageW, SetCursor, SetForegroundWindow, ShowWindow, TranslateMessage,
    CS_DBLCLKS, CS_HREDRAW, CS_VREDRAW, ES_AUTOHSCROLL, ICON_BIG, ICON_SMALL, IDC_ARROW, IDC_CROSS,
    IDC_HAND, IDYES, MB_ICONINFORMATION, MB_OK, MB_YESNO, MSG, SM_CXSCREEN, SM_CYSCREEN, SW_SHOW,
    WINDOW_EX_STYLE, WINDOW_STYLE, WM_CAPTURECHANGED, WM_CLOSE, WM_COMMAND, WM_DESTROY,
    WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN,
    WM_MBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETFONT,
    WM_SETICON, WM_SIZE, WNDCLASSW, WS_BORDER, WS_CAPTION, WS_CHILD, WS_EX_APPWINDOW,
    WS_EX_CLIENTEDGE, WS_EX_TOPMOST, WS_OVERLAPPEDWINDOW, WS_POPUP, WS_SYSMENU, WS_VISIBLE,
};

use crate::export::{
    copy_image_to_clipboard, copy_text_to_clipboard, save_image_to_path, show_save_dialog,
};
use crate::i18n::{is_en, toggle_lang, tr};
use crate::icon::create_app_hicon;
use crate::ocr::{recognize_table_tsv, recognize_text_from_image};
use crate::pin::spawn_pinned_window;
use crate::qr::{decode_codes_from_image, open_http_url};
use crate::types::{CapturedImage, RectI32};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolKind {
    Select,
    Rect,
    Ellipse,
    Line,
    Arrow,
    Pen,
    Highlighter,
    Text,
    Callout,
    Step,
    Mosaic,
    Blur,
    Spotlight,
    Crop,
    Eraser,
}

#[derive(Debug, Clone)]
pub enum Annotation {
    Rect {
        x0: i32,
        y0: i32,
        x1: i32,
        y1: i32,
        color: [u8; 4],
        thickness: i32,
    },
    Ellipse {
        x0: i32,
        y0: i32,
        x1: i32,
        y1: i32,
        color: [u8; 4],
        thickness: i32,
    },
    Line {
        x0: i32,
        y0: i32,
        x1: i32,
        y1: i32,
        color: [u8; 4],
        thickness: i32,
    },
    Arrow {
        x0: i32,
        y0: i32,
        x1: i32,
        y1: i32,
        color: [u8; 4],
        thickness: i32,
    },
    Pen {
        points: Vec<(i32, i32)>,
        color: [u8; 4],
        thickness: i32,
    },
    Highlighter {
        points: Vec<(i32, i32)>,
        color: [u8; 4],
        thickness: i32,
    },
    Text {
        x: i32,
        y: i32,
        text: String,
        color: [u8; 4],
        font_size: i32,
    },
    Callout {
        tail_x: i32,
        tail_y: i32,
        box_x: i32,
        box_y: i32,
        text: String,
        color: [u8; 4],
        font_size: i32,
    },
    Step {
        x: i32,
        y: i32,
        number: u32,
        color: [u8; 4],
        radius: i32,
    },
    Mosaic {
        x0: i32,
        y0: i32,
        x1: i32,
        y1: i32,
        block_size: u32,
    },
    Blur {
        x0: i32,
        y0: i32,
        x1: i32,
        y1: i32,
        radius: u32,
    },
    Spotlight {
        x0: i32,
        y0: i32,
        x1: i32,
        y1: i32,
    },
}

/// Undo/Redo operation covering annotations, vector edits, object eraser, and destructive crop cleanly.
#[derive(Debug, Clone)]
enum HistoryOp {
    Add(Annotation),
    Erase {
        index: usize,
        ann: Annotation,
    },
    Modify {
        index: usize,
        before: Annotation,
        after: Annotation,
    },
    Crop {
        prev_base: CapturedImage,
        prev_annotations: Vec<Annotation>,
        prev_next_step: u32,
        crop_rect: RectI32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResizeHandle {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    Tail,
}

#[derive(Debug, Clone)]
enum SelectDragOp {
    Move {
        index: usize,
        start_img: (i32, i32),
        orig: Annotation,
    },
    Resize {
        index: usize,
        handle: ResizeHandle,
        orig: Annotation,
    },
}

/// Apply all annotations (plus optional in-progress preview) onto a copy of `base`.
pub fn render_annotated(
    base: &CapturedImage,
    annotations: &[Annotation],
    preview: Option<&Annotation>,
) -> CapturedImage {
    let mut out = base.clone();

    // 1. Apply pixel-modifying redactions (Mosaic, Blur) first so overlays draw crisply on top.
    for ann in annotations.iter().chain(preview.into_iter()) {
        if matches!(ann, Annotation::Mosaic { .. } | Annotation::Blur { .. }) {
            apply_annotation(&mut out, ann);
        }
    }

    // 2. Apply Spotlight scrim (dims everything outside union of all spotlight boxes).
    let mut spotlights: Vec<(i32, i32, i32, i32)> = Vec::new();
    for ann in annotations.iter().chain(preview.into_iter()) {
        if let Annotation::Spotlight { x0, y0, x1, y1 } = *ann {
            spotlights.push((x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)));
        }
    }
    if !spotlights.is_empty() {
        apply_spotlights(&mut out, &spotlights);
    }

    // 3. Apply all vector drawings, text, callouts, and step badges on top.
    for ann in annotations.iter().chain(preview.into_iter()) {
        if !matches!(
            ann,
            Annotation::Mosaic { .. } | Annotation::Blur { .. } | Annotation::Spotlight { .. }
        ) {
            apply_annotation(&mut out, ann);
        }
    }
    out
}

fn apply_annotation(img: &mut CapturedImage, ann: &Annotation) {
    if img.width == 0 || img.height == 0 {
        return;
    }
    match ann {
        Annotation::Rect {
            x0,
            y0,
            x1,
            y1,
            color,
            thickness,
        } => draw_rect(img, *x0, *y0, *x1, *y1, *color, (*thickness).max(1)),
        Annotation::Ellipse {
            x0,
            y0,
            x1,
            y1,
            color,
            thickness,
        } => draw_ellipse(img, *x0, *y0, *x1, *y1, *color, (*thickness).max(1)),
        Annotation::Line {
            x0,
            y0,
            x1,
            y1,
            color,
            thickness,
        } => draw_thick_segment(
            img,
            *x0 as f32 + 0.5,
            *y0 as f32 + 0.5,
            *x1 as f32 + 0.5,
            *y1 as f32 + 0.5,
            (*thickness as f32 * 0.55).max(1.0),
            *color,
        ),
        Annotation::Arrow {
            x0,
            y0,
            x1,
            y1,
            color,
            thickness,
        } => draw_arrow(img, *x0, *y0, *x1, *y1, *color, (*thickness).max(1)),
        Annotation::Pen {
            points,
            color,
            thickness,
        } => draw_polyline(img, points, (*thickness as f32 * 0.55).max(1.0), *color, false),
        Annotation::Highlighter {
            points,
            color,
            thickness,
        } => draw_polyline(img, points, (*thickness as f32 * 2.2).max(6.0), *color, true),
        Annotation::Text {
            x,
            y,
            text,
            color,
            font_size,
        } => draw_text_annotation(img, *x, *y, text, *color, (*font_size).max(14)),
        Annotation::Callout {
            tail_x,
            tail_y,
            box_x,
            box_y,
            text,
            color,
            font_size,
        } => draw_callout_bubble(
            img,
            *tail_x,
            *tail_y,
            *box_x,
            *box_y,
            text,
            *color,
            (*font_size).max(14),
        ),
        Annotation::Step {
            x,
            y,
            number,
            color,
            radius,
        } => draw_step_badge(img, *x, *y, *number, *color, (*radius).max(12)),
        Annotation::Mosaic {
            x0,
            y0,
            x1,
            y1,
            block_size,
        } => apply_mosaic(img, *x0, *y0, *x1, *y1, (*block_size).max(4)),
        Annotation::Blur {
            x0,
            y0,
            x1,
            y1,
            radius,
        } => apply_gaussian_blur(img, *x0, *y0, *x1, *y1, (*radius).clamp(2, 24)),
        Annotation::Spotlight { .. } => {}
    }
}

fn callout_box_rect(box_x: i32, box_y: i32, text: &str, font_size: i32) -> (i32, i32, i32, i32) {
    let char_count = text.chars().count().max(2) as i32;
    let w = (char_count * (font_size * 72 / 100) + 28).clamp(80, 620);
    let h = (font_size + 20).clamp(34, 96);
    (box_x, box_y, box_x + w, box_y + h)
}

fn annotation_bounds(ann: &Annotation) -> (i32, i32, i32, i32) {
    match ann {
        Annotation::Rect { x0, y0, x1, y1, .. }
        | Annotation::Ellipse { x0, y0, x1, y1, .. }
        | Annotation::Line { x0, y0, x1, y1, .. }
        | Annotation::Arrow { x0, y0, x1, y1, .. }
        | Annotation::Mosaic { x0, y0, x1, y1, .. }
        | Annotation::Blur { x0, y0, x1, y1, .. }
        | Annotation::Spotlight { x0, y0, x1, y1 } => {
            ((*x0).min(*x1), (*y0).min(*y1), (*x0).max(*x1), (*y0).max(*y1))
        }
        Annotation::Pen { points, .. } | Annotation::Highlighter { points, .. } => {
            let mut l = i32::MAX;
            let mut t = i32::MAX;
            let mut r = i32::MIN;
            let mut b = i32::MIN;
            for &(x, y) in points {
                l = l.min(x);
                t = t.min(y);
                r = r.max(x);
                b = b.max(y);
            }
            if l > r {
                (0, 0, 0, 0)
            } else {
                (l - 4, t - 4, r + 4, b + 4)
            }
        }
        Annotation::Text {
            x,
            y,
            text,
            font_size,
            ..
        } => {
            let est_w = (text.chars().count() as i32 * (*font_size * 72 / 100)).max(44);
            let est_h = (*font_size * 14 / 10).max(24);
            (*x, *y, *x + est_w, *y + est_h)
        }
        Annotation::Callout {
            box_x,
            box_y,
            text,
            font_size,
            ..
        } => callout_box_rect(*box_x, *box_y, text, *font_size),
        Annotation::Step { x, y, radius, .. } => (*x - *radius, *y - *radius, *x + *radius, *y + *radius),
    }
}

fn translate_annotation(ann: &mut Annotation, dx: i32, dy: i32) {
    match ann {
        Annotation::Rect { x0, y0, x1, y1, .. }
        | Annotation::Ellipse { x0, y0, x1, y1, .. }
        | Annotation::Line { x0, y0, x1, y1, .. }
        | Annotation::Arrow { x0, y0, x1, y1, .. }
        | Annotation::Mosaic { x0, y0, x1, y1, .. }
        | Annotation::Blur { x0, y0, x1, y1, .. }
        | Annotation::Spotlight { x0, y0, x1, y1 } => {
            *x0 += dx;
            *y0 += dy;
            *x1 += dx;
            *y1 += dy;
        }
        Annotation::Pen { points, .. } | Annotation::Highlighter { points, .. } => {
            for p in points.iter_mut() {
                p.0 += dx;
                p.1 += dy;
            }
        }
        Annotation::Text { x, y, .. } | Annotation::Step { x, y, .. } => {
            *x += dx;
            *y += dy;
        }
        Annotation::Callout {
            tail_x,
            tail_y,
            box_x,
            box_y,
            ..
        } => {
            *tail_x += dx;
            *tail_y += dy;
            *box_x += dx;
            *box_y += dy;
        }
    }
}

fn resize_annotation(ann: &mut Annotation, handle: ResizeHandle, ix: i32, iy: i32) {
    match ann {
        Annotation::Rect { x0, y0, x1, y1, .. }
        | Annotation::Ellipse { x0, y0, x1, y1, .. }
        | Annotation::Mosaic { x0, y0, x1, y1, .. }
        | Annotation::Blur { x0, y0, x1, y1, .. }
        | Annotation::Spotlight { x0, y0, x1, y1 } => {
            let (mut l, mut t, mut r, mut b) = ((*x0).min(*x1), (*y0).min(*y1), (*x0).max(*x1), (*y0).max(*y1));
            match handle {
                ResizeHandle::TopLeft => { l = ix; t = iy; }
                ResizeHandle::TopRight => { r = ix; t = iy; }
                ResizeHandle::BottomLeft => { l = ix; b = iy; }
                ResizeHandle::BottomRight => { r = ix; b = iy; }
                ResizeHandle::Tail => {}
            }
            *x0 = l;
            *y0 = t;
            *x1 = r;
            *y1 = b;
        }
        Annotation::Line { x0, y0, x1, y1, .. } | Annotation::Arrow { x0, y0, x1, y1, .. } => {
            match handle {
                ResizeHandle::TopLeft => { *x0 = ix; *y0 = iy; }
                ResizeHandle::BottomRight => { *x1 = ix; *y1 = iy; }
                _ => {}
            }
        }
        Annotation::Step { x, y, radius, .. } => {
            let dist = (((ix - *x).pow(2) + (iy - *y).pow(2)) as f32).sqrt().round() as i32;
            *radius = dist.clamp(10, 48);
        }
        Annotation::Text { y, font_size, .. } => {
            *font_size = (iy - *y).clamp(14, 72);
        }
        Annotation::Callout { tail_x, tail_y, box_x, box_y, .. } => {
            if handle == ResizeHandle::Tail {
                *tail_x = ix;
                *tail_y = iy;
            } else {
                *box_x = ix;
                *box_y = iy;
            }
        }
        Annotation::Pen { .. } | Annotation::Highlighter { .. } => {}
    }
}

fn annotation_handles(ann: &Annotation) -> Vec<(ResizeHandle, i32, i32)> {
    match ann {
        Annotation::Line { x0, y0, x1, y1, .. } | Annotation::Arrow { x0, y0, x1, y1, .. } => {
            vec![(ResizeHandle::TopLeft, *x0, *y0), (ResizeHandle::BottomRight, *x1, *y1)]
        }
        Annotation::Callout { tail_x, tail_y, box_x, box_y, text, font_size, .. } => {
            let (l, t, r, b) = callout_box_rect(*box_x, *box_y, text, *font_size);
            vec![
                (ResizeHandle::Tail, *tail_x, *tail_y),
                (ResizeHandle::TopLeft, l, t),
                (ResizeHandle::BottomRight, r, b),
            ]
        }
        Annotation::Step { x, y, radius, .. } => {
            vec![(ResizeHandle::BottomRight, *x + *radius, *y)]
        }
        Annotation::Pen { .. } | Annotation::Highlighter { .. } => Vec::new(),
        _ => {
            let (l, t, r, b) = annotation_bounds(ann);
            vec![
                (ResizeHandle::TopLeft, l, t),
                (ResizeHandle::TopRight, r, t),
                (ResizeHandle::BottomLeft, l, b),
                (ResizeHandle::BottomRight, r, b),
            ]
        }
    }
}

fn hit_test_annotation(ann: &Annotation, px: i32, py: i32) -> bool {
    let margin = 12;
    match ann {
        Annotation::Rect { x0, y0, x1, y1, .. }
        | Annotation::Ellipse { x0, y0, x1, y1, .. }
        | Annotation::Mosaic { x0, y0, x1, y1, .. }
        | Annotation::Blur { x0, y0, x1, y1, .. }
        | Annotation::Spotlight { x0, y0, x1, y1 } => {
            let l = (*x0).min(*x1) - margin;
            let r = (*x0).max(*x1) + margin;
            let t = (*y0).min(*y1) - margin;
            let b = (*y0).max(*y1) + margin;
            px >= l && px <= r && py >= t && py <= b
        }
        Annotation::Line { x0, y0, x1, y1, .. } | Annotation::Arrow { x0, y0, x1, y1, .. } => {
            point_to_segment_dist(px as f32, py as f32, *x0 as f32, *y0 as f32, *x1 as f32, *y1 as f32)
                <= 14.0
        }
        Annotation::Pen { points, thickness, .. }
        | Annotation::Highlighter { points, thickness, .. } => {
            let thr = (*thickness as f32 * 2.0).max(14.0);
            if points.len() == 1 {
                let (x, y) = points[0];
                ((px - x).pow(2) + (py - y).pow(2)) as f32 <= thr * thr
            } else {
                points.windows(2).any(|w| {
                    point_to_segment_dist(
                        px as f32,
                        py as f32,
                        w[0].0 as f32,
                        w[0].1 as f32,
                        w[1].0 as f32,
                        w[1].1 as f32,
                    ) <= thr
                })
            }
        }
        Annotation::Text { x, y, text, font_size, .. } => {
            let est_w = (text.chars().count() as i32 * (*font_size * 72 / 100)).max(44);
            let est_h = (*font_size * 14 / 10).max(24);
            px >= *x - 8 && px <= *x + est_w + 8 && py >= *y - 8 && py <= *y + est_h + 8
        }
        Annotation::Callout { tail_x, tail_y, box_x, box_y, text, font_size, .. } => {
            let (l, t, r, b) = callout_box_rect(*box_x, *box_y, text, *font_size);
            let in_box = px >= l - 8 && px <= r + 8 && py >= t - 8 && py <= b + 8;
            let near_tail = ((px - *tail_x).pow(2) + (py - *tail_y).pow(2)) <= 16 * 16;
            in_box || near_tail
        }
        Annotation::Step { x, y, radius, .. } => {
            let r = *radius + 8;
            (px - *x) * (px - *x) + (py - *y) * (py - *y) <= r * r
        }
    }
}

fn point_to_segment_dist(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let abx = bx - ax;
    let aby = by - ay;
    let ab2 = (abx * abx + aby * aby).max(1e-5);
    let t = (((px - ax) * abx + (py - ay) * aby) / ab2).clamp(0.0, 1.0);
    let cx = ax + abx * t;
    let cy = ay + aby * t;
    ((px - cx).powi(2) + (py - cy).powi(2)).sqrt()
}

fn draw_rect(
    img: &mut CapturedImage,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    color: [u8; 4],
    thickness: i32,
) {
    if img.width == 0 || img.height == 0 {
        return;
    }
    let left = x0.min(x1).clamp(0, img.width as i32 - 1);
    let right = x0.max(x1).clamp(0, img.width as i32 - 1);
    let top = y0.min(y1).clamp(0, img.height as i32 - 1);
    let bottom = y0.max(y1).clamp(0, img.height as i32 - 1);
    if right <= left || bottom <= top {
        return;
    }

    let t = thickness.min((right - left) / 2 + 1).min((bottom - top) / 2 + 1);
    for y in top..=bottom {
        for x in left..=right {
            let on_edge = (y - top) < t
                || (bottom - y) < t
                || (x - left) < t
                || (right - x) < t;
            if on_edge {
                img.set_pixel(x as u32, y as u32, color);
            }
        }
    }
}

fn draw_ellipse(
    img: &mut CapturedImage,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    color: [u8; 4],
    thickness: i32,
) {
    if img.width == 0 || img.height == 0 {
        return;
    }
    let left = x0.min(x1) as f32;
    let right = x0.max(x1) as f32;
    let top = y0.min(y1) as f32;
    let bottom = y0.max(y1) as f32;
    let rx = (right - left) * 0.5;
    let ry = (bottom - top) * 0.5;
    if rx < 1.5 || ry < 1.5 {
        return;
    }
    let cx = (left + right) * 0.5;
    let cy = (top + bottom) * 0.5;
    let half_t = (thickness as f32 * 0.5).max(0.75);

    let min_x = (left - half_t - 2.0).floor().max(0.0) as i32;
    let max_x = (right + half_t + 2.0).ceil().min((img.width - 1) as f32) as i32;
    let min_y = (top - half_t - 2.0).floor().max(0.0) as i32;
    let max_y = (bottom + half_t + 2.0).ceil().min((img.height - 1) as f32) as i32;

    for y in min_y..=max_y {
        let dy = (y as f32 + 0.5) - cy;
        for x in min_x..=max_x {
            let dx = (x as f32 + 0.5) - cx;
            // Normalized ellipse distance approximation: d ≈ (k - 1) / |∇k|
            let nx = dx / rx;
            let ny = dy / ry;
            let k = (nx * nx + ny * ny).sqrt();
            if k < 1e-4 {
                continue;
            }
            let gx = dx / (rx * rx * k);
            let gy = dy / (ry * ry * k);
            let grad = (gx * gx + gy * gy).sqrt().max(1e-5);
            let dist = ((k - 1.0) / grad).abs();
            if dist <= half_t + 0.7 {
                let cov = (half_t + 0.7 - dist).clamp(0.0, 1.0);
                blend_pixel(img, x as u32, y as u32, color, cov);
            }
        }
    }
}

fn draw_arrow(
    img: &mut CapturedImage,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    color: [u8; 4],
    thickness: i32,
) {
    if img.width == 0 || img.height == 0 {
        return;
    }
    let dx = (x1 - x0) as f32;
    let dy = (y1 - y0) as f32;
    let len = (dx * dx + dy * dy).sqrt();
    if !len.is_finite() || len < 2.0 {
        return;
    }

    let x0f = x0 as f32 + 0.5;
    let y0f = y0 as f32 + 0.5;
    let x1f = x1 as f32 + 0.5;
    let y1f = y1 as f32 + 0.5;

    let ux = dx / len;
    let uy = dy / len;
    let desired_head = (thickness as f32 * 4.5).max(14.0);
    let head_len = desired_head.min(len * 0.55).max(2.0);
    let head_half_w = (head_len * 0.52).max(1.5);

    let shaft_end_x = x1f - ux * (head_len * 0.65);
    let shaft_end_y = y1f - uy * (head_len * 0.65);
    draw_thick_segment(
        img,
        x0f,
        y0f,
        shaft_end_x,
        shaft_end_y,
        (thickness as f32 * 0.55).max(1.0),
        color,
    );

    let bx = x1f - ux * head_len;
    let by = y1f - uy * head_len;
    let px = -uy * head_half_w;
    let py = ux * head_half_w;

    let v0 = (x1f, y1f);
    let v1 = (bx + px, by + py);
    let v2 = (bx - px, by - py);
    fill_triangle(img, v0, v1, v2, color);
}

fn draw_thick_segment(
    img: &mut CapturedImage,
    ax: f32,
    ay: f32,
    bx: f32,
    by: f32,
    radius: f32,
    color: [u8; 4],
) {
    if img.width == 0 || img.height == 0 {
        return;
    }
    let min_x = (ax.min(bx) - radius - 1.5).floor().max(0.0) as i32;
    let max_x = (ax.max(bx) + radius + 1.5)
        .ceil()
        .min((img.width - 1) as f32) as i32;
    let min_y = (ay.min(by) - radius - 1.5).floor().max(0.0) as i32;
    let max_y = (ay.max(by) + radius + 1.5)
        .ceil()
        .min((img.height - 1) as f32) as i32;

    let abx = bx - ax;
    let aby = by - ay;
    let ab_len_sq = (abx * abx + aby * aby).max(1e-5);

    for y in min_y..=max_y {
        let py = y as f32 + 0.5;
        for x in min_x..=max_x {
            let px = x as f32 + 0.5;
            let apx = px - ax;
            let apy = py - ay;
            let t = ((apx * abx + apy * aby) / ab_len_sq).clamp(0.0, 1.0);
            let cx = ax + abx * t;
            let cy = ay + aby * t;
            let d = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt();
            if d <= radius + 0.7 {
                let cov = (radius + 0.7 - d).clamp(0.0, 1.0);
                blend_pixel(img, x as u32, y as u32, color, cov);
            }
        }
    }
}

/// Draws a smooth freehand pen or translucent highlighter stroke without overlapping self-darkening.
fn draw_polyline(
    img: &mut CapturedImage,
    points: &[(i32, i32)],
    radius: f32,
    color: [u8; 4],
    highlighter: bool,
) {
    if points.is_empty() || img.width == 0 || img.height == 0 {
        return;
    }
    if !highlighter {
        if points.len() == 1 {
            let (x, y) = points[0];
            draw_thick_segment(img, x as f32 + 0.5, y as f32 + 0.5, x as f32 + 0.5, y as f32 + 0.5, radius, color);
            return;
        }
        for w in points.windows(2) {
            draw_thick_segment(
                img,
                w[0].0 as f32 + 0.5,
                w[0].1 as f32 + 0.5,
                w[1].0 as f32 + 0.5,
                w[1].1 as f32 + 0.5,
                radius,
                color,
            );
        }
        return;
    }

    // Highlighter: compute a coverage mask over the stroke bounding box once so overlapping
    // segments never double-darken, then blend with a crisp translucent multiply/tint!
    let mut min_x = i32::MAX;
    let mut max_x = i32::MIN;
    let mut min_y = i32::MAX;
    let mut max_y = i32::MIN;
    for &(x, y) in points {
        min_x = min_x.min(x);
        max_x = max_x.max(x);
        min_y = min_y.min(y);
        max_y = max_y.max(y);
    }
    let pad = radius.ceil() as i32 + 2;
    let x0 = (min_x - pad).max(0);
    let y0 = (min_y - pad).max(0);
    let x1 = (max_x + pad).min(img.width as i32 - 1);
    let y1 = (max_y + pad).min(img.height as i32 - 1);
    if x1 < x0 || y1 < y0 {
        return;
    }

    let bw = (x1 - x0 + 1) as usize;
    let bh = (y1 - y0 + 1) as usize;
    let mut mask = vec![0u8; bw * bh];

    let stamp_seg = |mask: &mut [u8], ax: f32, ay: f32, bx: f32, by: f32| {
        let sx0 = (ax.min(bx) - radius - 1.5).floor() as i32;
        let sx1 = (ax.max(bx) + radius + 1.5).ceil() as i32;
        let sy0 = (ay.min(by) - radius - 1.5).floor() as i32;
        let sy1 = (ay.max(by) + radius + 1.5).ceil() as i32;
        let abx = bx - ax;
        let aby = by - ay;
        let ab2 = (abx * abx + aby * aby).max(1e-5);
        for y in sy0.max(y0)..=sy1.min(y1) {
            let py = y as f32 + 0.5;
            let row = (y - y0) as usize * bw;
            for x in sx0.max(x0)..=sx1.min(x1) {
                let px = x as f32 + 0.5;
                let t = (((px - ax) * abx + (py - ay) * aby) / ab2).clamp(0.0, 1.0);
                let cx = ax + abx * t;
                let cy = ay + aby * t;
                let d = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt();
                if d <= radius + 0.7 {
                    let cov = ((radius + 0.7 - d).clamp(0.0, 1.0) * 255.0) as u8;
                    let idx = row + (x - x0) as usize;
                    if cov > mask[idx] {
                        mask[idx] = cov;
                    }
                }
            }
        }
    };

    if points.len() == 1 {
        let (x, y) = points[0];
        stamp_seg(&mut mask, x as f32 + 0.5, y as f32 + 0.5, x as f32 + 0.5, y as f32 + 0.5);
    } else {
        for w in points.windows(2) {
            stamp_seg(
                &mut mask,
                w[0].0 as f32 + 0.5,
                w[0].1 as f32 + 0.5,
                w[1].0 as f32 + 0.5,
                w[1].1 as f32 + 0.5,
            );
        }
    }

    // Apply translucent highlighter tint (blend + subtle multiply so dark text stays sharp!)
    for row in 0..bh {
        let y = (y0 as usize + row) as u32;
        let m_row = row * bw;
        for col in 0..bw {
            let m = mask[m_row + col];
            if m == 0 {
                continue;
            }
            let x = (x0 as usize + col) as u32;
            let dst = img.pixel(x, y);
            let a = (m as f32 / 255.0) * 0.42;
            // Hybrid multiply + alpha blend preserves dark ink contrast under bright highlighter
            let mult_r = (dst[0] as f32 * color[0] as f32) / 255.0;
            let mult_g = (dst[1] as f32 * color[1] as f32) / 255.0;
            let mult_b = (dst[2] as f32 * color[2] as f32) / 255.0;
            let target_r = mult_r * 0.65 + color[0] as f32 * 0.35;
            let target_g = mult_g * 0.65 + color[1] as f32 * 0.35;
            let target_b = mult_b * 0.65 + color[2] as f32 * 0.35;
            let out = [
                (dst[0] as f32 * (1.0 - a) + target_r * a).clamp(0.0, 255.0) as u8,
                (dst[1] as f32 * (1.0 - a) + target_g * a).clamp(0.0, 255.0) as u8,
                (dst[2] as f32 * (1.0 - a) + target_b * a).clamp(0.0, 255.0) as u8,
                dst[3].max(255),
            ];
            img.set_pixel(x, y, out);
        }
    }
}

fn blend_pixel(img: &mut CapturedImage, x: u32, y: u32, color: [u8; 4], cov: f32) {
    if cov >= 0.995 {
        img.set_pixel(x, y, color);
        return;
    }
    let dst = img.pixel(x, y);
    let a = cov.clamp(0.0, 1.0);
    let inv = 1.0 - a;
    let out = [
        (color[0] as f32 * a + dst[0] as f32 * inv + 0.5) as u8,
        (color[1] as f32 * a + dst[1] as f32 * inv + 0.5) as u8,
        (color[2] as f32 * a + dst[2] as f32 * inv + 0.5) as u8,
        255,
    ];
    img.set_pixel(x, y, out);
}

/// Draws a crisp numbered step badge (filled colored circle + white rim + bold centered number).
fn draw_step_badge(
    img: &mut CapturedImage,
    cx: i32,
    cy: i32,
    number: u32,
    color: [u8; 4],
    radius: i32,
) {
    if img.width == 0 || img.height == 0 {
        return;
    }
    let rf = radius as f32;
    let min_x = (cx - radius - 2).max(0);
    let max_x = (cx + radius + 2).min(img.width as i32 - 1);
    let min_y = (cy - radius - 2).max(0);
    let max_y = (cy + radius + 2).min(img.height as i32 - 1);

    for y in min_y..=max_y {
        let dy = (y - cy) as f32;
        for x in min_x..=max_x {
            let dx = (x - cx) as f32;
            let d = (dx * dx + dy * dy).sqrt();
            if d <= rf + 1.5 {
                let outer_cov = (rf + 1.5 - d).clamp(0.0, 1.0);
                if d >= rf - 1.4 {
                    blend_pixel(img, x as u32, y as u32, [255, 255, 255, 255], outer_cov);
                } else {
                    blend_pixel(img, x as u32, y as u32, color, 1.0);
                }
            }
        }
    }

    // Choose contrasting text color (dark text on bright yellow/white badges, white text otherwise)
    let luma = (color[0] as u32 * 30 + color[1] as u32 * 59 + color[2] as u32 * 11) / 100;
    let text_col = if luma > 180 {
        [18, 20, 26, 255]
    } else {
        [255, 255, 255, 255]
    };
    let label = number.to_string();
    let font_size = (radius as f32 * 1.25).round() as i32;
    draw_centered_gdi_text(img, cx, cy, &label, text_col, font_size, false);
}

/// Draws crisp Korean/English text annotation with a subtle dark shadow for readability on any background.
fn draw_text_annotation(
    img: &mut CapturedImage,
    x: i32,
    y: i32,
    text: &str,
    color: [u8; 4],
    font_size: i32,
) {
    if text.is_empty() || img.width == 0 || img.height == 0 {
        return;
    }
    unsafe {
        let mem_dc = CreateCompatibleDC(None);
        if mem_dc.is_invalid() {
            return;
        }
        let font = CreateFontW(
            -font_size,
            0,
            0,
            0,
            700,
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
        let old_f = SelectObject(mem_dc, font);

        let mut wide: Vec<u16> = text.encode_utf16().collect();
        let mut calc = RECT::default();
        DrawTextW(mem_dc, &mut wide, &mut calc, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX);
        let tw = (calc.right - calc.left + 12).clamp(16, 2048);
        let th = (calc.bottom - calc.top + 8).clamp(16, 512);

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: tw,
                biHeight: -th,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        if let Ok(dib) = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
            let old_b = SelectObject(mem_dc, dib);
            // Render white text on pure black to extract an exact alpha coverage mask!
            let full = RECT {
                left: 0,
                top: 0,
                right: tw,
                bottom: th,
            };
            let blk = CreateSolidBrush(COLORREF(0x00000000));
            FillRect(mem_dc, &full, blk);
            let _ = DeleteObject(blk);

            SetBkMode(mem_dc, TRANSPARENT);
            SetTextColor(mem_dc, COLORREF(0x00FFFFFF));
            let mut draw_rc = RECT {
                left: 4,
                top: 2,
                right: tw - 4,
                bottom: th - 2,
            };
            DrawTextW(mem_dc, &mut wide, &mut draw_rc, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);

            let mask = std::slice::from_raw_parts(bits as *const u8, (tw * th * 4) as usize);
            // Subtle 1px dark shadow first for crisp legibility on bright screens
            let luma = (color[0] as u32 * 30 + color[1] as u32 * 59 + color[2] as u32 * 11) / 100;
            let shadow_col = if luma < 60 {
                [255, 255, 255, 255]
            } else {
                [12, 14, 18, 255]
            };

            for ty in 0..th {
                for tx in 0..tw {
                    let mi = ((ty * tw + tx) * 4) as usize;
                    let cov = mask[mi + 1] as f32 / 255.0; // green channel luma
                    if cov > 0.05 {
                        let sx = x + tx + 1;
                        let sy = y + ty + 1;
                        if sx >= 0 && sy >= 0 && (sx as u32) < img.width && (sy as u32) < img.height {
                            blend_pixel(img, sx as u32, sy as u32, shadow_col, cov * 0.72);
                        }
                    }
                }
            }
            for ty in 0..th {
                for tx in 0..tw {
                    let mi = ((ty * tw + tx) * 4) as usize;
                    let cov = mask[mi + 1] as f32 / 255.0;
                    if cov > 0.03 {
                        let dx = x + tx;
                        let dy = y + ty;
                        if dx >= 0 && dy >= 0 && (dx as u32) < img.width && (dy as u32) < img.height {
                            blend_pixel(img, dx as u32, dy as u32, color, cov);
                        }
                    }
                }
            }

            SelectObject(mem_dc, old_b);
            let _ = DeleteObject(dib);
        }

        SelectObject(mem_dc, old_f);
        let _ = DeleteObject(font);
        let _ = DeleteDC(mem_dc);
    }
}

fn draw_centered_gdi_text(
    img: &mut CapturedImage,
    cx: i32,
    cy: i32,
    text: &str,
    color: [u8; 4],
    font_size: i32,
    with_shadow: bool,
) {
    unsafe {
        let mem_dc = CreateCompatibleDC(None);
        if mem_dc.is_invalid() {
            return;
        }
        let font = CreateFontW(
            -font_size,
            0,
            0,
            0,
            700,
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
        let old_f = SelectObject(mem_dc, font);
        let dim = (font_size * 2).clamp(24, 160);
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: dim,
                biHeight: -dim,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        if let Ok(dib) = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
            let old_b = SelectObject(mem_dc, dib);
            let mut rc = RECT {
                left: 0,
                top: 0,
                right: dim,
                bottom: dim,
            };
            let blk = CreateSolidBrush(COLORREF(0));
            FillRect(mem_dc, &rc, blk);
            let _ = DeleteObject(blk);
            SetBkMode(mem_dc, TRANSPARENT);
            SetTextColor(mem_dc, COLORREF(0x00FFFFFF));
            let mut wide: Vec<u16> = text.encode_utf16().collect();
            DrawTextW(mem_dc, &mut wide, &mut rc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);

            let mask = std::slice::from_raw_parts(bits as *const u8, (dim * dim * 4) as usize);
            let ox = cx - dim / 2;
            let oy = cy - dim / 2;
            for ty in 0..dim {
                for tx in 0..dim {
                    let cov = mask[((ty * dim + tx) * 4 + 1) as usize] as f32 / 255.0;
                    if cov > 0.04 {
                        let dx = ox + tx;
                        let dy = oy + ty;
                        if dx >= 0 && dy >= 0 && (dx as u32) < img.width && (dy as u32) < img.height {
                            if with_shadow {
                                let sx = (dx + 1).min(img.width as i32 - 1);
                                let sy = (dy + 1).min(img.height as i32 - 1);
                                blend_pixel(img, sx as u32, sy as u32, [0, 0, 0, 255], cov * 0.6);
                            }
                            blend_pixel(img, dx as u32, dy as u32, color, cov);
                        }
                    }
                }
            }
            SelectObject(mem_dc, old_b);
            let _ = DeleteObject(dib);
        }
        SelectObject(mem_dc, old_f);
        let _ = DeleteObject(font);
        let _ = DeleteDC(mem_dc);
    }
}

fn fill_triangle(
    img: &mut CapturedImage,
    v0: (f32, f32),
    v1: (f32, f32),
    v2: (f32, f32),
    color: [u8; 4],
) {
    if img.width == 0 || img.height == 0 {
        return;
    }
    let min_x = v0.0.min(v1.0).min(v2.0).floor().max(0.0) as i32;
    let max_x = v0
        .0
        .max(v1.0)
        .max(v2.0)
        .ceil()
        .min((img.width - 1) as f32) as i32;
    let min_y = v0.1.min(v1.1).min(v2.1).floor().max(0.0) as i32;
    let max_y = v0
        .1
        .max(v1.1)
        .max(v2.1)
        .ceil()
        .min((img.height - 1) as f32) as i32;

    let edge = |a: (f32, f32), b: (f32, f32), c: (f32, f32)| {
        (c.0 - a.0) * (b.1 - a.1) - (c.1 - a.1) * (b.0 - a.0)
    };
    let area = edge(v0, v1, v2);
    if area.abs() < 1e-4 {
        return;
    }

    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let p = (x as f32 + 0.5, y as f32 + 0.5);
            let w0 = edge(v1, v2, p);
            let w1 = edge(v2, v0, p);
            let w2 = edge(v0, v1, p);
            let inside = if area > 0.0 {
                w0 >= 0.0 && w1 >= 0.0 && w2 >= 0.0
            } else {
                w0 <= 0.0 && w1 <= 0.0 && w2 <= 0.0
            };
            if inside {
                img.set_pixel(x as u32, y as u32, color);
            }
        }
    }
}

fn apply_mosaic(
    img: &mut CapturedImage,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    block_size: u32,
) {
    let left = x0.min(x1).clamp(0, img.width as i32) as u32;
    let right = x0.max(x1).clamp(0, img.width as i32) as u32;
    let top = y0.min(y1).clamp(0, img.height as i32) as u32;
    let bottom = y0.max(y1).clamp(0, img.height as i32) as u32;
    if right <= left || bottom <= top {
        return;
    }

    let bs = block_size.max(4);
    let mut by = top;
    while by < bottom {
        let y_end = (by + bs).min(bottom);
        let mut bx = left;
        while bx < right {
            let x_end = (bx + bs).min(right);
            let mut sr = 0u64;
            let mut sg = 0u64;
            let mut sb = 0u64;
            let mut cnt = 0u64;
            for y in by..y_end {
                for x in bx..x_end {
                    let px = img.pixel(x, y);
                    sr += px[0] as u64;
                    sg += px[1] as u64;
                    sb += px[2] as u64;
                    cnt += 1;
                }
            }
            if cnt > 0 {
                let avg = [(sr / cnt) as u8, (sg / cnt) as u8, (sb / cnt) as u8, 255];
                for y in by..y_end {
                    for x in bx..x_end {
                        img.set_pixel(x, y, avg);
                    }
                }
            }
            bx = x_end;
        }
        by = y_end;
    }
}

/// Smooth separable 3-pass box blur (approximates Gaussian blur cleanly and fast) over `[x0..x1, y0..y1]`.
fn apply_gaussian_blur(
    img: &mut CapturedImage,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    radius: u32,
) {
    let left = x0.min(x1).clamp(0, img.width as i32) as usize;
    let right = x0.max(x1).clamp(0, img.width as i32) as usize;
    let top = y0.min(y1).clamp(0, img.height as i32) as usize;
    let bottom = y0.max(y1).clamp(0, img.height as i32) as usize;
    if right <= left + 2 || bottom <= top + 2 {
        return;
    }
    let rw = right - left;
    let rh = bottom - top;
    let r = (radius as usize).min(rw / 2).min(rh / 2).max(1);

    let mut cur = vec![0u8; rw * rh * 4];
    for y in 0..rh {
        for x in 0..rw {
            let px = img.pixel((left + x) as u32, (top + y) as u32);
            let i = (y * rw + x) * 4;
            cur[i..i + 4].copy_from_slice(&px);
        }
    }
    let mut tmp = vec![0u8; rw * rh * 4];

    for _pass in 0..3 {
        // Horizontal pass
        for y in 0..rh {
            let row = y * rw;
            for x in 0..rw {
                let x_lo = x.saturating_sub(r);
                let x_hi = (x + r).min(rw - 1);
                let cnt = (x_hi - x_lo + 1) as u32;
                let (mut sr, mut sg, mut sb) = (0u32, 0u32, 0u32);
                for k in x_lo..=x_hi {
                    let i = (row + k) * 4;
                    sr += cur[i] as u32;
                    sg += cur[i + 1] as u32;
                    sb += cur[i + 2] as u32;
                }
                let di = (row + x) * 4;
                tmp[di] = (sr / cnt) as u8;
                tmp[di + 1] = (sg / cnt) as u8;
                tmp[di + 2] = (sb / cnt) as u8;
                tmp[di + 3] = 255;
            }
        }
        // Vertical pass
        for x in 0..rw {
            for y in 0..rh {
                let y_lo = y.saturating_sub(r);
                let y_hi = (y + r).min(rh - 1);
                let cnt = (y_hi - y_lo + 1) as u32;
                let (mut sr, mut sg, mut sb) = (0u32, 0u32, 0u32);
                for k in y_lo..=y_hi {
                    let i = (k * rw + x) * 4;
                    sr += tmp[i] as u32;
                    sg += tmp[i + 1] as u32;
                    sb += tmp[i + 2] as u32;
                }
                let di = (y * rw + x) * 4;
                cur[di] = (sr / cnt) as u8;
                cur[di + 1] = (sg / cnt) as u8;
                cur[di + 2] = (sb / cnt) as u8;
                cur[di + 3] = 255;
            }
        }
    }

    for y in 0..rh {
        for x in 0..rw {
            let i = (y * rw + x) * 4;
            img.set_pixel(
                (left + x) as u32,
                (top + y) as u32,
                [cur[i], cur[i + 1], cur[i + 2], 255],
            );
        }
    }
}

/// Spotlight effect: dims everything outside spotlight regions to 42% brightness and frames each spotlight cleanly.
fn apply_spotlights(img: &mut CapturedImage, rects: &[(i32, i32, i32, i32)]) {
    let w = img.width as i32;
    let h = img.height as i32;
    for y in 0..h {
        for x in 0..w {
            let inside = rects
                .iter()
                .any(|&(l, t, r, b)| x >= l && x <= r && y >= t && y <= b);
            if !inside {
                let px = img.pixel(x as u32, y as u32);
                img.set_pixel(
                    x as u32,
                    y as u32,
                    [
                        ((px[0] as u16 * 108) >> 8) as u8,
                        ((px[1] as u16 * 108) >> 8) as u8,
                        ((px[2] as u16 * 108) >> 8) as u8,
                        px[3],
                    ],
                );
            }
        }
    }
    for &(l, t, r, b) in rects {
        draw_rect(img, l, t, r, b, [240, 248, 255, 255], 2);
    }
}

/// Rounded speech bubble callout with directional tail pointing to `(tail_x, tail_y)` + crisp text inside.
#[allow(clippy::too_many_arguments)]
fn draw_callout_bubble(
    img: &mut CapturedImage,
    tail_x: i32,
    tail_y: i32,
    box_x: i32,
    box_y: i32,
    text: &str,
    color: [u8; 4],
    font_size: i32,
) {
    let (l, t, r, b) = callout_box_rect(box_x, box_y, text, font_size);
    let cx = (l + r) as f32 * 0.5;
    let cy = (t + b) as f32 * 0.5;
    let hx = ((r - l) as f32 * 0.5).max(10.0);
    let hy = ((b - t) as f32 * 0.5).max(10.0);
    let rad = 10.0f32.min(hy * 0.6);

    // 1. Draw directional speech pointer triangle from box center to (tail_x, tail_y)
    let dx = tail_x as f32 - cx;
    let dy = tail_y as f32 - cy;
    let len = (dx * dx + dy * dy).sqrt().max(1.0);
    let ux = -dy / len;
    let uy = dx / len;
    let base_w = 10.0f32.min(hx * 0.4).min(hy * 0.6);
    fill_triangle(
        img,
        (tail_x as f32, tail_y as f32),
        (cx + ux * base_w, cy + uy * base_w),
        (cx - ux * base_w, cy - uy * base_w),
        color,
    );

    // 2. Draw anti-aliased rounded bubble body + crisp white rim
    let min_x = (l - 3).max(0);
    let max_x = (r + 3).min(img.width as i32 - 1);
    let min_y = (t - 3).max(0);
    let max_y = (b + 3).min(img.height as i32 - 1);
    for y in min_y..=max_y {
        let py = y as f32 + 0.5;
        for x in min_x..=max_x {
            let px = x as f32 + 0.5;
            let qx = (px - cx).abs() - (hx - rad);
            let qy = (py - cy).abs() - (hy - rad);
            let sd = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - rad;
            if sd <= 1.2 {
                let cov = (1.2 - sd).clamp(0.0, 1.0);
                if sd >= -1.4 {
                    blend_pixel(img, x as u32, y as u32, [255, 255, 255, 255], cov * 0.92);
                } else {
                    blend_pixel(img, x as u32, y as u32, color, 1.0);
                }
            }
        }
    }

    // 3. Draw high-contrast text centered vertically inside bubble
    let luma = (color[0] as u32 * 30 + color[1] as u32 * 59 + color[2] as u32 * 11) / 100;
    let txt_col = if luma > 180 {
        [18, 20, 26, 255]
    } else {
        [255, 255, 255, 255]
    };
    draw_text_annotation(img, l + 10, t + 6, text, txt_col, font_size);
}

const PRETTY_FRAME_PAD: u32 = 36;

/// Wraps `src` in a presentation-ready rounded-corner card with soft drop shadow & modern gradient backdrop.
pub fn wrap_pretty_shadow_frame(src: &CapturedImage) -> CapturedImage {
    let pad = PRETTY_FRAME_PAD;
    let out_w = src.width + pad * 2;
    let out_h = src.height + pad * 2;
    let mut out = CapturedImage::new_blank(out_w, out_h, src.origin_x, src.origin_y);
    out.hdr_tonemapped = src.hdr_tonemapped;

    let fx0 = pad as f32;
    let fy0 = pad as f32;
    let fw = src.width as f32;
    let fh = src.height as f32;
    let cx = fx0 + fw * 0.5;
    let cy = fy0 + fh * 0.5;
    let hx = fw * 0.5;
    let hy = fh * 0.5;
    let rad = 14.0f32.min(hx * 0.25).min(hy * 0.25);

    for y in 0..out_h {
        let ty = y as f32 / (out_h.max(1) as f32);
        let py = y as f32 + 0.5;
        for x in 0..out_w {
            let tx = x as f32 / (out_w.max(1) as f32);
            let px = x as f32 + 0.5;
            // Calm graphite presentation gradient backdrop (#36393F -> #202226)
            let g = (tx * 0.65 + ty * 0.35).clamp(0.0, 1.0);
            let bg_r = (54.0 + (32.0 - 54.0) * g) as u8;
            let bg_g = (57.0 + (34.0 - 57.0) * g) as u8;
            let bg_b = (63.0 + (38.0 - 63.0) * g) as u8;

            // Shadow signed distance (offset down by 8px)
            let sqx = (px - cx).abs() - (hx - rad);
            let sqy = (py - (cy + 8.0)).abs() - (hy - rad);
            let s_sd = (sqx.max(0.0).powi(2) + sqy.max(0.0).powi(2)).sqrt() + sqx.max(sqy).min(0.0) - rad;
            let shadow_a = if s_sd < 24.0 {
                let t = ((24.0 - s_sd) / 24.0).clamp(0.0, 1.0);
                t * t * 0.48
            } else {
                0.0
            };

            let mut r = (bg_r as f32 * (1.0 - shadow_a)) as u8;
            let mut gr = (bg_g as f32 * (1.0 - shadow_a)) as u8;
            let mut b = (bg_b as f32 * (1.0 - shadow_a)) as u8;

            // Card signed distance
            let qx = (px - cx).abs() - (hx - rad);
            let qy = (py - cy).abs() - (hy - rad);
            let sd = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - rad;
            if sd <= 0.8 {
                let cov = (0.8 - sd).clamp(0.0, 1.0);
                let sx = (x.saturating_sub(pad)).min(src.width.saturating_sub(1));
                let sy = (y.saturating_sub(pad)).min(src.height.saturating_sub(1));
                let spx = src.pixel(sx, sy);
                r = (spx[0] as f32 * cov + r as f32 * (1.0 - cov)) as u8;
                gr = (spx[1] as f32 * cov + gr as f32 * (1.0 - cov)) as u8;
                b = (spx[2] as f32 * cov + b as f32 * (1.0 - cov)) as u8;
                // Subtle glass border highlight on card edge
                let rim = (1.0 - (sd + 0.5).abs()).clamp(0.0, 1.0) * 0.28;
                if rim > 0.01 {
                    r = (r as f32 * (1.0 - rim) + 255.0 * rim) as u8;
                    gr = (gr as f32 * (1.0 - rim) + 255.0 * rim) as u8;
                    b = (b as f32 * (1.0 - rim) + 255.0 * rim) as u8;
                }
            }
            out.set_pixel(x, y, [r, gr, b, 255]);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Inline Korean/English Text Input Dialog (Modal Win32 EDIT Popup)
// ---------------------------------------------------------------------------

const ID_TEXT_EDIT: isize = 301;
const ID_TEXT_OK: isize = 302;
const ID_TEXT_CANCEL: isize = 303;

struct TextPromptState {
    edit_hwnd: HWND,
    result: Option<String>,
}

thread_local! {
    static TEXT_PROMPT_STATE: RefCell<Option<TextPromptState>> = const { RefCell::new(None) };
}

fn prompt_text_input(owner: HWND, initial: &str) -> Option<String> {
    TEXT_PROMPT_STATE.with(|c| {
        *c.borrow_mut() = Some(TextPromptState {
            edit_hwnd: HWND::default(),
            result: None,
        });
    });

    unsafe {
        let Ok(hinstance) = GetModuleHandleW(None) else {
            return None;
        };
        let class_name = w!("ScanoutCaptureTextPrompt");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(text_prompt_wnd_proc),
            hInstance: hinstance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let w = 360;
        let h = 116;
        let screen_w = GetSystemMetrics(SM_CXSCREEN).max(800);
        let screen_h = GetSystemMetrics(SM_CYSCREEN).max(600);
        let x = (screen_w - w) / 2;
        let y = (screen_h - h) / 2;

        let Ok(dlg) = CreateWindowExW(
            WS_EX_TOPMOST,
            class_name,
            w!("텍스트 주석 입력 (Enter: 적용 · Esc: 취소)"),
            WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_VISIBLE,
            x,
            y,
            w,
            h,
            owner,
            None,
            hinstance,
            None,
        ) else {
            return None;
        };

        let font = CreateFontW(
            -15,
            0,
            0,
            0,
            400,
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

        let wide_init: Vec<u16> = initial.encode_utf16().chain(std::iter::once(0)).collect();
        let edit = CreateWindowExW(
            WS_EX_CLIENTEDGE,
            w!("EDIT"),
            PCWSTR(wide_init.as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_BORDER | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
            12,
            12,
            w - 40,
            28,
            dlg,
            windows::Win32::UI::WindowsAndMessaging::HMENU(ID_TEXT_EDIT as *mut _),
            hinstance,
            None,
        )
        .unwrap_or_default();

        let ok_btn = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("BUTTON"),
            w!("확인"),
            WS_CHILD | WS_VISIBLE,
            w - 178,
            48,
            72,
            28,
            dlg,
            windows::Win32::UI::WindowsAndMessaging::HMENU(ID_TEXT_OK as *mut _),
            hinstance,
            None,
        )
        .unwrap_or_default();

        let cancel_btn = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("BUTTON"),
            w!("취소"),
            WS_CHILD | WS_VISIBLE,
            w - 100,
            48,
            72,
            28,
            dlg,
            windows::Win32::UI::WindowsAndMessaging::HMENU(ID_TEXT_CANCEL as *mut _),
            hinstance,
            None,
        )
        .unwrap_or_default();

        let _ = SendMessageW(edit, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
        let _ = SendMessageW(ok_btn, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
        let _ = SendMessageW(cancel_btn, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));

        TEXT_PROMPT_STATE.with(|c| {
            if let Some(s) = c.borrow_mut().as_mut() {
                s.edit_hwnd = edit;
            }
        });

        let _ = SetForegroundWindow(dlg);
        let _ = SetFocus(edit);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.message == WM_KEYDOWN {
                let vk = (msg.wParam.0 & 0xFFFF) as u16;
                if vk == VK_RETURN.0 {
                    commit_text_prompt(dlg);
                    continue;
                } else if vk == VK_ESCAPE.0 {
                    let _ = DestroyWindow(dlg);
                    continue;
                }
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let _ = DeleteObject(font);
    }

    TEXT_PROMPT_STATE.with(|c| c.borrow_mut().take().and_then(|s| s.result))
}

unsafe fn commit_text_prompt(dlg: HWND) {
    let edit = TEXT_PROMPT_STATE.with(|c| c.borrow().as_ref().map(|s| s.edit_hwnd));
    if let Some(eh) = edit {
        let mut buf = [0u16; 512];
        let len = GetWindowTextW(eh, &mut buf);
        if len > 0 {
            let s = String::from_utf16_lossy(&buf[..len as usize]);
            let trimmed = s.trim().to_string();
            if !trimmed.is_empty() {
                TEXT_PROMPT_STATE.with(|c| {
                    if let Some(st) = c.borrow_mut().as_mut() {
                        st.result = Some(trimmed);
                    }
                });
            }
        }
    }
    let _ = DestroyWindow(dlg);
}

unsafe extern "system" fn text_prompt_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_COMMAND => {
            let id = (wparam.0 & 0xFFFF) as isize;
            if id == ID_TEXT_OK {
                commit_text_prompt(hwnd);
                return LRESULT(0);
            } else if id == ID_TEXT_CANCEL {
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

// ---------------------------------------------------------------------------
// Native Win32 Annotation Editor Window (Windows 11 Snipping Tool Superset)
// ---------------------------------------------------------------------------

const TOOLBAR_H: i32 = 84;
const STATUSBAR_H: i32 = 30;

fn editor_blog_link_rect(cw: i32, ch: i32) -> RECT {
    RECT {
        left: (cw - 196).max(240),
        top: ch - STATUSBAR_H,
        right: cw - 12,
        bottom: ch,
    }
}

const PALETTE: [[u8; 4]; 6] = [
    [255, 59, 48, 255],   // Red
    [255, 214, 10, 255],  // Yellow
    [48, 209, 88, 255],   // Green
    [10, 132, 255, 255],  // Blue
    [255, 255, 255, 255], // White
    [20, 20, 24, 255],    // Black
];

#[derive(Clone, Copy)]
struct ButtonHit {
    rect: RECT,
    action: ToolbarAction,
    hint_ko: &'static str,
    hint_en: &'static str,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ToolbarAction {
    Tool(ToolKind),
    Color(usize),
    CycleSize,
    Undo,
    Redo,
    ZoomFit,
    ToggleFrame,
    Ocr,
    TableOcr,
    ScanQr,
    Pin,
    ToggleLang,
    Copy,
    Save,
}

enum DeferredEditorAction {
    Save(CapturedImage),
    Ocr(CapturedImage),
    TableOcr(CapturedImage),
    ScanQr(CapturedImage),
    Pin(CapturedImage),
    PromptText { x: i32, y: i32 },
    PromptCallout { tail_x: i32, tail_y: i32, box_x: i32, box_y: i32 },
    EditExistingText { index: usize, initial: String },
}

struct EditorState {
    base: CapturedImage,
    committed: CapturedImage,
    annotations: Vec<Annotation>,
    undo_stack: Vec<HistoryOp>,
    redo_stack: Vec<HistoryOp>,
    next_step_num: u32,
    pretty_frame: bool,
    rendered_bgra: Vec<u8>,
    rendered_w: i32,
    rendered_h: i32,

    tool: ToolKind,
    color_idx: usize,
    size_tier: usize, // 0 = thin, 1 = medium, 2 = thick

    zoom: f32,
    scroll_x: f32,
    scroll_y: f32,

    selected_idx: Option<usize>,
    select_drag: Option<SelectDragOp>,

    drawing: bool,
    draw_start: (i32, i32),
    draw_cur: (i32, i32),
    freehand_pts: Vec<(i32, i32)>,

    panning: bool,
    pan_last: (i32, i32),

    buttons: Vec<ButtonHit>,
    hover_btn: Option<usize>,
    status_toast: Option<(String, Instant)>,
    client_w: i32,
    client_h: i32,
}

impl EditorState {
    fn new(base: CapturedImage, client_w: i32, client_h: i32) -> Self {
        let rendered_bgra = base.to_bgra_top_down();
        let w = base.width as i32;
        let h = base.height as i32;
        let committed = base.clone();
        let mut s = Self {
            base,
            committed,
            annotations: Vec::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            next_step_num: 1,
            pretty_frame: false,
            rendered_bgra,
            rendered_w: w,
            rendered_h: h,
            tool: ToolKind::Rect,
            color_idx: 0,
            size_tier: 1,
            zoom: 1.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
            selected_idx: None,
            select_drag: None,
            drawing: false,
            draw_start: (0, 0),
            draw_cur: (0, 0),
            freehand_pts: Vec::new(),
            panning: false,
            pan_last: (0, 0),
            buttons: Vec::new(),
            hover_btn: None,
            status_toast: None,
            client_w,
            client_h,
        };
        s.fit_initial_zoom();
        s
    }

    fn frame_pad(&self) -> i32 {
        if self.pretty_frame {
            PRETTY_FRAME_PAD as i32
        } else {
            0
        }
    }

    fn current_blur_radius(&self) -> u32 {
        match self.size_tier {
            0 => 5,
            1 => 9,
            _ => 15,
        }
    }

    fn current_thickness(&self) -> i32 {
        match self.size_tier {
            0 => 3,
            1 => 5,
            _ => 9,
        }
    }

    fn current_font_size(&self) -> i32 {
        match self.size_tier {
            0 => 18,
            1 => 26,
            _ => 38,
        }
    }

    fn current_step_radius(&self) -> i32 {
        match self.size_tier {
            0 => 14,
            1 => 18,
            _ => 24,
        }
    }

    fn current_mosaic_block(&self) -> u32 {
        match self.size_tier {
            0 => 10,
            1 => 16,
            _ => 24,
        }
    }

    fn size_label(&self) -> &'static str {
        match self.size_tier {
            0 => tr("굵기: 소", "Size: S"),
            1 => tr("굵기: 중", "Size: M"),
            _ => tr("굵기: 대", "Size: L"),
        }
    }

    fn fit_initial_zoom(&mut self) {
        let vw = (self.client_w - 24).max(100) as f32;
        let vh = (self.client_h - TOOLBAR_H - STATUSBAR_H - 24).max(100) as f32;
        let iw = self.base.width.max(1) as f32;
        let ih = self.base.height.max(1) as f32;

        let aspect = ih / iw;
        if aspect > 1.8 {
            self.zoom = (vw / iw).clamp(0.2, 1.0);
        } else {
            self.zoom = (vw / iw).min(vh / ih).clamp(0.15, 1.0);
        }
        self.scroll_x = 0.0;
        self.scroll_y = 0.0;
        self.clamp_scroll();
    }

    fn toggle_fit_or_100(&mut self) {
        if (self.zoom - 1.0).abs() < 0.02 {
            self.fit_initial_zoom();
        } else {
            self.zoom = 1.0;
            self.clamp_scroll();
        }
    }

    fn viewport_rect(&self) -> (i32, i32, i32, i32) {
        let vx = 0;
        let vy = TOOLBAR_H;
        let vw = self.client_w.max(1);
        let vh = (self.client_h - TOOLBAR_H - STATUSBAR_H).max(1);
        (vx, vy, vw, vh)
    }

    fn image_origin_in_client(&self) -> (f32, f32) {
        let (_, vy, vw, vh) = self.viewport_rect();
        let disp_w = self.rendered_w as f32 * self.zoom;
        let disp_h = self.rendered_h as f32 * self.zoom;
        let ox = if disp_w < vw as f32 {
            (vw as f32 - disp_w) * 0.5
        } else {
            12.0 - self.scroll_x
        };
        let oy = if disp_h < vh as f32 {
            vy as f32 + (vh as f32 - disp_h) * 0.5
        } else {
            vy as f32 + 12.0 - self.scroll_y
        };
        (ox, oy)
    }

    fn clamp_scroll(&mut self) {
        let (_, _, vw, vh) = self.viewport_rect();
        let disp_w = self.rendered_w as f32 * self.zoom;
        let disp_h = self.rendered_h as f32 * self.zoom;
        let max_sx = (disp_w + 24.0 - vw as f32).max(0.0);
        let max_sy = (disp_h + 24.0 - vh as f32).max(0.0);
        self.scroll_x = self.scroll_x.clamp(0.0, max_sx);
        self.scroll_y = self.scroll_y.clamp(0.0, max_sy);
    }

    fn client_to_image(&self, cx: i32, cy: i32) -> (i32, i32) {
        let (ox, oy) = self.image_origin_in_client();
        let pad = self.frame_pad();
        let ix = ((cx as f32 - ox) / self.zoom).round() as i32 - pad;
        let iy = ((cy as f32 - oy) / self.zoom).round() as i32 - pad;
        (
            ix.clamp(0, (self.base.width as i32 - 1).max(0)),
            iy.clamp(0, (self.base.height as i32 - 1).max(0)),
        )
    }

    fn image_rect_to_client(&self, x0: i32, y0: i32, x1: i32, y1: i32) -> RECT {
        let (ox, oy) = self.image_origin_in_client();
        let pad = self.frame_pad();
        let left = (ox + (x0.min(x1) + pad) as f32 * self.zoom).round() as i32;
        let top = (oy + (y0.min(y1) + pad) as f32 * self.zoom).round() as i32;
        let right = (ox + (x0.max(x1) + pad) as f32 * self.zoom).round() as i32;
        let bottom = (oy + (y0.max(y1) + pad) as f32 * self.zoom).round() as i32;
        RECT {
            left,
            top,
            right: right.max(left + 1),
            bottom: bottom.max(top + 1),
        }
    }

    fn image_pt_to_client(&self, ix: i32, iy: i32) -> (i32, i32) {
        let (ox, oy) = self.image_origin_in_client();
        let pad = self.frame_pad();
        (
            (ox + (ix + pad) as f32 * self.zoom).round() as i32,
            (oy + (iy + pad) as f32 * self.zoom).round() as i32,
        )
    }

    fn hit_test_selected_handle(&self, cx: i32, cy: i32) -> Option<ResizeHandle> {
        let idx = self.selected_idx?;
        let ann = self.annotations.get(idx)?;
        for (handle, hx, hy) in annotation_handles(ann) {
            let (sx, sy) = self.image_pt_to_client(hx, hy);
            if (cx - sx).abs() <= 8 && (cy - sy).abs() <= 8 {
                return Some(handle);
            }
        }
        None
    }

    fn delete_selected(&mut self) {
        if let Some(idx) = self.selected_idx.take() {
            if idx < self.annotations.len() {
                let removed = self.annotations.remove(idx);
                self.undo_stack.push(HistoryOp::Erase {
                    index: idx,
                    ann: removed,
                });
                self.redo_stack.clear();
                self.rebuild_committed();
                self.rebuild_preview_buffer();
                self.set_toast(format!("선택 객체 삭제됨 (남은 주석 {}개)", self.annotations.len()));
            }
        }
    }

    fn current_preview(&self) -> Option<Annotation> {
        if !self.drawing {
            return None;
        }
        let (x0, y0) = self.draw_start;
        let (x1, y1) = self.draw_cur;
        match self.tool {
            ToolKind::Pen => {
                if self.freehand_pts.is_empty() {
                    return None;
                }
                Some(Annotation::Pen {
                    points: self.freehand_pts.clone(),
                    color: PALETTE[self.color_idx],
                    thickness: self.current_thickness(),
                })
            }
            ToolKind::Highlighter => {
                if self.freehand_pts.is_empty() {
                    return None;
                }
                Some(Annotation::Highlighter {
                    points: self.freehand_pts.clone(),
                    color: PALETTE[self.color_idx],
                    thickness: self.current_thickness(),
                })
            }
            ToolKind::Rect => {
                if (x1 - x0).abs() < 2 && (y1 - y0).abs() < 2 {
                    return None;
                }
                Some(Annotation::Rect {
                    x0,
                    y0,
                    x1,
                    y1,
                    color: PALETTE[self.color_idx],
                    thickness: self.current_thickness(),
                })
            }
            ToolKind::Ellipse => {
                if (x1 - x0).abs() < 2 && (y1 - y0).abs() < 2 {
                    return None;
                }
                Some(Annotation::Ellipse {
                    x0,
                    y0,
                    x1,
                    y1,
                    color: PALETTE[self.color_idx],
                    thickness: self.current_thickness(),
                })
            }
            ToolKind::Line => {
                if (x1 - x0).abs() < 2 && (y1 - y0).abs() < 2 {
                    return None;
                }
                Some(Annotation::Line {
                    x0,
                    y0,
                    x1,
                    y1,
                    color: PALETTE[self.color_idx],
                    thickness: self.current_thickness(),
                })
            }
            ToolKind::Arrow => {
                if (x1 - x0).abs() < 2 && (y1 - y0).abs() < 2 {
                    return None;
                }
                Some(Annotation::Arrow {
                    x0,
                    y0,
                    x1,
                    y1,
                    color: PALETTE[self.color_idx],
                    thickness: self.current_thickness(),
                })
            }
            ToolKind::Mosaic => {
                if (x1 - x0).abs() < 2 && (y1 - y0).abs() < 2 {
                    return None;
                }
                Some(Annotation::Mosaic {
                    x0,
                    y0,
                    x1,
                    y1,
                    block_size: self.current_mosaic_block(),
                })
            }
            ToolKind::Blur => {
                if (x1 - x0).abs() < 2 && (y1 - y0).abs() < 2 {
                    return None;
                }
                Some(Annotation::Blur {
                    x0,
                    y0,
                    x1,
                    y1,
                    radius: self.current_blur_radius(),
                })
            }
            ToolKind::Spotlight => {
                if (x1 - x0).abs() < 4 && (y1 - y0).abs() < 4 {
                    return None;
                }
                Some(Annotation::Spotlight { x0, y0, x1, y1 })
            }
            ToolKind::Callout => {
                if (x1 - x0).abs() < 4 && (y1 - y0).abs() < 4 {
                    return None;
                }
                Some(Annotation::Callout {
                    tail_x: x0,
                    tail_y: y0,
                    box_x: x1,
                    box_y: y1,
                    text: "말풍선...".to_string(),
                    color: PALETTE[self.color_idx],
                    font_size: self.current_font_size(),
                })
            }
            ToolKind::Select | ToolKind::Text | ToolKind::Step | ToolKind::Crop | ToolKind::Eraser => None,
        }
    }

    fn push_annotation(&mut self, ann: Annotation) {
        self.annotations.push(ann.clone());
        self.undo_stack.push(HistoryOp::Add(ann));
        self.redo_stack.clear();
        self.rebuild_committed();
        self.rebuild_preview_buffer();
    }

    fn apply_crop(&mut self, rect: RectI32) {
        let r = rect.normalized();
        if r.width() < 8 || r.height() < 8 {
            return;
        }
        let lx = r.left.clamp(0, self.base.width as i32 - 1) as u32;
        let ly = r.top.clamp(0, self.base.height as i32 - 1) as u32;
        let cw = (r.width() as u32).min(self.base.width - lx);
        let ch = (r.height() as u32).min(self.base.height - ly);
        if cw < 8 || ch < 8 {
            return;
        }

        // Bake current committed image then crop it, while preserving full pre-crop state for Undo!
        let prev_base = self.base.clone();
        let prev_annotations = self.annotations.clone();
        let prev_next_step = self.next_step_num;

        let cropped = self.committed.crop_local(lx, ly, cw, ch);
        self.base = cropped.clone();
        self.committed = cropped;
        self.annotations.clear();
        self.rendered_w = self.base.width as i32;
        self.rendered_h = self.base.height as i32;
        self.undo_stack.push(HistoryOp::Crop {
            prev_base,
            prev_annotations,
            prev_next_step,
            crop_rect: RectI32::from_xywh(lx as i32, ly as i32, cw as i32, ch as i32),
        });
        self.redo_stack.clear();
        self.fit_initial_zoom();
        self.rebuild_preview_buffer();
        self.set_toast(format!("자르기 완료 ({} × {} px)", cw, ch));
    }

    fn erase_at(&mut self, ix: i32, iy: i32) {
        if let Some(idx) = self
            .annotations
            .iter()
            .rposition(|ann| hit_test_annotation(ann, ix, iy))
        {
            let removed = self.annotations.remove(idx);
            self.undo_stack.push(HistoryOp::Erase {
                index: idx,
                ann: removed,
            });
            self.redo_stack.clear();
            self.rebuild_committed();
            self.rebuild_preview_buffer();
            self.set_toast(format!("주석 삭제됨 (남은 주석 {}개)", self.annotations.len()));
        }
    }

    fn undo(&mut self) {
        self.drawing = false;
        self.select_drag = None;
        self.freehand_pts.clear();
        let Some(op) = self.undo_stack.pop() else {
            self.set_toast("취소할 작업이 없습니다.");
            return;
        };
        match op {
            HistoryOp::Add(ann) => {
                if matches!(ann, Annotation::Step { .. }) && self.next_step_num > 1 {
                    self.next_step_num -= 1;
                }
                self.annotations.pop();
                if self.selected_idx.is_some_and(|i| i >= self.annotations.len()) {
                    self.selected_idx = None;
                }
                self.redo_stack.push(HistoryOp::Add(ann));
                self.rebuild_committed();
                self.rebuild_preview_buffer();
                self.set_toast(format!("실행취소 (주석 {}개)", self.annotations.len()));
            }
            HistoryOp::Erase { index, ann } => {
                let idx = index.min(self.annotations.len());
                self.annotations.insert(idx, ann.clone());
                self.redo_stack.push(HistoryOp::Erase { index: idx, ann });
                self.rebuild_committed();
                self.rebuild_preview_buffer();
                self.set_toast("삭제 실행취소됨");
            }
            HistoryOp::Modify {
                index,
                before,
                after,
            } => {
                if index < self.annotations.len() {
                    self.annotations[index] = before.clone();
                }
                self.redo_stack.push(HistoryOp::Modify {
                    index,
                    before,
                    after,
                });
                self.rebuild_committed();
                self.rebuild_preview_buffer();
                self.set_toast("객체 편집 실행취소됨");
            }
            HistoryOp::Crop {
                prev_base,
                prev_annotations,
                prev_next_step,
                crop_rect,
            } => {
                self.base = prev_base;
                self.annotations = prev_annotations;
                self.next_step_num = prev_next_step;
                self.selected_idx = None;
                self.rebuild_committed();
                self.fit_initial_zoom();
                self.rebuild_preview_buffer();
                self.redo_stack.push(HistoryOp::Crop {
                    prev_base: self.base.clone(),
                    prev_annotations: self.annotations.clone(),
                    prev_next_step: self.next_step_num,
                    crop_rect,
                });
                self.set_toast("자르기 실행취소됨");
            }
        }
    }

    fn redo(&mut self) {
        self.drawing = false;
        self.select_drag = None;
        self.freehand_pts.clear();
        let Some(op) = self.redo_stack.pop() else {
            self.set_toast("다시 실행할 작업이 없습니다.");
            return;
        };
        match op {
            HistoryOp::Add(ann) => {
                if matches!(ann, Annotation::Step { .. }) {
                    self.next_step_num += 1;
                }
                self.annotations.push(ann.clone());
                self.undo_stack.push(HistoryOp::Add(ann));
                self.rebuild_committed();
                self.rebuild_preview_buffer();
                self.set_toast(format!("다시실행 (주석 {}개)", self.annotations.len()));
            }
            HistoryOp::Erase { index, ann } => {
                if index < self.annotations.len() {
                    self.annotations.remove(index);
                }
                if self.selected_idx == Some(index) {
                    self.selected_idx = None;
                }
                self.undo_stack.push(HistoryOp::Erase { index, ann });
                self.rebuild_committed();
                self.rebuild_preview_buffer();
                self.set_toast("삭제 다시실행됨");
            }
            HistoryOp::Modify {
                index,
                before,
                after,
            } => {
                if index < self.annotations.len() {
                    self.annotations[index] = after.clone();
                }
                self.undo_stack.push(HistoryOp::Modify {
                    index,
                    before,
                    after,
                });
                self.rebuild_committed();
                self.rebuild_preview_buffer();
                self.set_toast("객체 편집 다시실행됨");
            }
            HistoryOp::Crop { crop_rect, .. } => {
                let prev_base = self.base.clone();
                let prev_annotations = self.annotations.clone();
                let prev_next_step = self.next_step_num;
                let cropped = self.committed.crop_local(
                    crop_rect.left.max(0) as u32,
                    crop_rect.top.max(0) as u32,
                    crop_rect.width().max(1) as u32,
                    crop_rect.height().max(1) as u32,
                );
                self.base = cropped.clone();
                self.committed = cropped;
                self.annotations.clear();
                self.selected_idx = None;
                self.undo_stack.push(HistoryOp::Crop {
                    prev_base,
                    prev_annotations,
                    prev_next_step,
                    crop_rect,
                });
                self.fit_initial_zoom();
                self.rebuild_preview_buffer();
                self.set_toast("자르기 다시실행됨");
            }
        }
    }

    fn rebuild_committed(&mut self) {
        self.committed = render_annotated(&self.base, &self.annotations, None);
    }

    fn rebuild_preview_buffer(&mut self) {
        let preview = self.current_preview();
        let img = if preview.is_some() {
            render_annotated(&self.base, &self.annotations, preview.as_ref())
        } else {
            self.committed.clone()
        };
        let framed = if self.pretty_frame {
            wrap_pretty_shadow_frame(&img)
        } else {
            img
        };
        self.rendered_w = framed.width as i32;
        self.rendered_h = framed.height as i32;
        self.rendered_bgra = framed.to_bgra_top_down();
    }

    fn final_image(&self) -> CapturedImage {
        if self.pretty_frame {
            wrap_pretty_shadow_frame(&self.committed)
        } else {
            self.committed.clone()
        }
    }

    fn set_toast(&mut self, msg: impl Into<String>) {
        self.status_toast = Some((msg.into(), Instant::now()));
    }
}

thread_local! {
    static EDITOR_STATE: RefCell<Option<EditorState>> = const { RefCell::new(None) };
}

/// Opens the interactive annotation editor & viewer window for `image`.
pub fn open_annotation_editor(image: CapturedImage) -> Result<()> {
    let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) }.max(960);
    let screen_h = unsafe { GetSystemMetrics(SM_CYSCREEN) }.max(700);
    let max_win_w = ((screen_w * 90) / 100).max(760);
    let min_win_w = 1160.min(max_win_w);
    let max_win_h = ((screen_h * 88) / 100).max(580);
    let min_win_h = 640.min(max_win_h);
    let win_w = ((image.width as i32) + 80).clamp(min_win_w, max_win_w);
    let win_h = ((image.height as i32) + TOOLBAR_H + STATUSBAR_H + 80).clamp(min_win_h, max_win_h);
    let pos_x = ((screen_w - win_w) / 2).max(0);
    let pos_y = ((screen_h - win_h) / 2).max(0);

    EDITOR_STATE.with(|cell| {
        *cell.borrow_mut() = Some(EditorState::new(image, win_w - 16, win_h - 39));
    });

    let big_icon = create_app_hicon(48).ok();
    let small_icon = create_app_hicon(16).ok();

    unsafe {
        let hinstance = GetModuleHandleW(None)?;
        let class_name = w!("ScanoutCaptureAnnotationEditor");

        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
            lpfnWndProc: Some(editor_wnd_proc),
            hInstance: hinstance.into(),
            hIcon: big_icon.unwrap_or_default(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let title_str = tr("PrismShot — 주석 편집기", "PrismShot — Annotation Studio");
        let wide_title: Vec<u16> = title_str.encode_utf16().chain(std::iter::once(0)).collect();
        let hwnd = CreateWindowExW(
            WS_EX_APPWINDOW,
            class_name,
            PCWSTR(wide_title.as_ptr()),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            pos_x,
            pos_y,
            win_w,
            win_h,
            None,
            None,
            hinstance,
            None,
        )?;

        let dark: u32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWINDOWATTRIBUTE(20),
            &dark as *const _ as *const _,
            size_of::<u32>() as u32,
        );

        if let Some(ico) = big_icon {
            let _ = SendMessageW(hwnd, WM_SETICON, WPARAM(ICON_BIG as usize), LPARAM(ico.0 as isize));
        }
        if let Some(ico) = small_icon {
            let _ = SendMessageW(
                hwnd,
                WM_SETICON,
                WPARAM(ICON_SMALL as usize),
                LPARAM(ico.0 as isize),
            );
        }

        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        EDITOR_STATE.with(|cell| {
            if let Some(s) = cell.borrow_mut().as_mut() {
                s.client_w = rc.right - rc.left;
                s.client_h = rc.bottom - rc.top;
                s.fit_initial_zoom();
            }
        });

        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(hwnd);
        let _ = InvalidateRect(hwnd, None, false);
        let _ = UpdateWindow(hwnd);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let dark: u32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWINDOWATTRIBUTE(20),
            &dark as *const _ as *const _,
            size_of::<u32>() as u32,
        );

        if let Some(ico) = big_icon {
            let _ = DestroyIcon(ico);
        }
        if let Some(ico) = small_icon {
            let _ = DestroyIcon(ico);
        }
    }

    EDITOR_STATE.with(|cell| {
        *cell.borrow_mut() = None;
    });
    Ok(())
}

#[inline]
fn lparam_xy(lparam: LPARAM) -> (i32, i32) {
    let x = (lparam.0 & 0xFFFF) as i16 as i32;
    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
    (x, y)
}

fn is_key_down(vk: i32) -> bool {
    unsafe { (GetKeyState(vk) as u16 & 0x8000) != 0 }
}

/// Resolve the real virtual key even when Korean/CJK IME wraps `WM_KEYDOWN` in `VK_PROCESSKEY (0xE5)`.
fn resolve_vk(wparam: WPARAM, lparam: LPARAM) -> u16 {
    let vk = (wparam.0 & 0xFFFF) as u16;
    if vk == VK_PROCESSKEY.0 {
        let scancode = ((lparam.0 >> 16) & 0xFF) as u32;
        if scancode != 0 {
            let mapped = unsafe { MapVirtualKeyW(scancode, MAPVK_VSC_TO_VK) };
            if mapped != 0 {
                return mapped as u16;
            }
        }
    }
    vk
}

fn handle_action(s: &mut EditorState, action: ToolbarAction) -> Option<DeferredEditorAction> {
    match action {
        ToolbarAction::Tool(t) => {
            s.tool = t;
            if t != ToolKind::Select {
                s.selected_idx = None;
            }
            if t == ToolKind::Highlighter && s.color_idx == 0 {
                s.color_idx = 1;
            }
            None
        }
        ToolbarAction::Color(idx) => {
            s.color_idx = idx.min(PALETTE.len() - 1);
            // If a vector object is currently selected, live-recolor it (undoable)!
            if let Some(sel) = s.selected_idx {
                if let Some(before) = s.annotations.get(sel).cloned() {
                    let mut after = before.clone();
                    let new_col = PALETTE[s.color_idx];
                    let changed = match &mut after {
                        Annotation::Rect { color, .. }
                        | Annotation::Ellipse { color, .. }
                        | Annotation::Line { color, .. }
                        | Annotation::Arrow { color, .. }
                        | Annotation::Pen { color, .. }
                        | Annotation::Highlighter { color, .. }
                        | Annotation::Text { color, .. }
                        | Annotation::Callout { color, .. }
                        | Annotation::Step { color, .. } => {
                            *color = new_col;
                            true
                        }
                        _ => false,
                    };
                    if changed {
                        s.annotations[sel] = after.clone();
                        s.undo_stack.push(HistoryOp::Modify {
                            index: sel,
                            before,
                            after,
                        });
                        s.redo_stack.clear();
                        s.rebuild_committed();
                        s.rebuild_preview_buffer();
                    }
                }
            }
            None
        }
        ToolbarAction::CycleSize => {
            s.size_tier = (s.size_tier + 1) % 3;
            None
        }
        ToolbarAction::Undo => {
            s.undo();
            None
        }
        ToolbarAction::Redo => {
            s.redo();
            None
        }
        ToolbarAction::ZoomFit => {
            s.toggle_fit_or_100();
            None
        }
        ToolbarAction::ToggleFrame => {
            s.pretty_frame = !s.pretty_frame;
            s.rebuild_preview_buffer();
            s.fit_initial_zoom();
            s.set_toast(if s.pretty_frame {
                tr("둥근 그림자 배경 프레임 적용됨", "Rounded shadow presentation frame ON")
            } else {
                tr("배경 프레임 해제됨", "Presentation frame OFF")
            });
            None
        }
        ToolbarAction::ToggleLang => {
            let _ = toggle_lang();
            s.set_toast(tr("한국어 UI로 전환되었습니다", "Switched to English UI"));
            None
        }
        ToolbarAction::Ocr => Some(DeferredEditorAction::Ocr(s.committed.clone())),
        ToolbarAction::TableOcr => Some(DeferredEditorAction::TableOcr(s.committed.clone())),
        ToolbarAction::ScanQr => Some(DeferredEditorAction::ScanQr(s.committed.clone())),
        ToolbarAction::Pin => Some(DeferredEditorAction::Pin(s.final_image())),
        ToolbarAction::Copy => {
            let img = s.final_image();
            match copy_image_to_clipboard(&img) {
                Ok(()) => s.set_toast(tr("클립보드에 복사되었습니다!", "Copied image to clipboard!")),
                Err(e) => s.set_toast(format!("{}: {}", tr("복사 실패", "Copy failed"), e)),
            }
            None
        }
        ToolbarAction::Save => Some(DeferredEditorAction::Save(s.final_image())),
    }
}

fn run_deferred_action(hwnd: HWND, action: DeferredEditorAction) {
    match action {
        DeferredEditorAction::Save(img) => {
            if let Some(path) = show_save_dialog(Some(hwnd)) {
                let toast = match save_image_to_path(&img, &path) {
                    Ok(()) => format!("저장 완료: {}", path.display()),
                    Err(e) => format!("저장 실패: {}", e),
                };
                EDITOR_STATE.with(|cell| {
                    if let Some(s) = cell.borrow_mut().as_mut() {
                        s.set_toast(toast);
                    }
                });
            }
        }
        DeferredEditorAction::Ocr(img) => {
            let toast = match recognize_text_from_image(&img) {
                Ok(text) if !text.trim().is_empty() => {
                    let line_cnt = text.lines().count();
                    let char_cnt = text.chars().count();
                    match copy_text_to_clipboard(&text) {
                        Ok(()) => format!("OCR 텍스트 복사 완료 ({}줄 · {}자)", line_cnt, char_cnt),
                        Err(e) => format!("OCR 클립보드 복사 실패: {}", e),
                    }
                }
                Ok(_) => "이미지에서 인식된 텍스트가 없습니다.".to_string(),
                Err(e) => format!("OCR 실패: {}", e),
            };
            EDITOR_STATE.with(|cell| {
                if let Some(s) = cell.borrow_mut().as_mut() {
                    s.set_toast(toast);
                }
            });
        }
        DeferredEditorAction::TableOcr(img) => {
            let toast = match recognize_table_tsv(&img) {
                Ok(tsv) if !tsv.trim().is_empty() => {
                    let rows = tsv.lines().count();
                    match copy_text_to_clipboard(&tsv) {
                        Ok(()) => format!("표 OCR (TSV {}행) 복사 완료 — 엑셀에 바로 붙여넣으세요!", rows),
                        Err(e) => format!("표 OCR 복사 실패: {}", e),
                    }
                }
                Ok(_) => "인식된 표/텍스트가 없습니다.".to_string(),
                Err(e) => format!("표 OCR 실패: {}", e),
            };
            EDITOR_STATE.with(|cell| {
                if let Some(s) = cell.borrow_mut().as_mut() {
                    s.set_toast(toast);
                }
            });
        }
        DeferredEditorAction::ScanQr(img) => {
            let codes = decode_codes_from_image(&img);
            let toast = if codes.is_empty() {
                "이미지에서 QR 코드나 EAN-13 바코드를 찾지 못했습니다.".to_string()
            } else {
                let first = &codes[0];
                let all_text = codes
                    .iter()
                    .map(|c| c.payload.as_str())
                    .collect::<Vec<_>>()
                    .join("\r\n");
                let _ = copy_text_to_clipboard(&all_text);

                if first.is_http_url() {
                    let msg = format!(
                        "{} 코드 감지 및 클립보드 복사 완료:\n\n{}\n\n브라우저에서 바로 여시겠습니까?",
                        first.kind, first.payload
                    );
                    let w_msg: Vec<u16> = msg.encode_utf16().chain(std::iter::once(0)).collect();
                    let w_title: Vec<u16> = "QR 코드 열기".encode_utf16().chain(std::iter::once(0)).collect();
                    let ans = unsafe {
                        MessageBoxW(
                            hwnd,
                            PCWSTR(w_msg.as_ptr()),
                            PCWSTR(w_title.as_ptr()),
                            MB_YESNO | MB_ICONINFORMATION,
                        )
                    };
                    if ans == IDYES {
                        open_http_url(&first.payload);
                    }
                } else {
                    let msg = format!(
                        "{} 감지됨 ({}개) — 클립보드에 복사 완료:\n\n{}",
                        first.kind,
                        codes.len(),
                        all_text
                    );
                    let w_msg: Vec<u16> = msg.encode_utf16().chain(std::iter::once(0)).collect();
                    let w_title: Vec<u16> = "QR / 바코드 인식 결과"
                        .encode_utf16()
                        .chain(std::iter::once(0))
                        .collect();
                    unsafe {
                        MessageBoxW(
                            hwnd,
                            PCWSTR(w_msg.as_ptr()),
                            PCWSTR(w_title.as_ptr()),
                            MB_OK | MB_ICONINFORMATION,
                        );
                    }
                }
                format!("{} 인식 및 복사 완료: {}", first.kind, first.payload)
            };
            EDITOR_STATE.with(|cell| {
                if let Some(s) = cell.borrow_mut().as_mut() {
                    s.set_toast(toast);
                }
            });
        }
        DeferredEditorAction::Pin(img) => {
            spawn_pinned_window(img);
            EDITOR_STATE.with(|cell| {
                if let Some(s) = cell.borrow_mut().as_mut() {
                    s.set_toast("화면에 고정되었습니다! (휠: 크기 · Ctrl+휠: 투명도 · 더블클릭/Esc: 닫기)");
                }
            });
        }
        DeferredEditorAction::PromptText { x, y } => {
            if let Some(text) = prompt_text_input(hwnd, "") {
                EDITOR_STATE.with(|cell| {
                    if let Some(s) = cell.borrow_mut().as_mut() {
                        let ann = Annotation::Text {
                            x,
                            y,
                            text,
                            color: PALETTE[s.color_idx],
                            font_size: s.current_font_size(),
                        };
                        s.push_annotation(ann);
                    }
                });
            }
            unsafe {
                let _ = SetFocus(hwnd);
            }
        }
        DeferredEditorAction::PromptCallout {
            tail_x,
            tail_y,
            box_x,
            box_y,
        } => {
            if let Some(text) = prompt_text_input(hwnd, "") {
                EDITOR_STATE.with(|cell| {
                    if let Some(s) = cell.borrow_mut().as_mut() {
                        let ann = Annotation::Callout {
                            tail_x,
                            tail_y,
                            box_x,
                            box_y,
                            text,
                            color: PALETTE[s.color_idx],
                            font_size: s.current_font_size(),
                        };
                        s.push_annotation(ann);
                    }
                });
            } else {
                EDITOR_STATE.with(|cell| {
                    if let Some(s) = cell.borrow_mut().as_mut() {
                        s.rebuild_preview_buffer();
                    }
                });
            }
            unsafe {
                let _ = SetFocus(hwnd);
            }
        }
        DeferredEditorAction::EditExistingText { index, initial } => {
            if let Some(new_text) = prompt_text_input(hwnd, &initial) {
                EDITOR_STATE.with(|cell| {
                    if let Some(s) = cell.borrow_mut().as_mut() {
                        if let Some(before) = s.annotations.get(index).cloned() {
                            let mut after = before.clone();
                            match &mut after {
                                Annotation::Text { text, .. } | Annotation::Callout { text, .. } => {
                                    *text = new_text;
                                }
                                _ => {}
                            }
                            s.annotations[index] = after.clone();
                            s.undo_stack.push(HistoryOp::Modify {
                                index,
                                before,
                                after,
                            });
                            s.redo_stack.clear();
                            s.rebuild_committed();
                            s.rebuild_preview_buffer();
                            s.set_toast("텍스트가 수정되었습니다.");
                        }
                    }
                });
            }
            unsafe {
                let _ = SetFocus(hwnd);
            }
        }
    }
    unsafe {
        let _ = InvalidateRect(hwnd, None, false);
        let _ = UpdateWindow(hwnd);
    }
}

unsafe extern "system" fn editor_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_SIZE => {
            let w = (lparam.0 & 0xFFFF) as i32;
            let h = ((lparam.0 >> 16) & 0xFFFF) as i32;
            EDITOR_STATE.with(|cell| {
                if let Some(s) = cell.borrow_mut().as_mut() {
                    s.client_w = w.max(1);
                    s.client_h = h.max(1);
                    s.clamp_scroll();
                }
            });
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = resolve_vk(wparam, lparam);
            let ctrl = is_key_down(VK_CONTROL.0 as i32);
            let shift = is_key_down(VK_SHIFT.0 as i32);

            if vk == VK_ESCAPE.0 {
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }

            let mut deferred: Option<DeferredEditorAction> = None;
            EDITOR_STATE.with(|cell| {
                if let Some(s) = cell.borrow_mut().as_mut() {
                    if vk == VK_DELETE.0 || vk == VK_BACK.0 {
                        s.delete_selected();
                        return;
                    }
                    match (ctrl, shift, vk) {
                        (true, false, 0x5A) => deferred = handle_action(s, ToolbarAction::Undo), // Ctrl+Z
                        (true, true, 0x5A) | (true, _, 0x59) => {
                            deferred = handle_action(s, ToolbarAction::Redo);
                        } // Ctrl+Shift+Z / Ctrl+Y
                        (true, _, 0x43) => deferred = handle_action(s, ToolbarAction::Copy), // Ctrl+C
                        (true, _, 0x53) => deferred = handle_action(s, ToolbarAction::Save), // Ctrl+S
                        (true, true, 0x4F) => deferred = handle_action(s, ToolbarAction::TableOcr), // Ctrl+Shift+O
                        (true, _, 0x51) => deferred = handle_action(s, ToolbarAction::ScanQr), // Ctrl+Q
                        (false, _, 0x56) => s.tool = ToolKind::Select,                       // V
                        (false, _, 0x52) => { s.tool = ToolKind::Rect; s.selected_idx = None; } // R
                        (false, _, 0x45) => { s.tool = ToolKind::Ellipse; s.selected_idx = None; } // E
                        (false, _, 0x4C) => { s.tool = ToolKind::Line; s.selected_idx = None; } // L
                        (false, _, 0x41) => { s.tool = ToolKind::Arrow; s.selected_idx = None; } // A
                        (false, _, 0x50) => { s.tool = ToolKind::Pen; s.selected_idx = None; } // P
                        (false, _, 0x48) => {
                            deferred = handle_action(s, ToolbarAction::Tool(ToolKind::Highlighter));
                        } // H
                        (false, _, 0x54) => { s.tool = ToolKind::Text; s.selected_idx = None; } // T
                        (false, _, 0x51) => { s.tool = ToolKind::Callout; s.selected_idx = None; } // Q
                        (false, _, 0x4E) => { s.tool = ToolKind::Step; s.selected_idx = None; } // N
                        (false, _, 0x4D) => { s.tool = ToolKind::Mosaic; s.selected_idx = None; } // M
                        (false, _, 0x42) => { s.tool = ToolKind::Blur; s.selected_idx = None; } // B
                        (false, _, 0x53) => { s.tool = ToolKind::Spotlight; s.selected_idx = None; } // S
                        (false, _, 0x43) => { s.tool = ToolKind::Crop; s.selected_idx = None; } // C
                        (false, _, 0x58) => { s.tool = ToolKind::Eraser; s.selected_idx = None; } // X
                        (false, _, 0x4F) => deferred = handle_action(s, ToolbarAction::Ocr), // O
                        (false, _, 0x31) => s.size_tier = 0,                                 // 1
                        (false, _, 0x32) => s.size_tier = 1,                                 // 2
                        (false, _, 0x33) => s.size_tier = 2,                                 // 3
                        (false, _, 0x30) => s.toggle_fit_or_100(),                           // 0
                        _ => {}
                    }
                }
            });
            if let Some(act) = deferred {
                run_deferred_action(hwnd, act);
            } else {
                let _ = InvalidateRect(hwnd, None, false);
                let _ = UpdateWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as i16) as f32 / 120.0;
            let ctrl = is_key_down(VK_CONTROL.0 as i32);
            let shift = is_key_down(VK_SHIFT.0 as i32);
            EDITOR_STATE.with(|cell| {
                if let Some(s) = cell.borrow_mut().as_mut() {
                    if ctrl {
                        let factor = if delta > 0.0 { 1.15 } else { 1.0 / 1.15 };
                        s.zoom = (s.zoom * factor).clamp(0.12, 4.0);
                    } else if shift {
                        s.scroll_x -= delta * 100.0;
                    } else {
                        s.scroll_y -= delta * 120.0;
                    }
                    s.clamp_scroll();
                }
            });
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            let (x, y) = lparam_xy(lparam);
            let mut deferred: Option<DeferredEditorAction> = None;
            EDITOR_STATE.with(|cell| {
                if let Some(s) = cell.borrow_mut().as_mut() {
                    if y >= TOOLBAR_H && y < s.client_h - STATUSBAR_H {
                        let pt = s.client_to_image(x, y);
                        if let Some(idx) = s
                            .annotations
                            .iter()
                            .rposition(|ann| hit_test_annotation(ann, pt.0, pt.1))
                        {
                            match &s.annotations[idx] {
                                Annotation::Text { text, .. } | Annotation::Callout { text, .. } => {
                                    s.selected_idx = Some(idx);
                                    deferred = Some(DeferredEditorAction::EditExistingText {
                                        index: idx,
                                        initial: text.clone(),
                                    });
                                }
                                _ => {}
                            }
                        }
                    }
                }
            });
            if let Some(act) = deferred {
                run_deferred_action(hwnd, act);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = lparam_xy(lparam);
            let mut deferred: Option<DeferredEditorAction> = None;
            let mut want_capture = false;
            EDITOR_STATE.with(|cell| {
                if let Some(s) = cell.borrow_mut().as_mut() {
                    if y < TOOLBAR_H {
                        let hit = s
                            .buttons
                            .iter()
                            .find(|b| {
                                x >= b.rect.left
                                    && x <= b.rect.right
                                    && y >= b.rect.top
                                    && y <= b.rect.bottom
                            })
                            .map(|b| b.action);
                        if let Some(action) = hit {
                            deferred = handle_action(s, action);
                        }
                    } else if y >= s.client_h - STATUSBAR_H {
                        let lr = editor_blog_link_rect(s.client_w, s.client_h);
                        if x >= lr.left && x <= lr.right && y >= lr.top && y <= lr.bottom {
                            crate::qr::open_http_url(crate::tray::BLOG_URL);
                        }
                    } else {
                        let pt = s.client_to_image(x, y);
                        match s.tool {
                            ToolKind::Select => {
                                if let Some(handle) = s.hit_test_selected_handle(x, y) {
                                    if let Some(idx) = s.selected_idx {
                                        let orig = s.annotations[idx].clone();
                                        s.select_drag = Some(SelectDragOp::Resize {
                                            index: idx,
                                            handle,
                                            orig,
                                        });
                                        want_capture = true;
                                    }
                                } else if let Some(idx) = s
                                    .annotations
                                    .iter()
                                    .rposition(|ann| hit_test_annotation(ann, pt.0, pt.1))
                                {
                                    s.selected_idx = Some(idx);
                                    let orig = s.annotations[idx].clone();
                                    s.select_drag = Some(SelectDragOp::Move {
                                        index: idx,
                                        start_img: pt,
                                        orig,
                                    });
                                    want_capture = true;
                                } else {
                                    s.selected_idx = None;
                                }
                            }
                            ToolKind::Text => {
                                deferred = Some(DeferredEditorAction::PromptText {
                                    x: pt.0,
                                    y: pt.1,
                                });
                            }
                            ToolKind::Step => {
                                let num = s.next_step_num;
                                s.next_step_num += 1;
                                let ann = Annotation::Step {
                                    x: pt.0,
                                    y: pt.1,
                                    number: num,
                                    color: PALETTE[s.color_idx],
                                    radius: s.current_step_radius(),
                                };
                                s.push_annotation(ann);
                            }
                            ToolKind::Eraser => {
                                s.erase_at(pt.0, pt.1);
                            }
                            ToolKind::Pen | ToolKind::Highlighter => {
                                s.drawing = true;
                                s.draw_start = pt;
                                s.draw_cur = pt;
                                s.freehand_pts.clear();
                                s.freehand_pts.push(pt);
                                s.rebuild_preview_buffer();
                                want_capture = true;
                            }
                            _ => {
                                s.drawing = true;
                                s.draw_start = pt;
                                s.draw_cur = pt;
                                want_capture = true;
                            }
                        }
                    }
                }
            });
            if want_capture {
                let _ = SetCapture(hwnd);
            }
            if let Some(act) = deferred {
                run_deferred_action(hwnd, act);
            } else {
                let _ = InvalidateRect(hwnd, None, false);
                let _ = UpdateWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_MBUTTONDOWN | WM_RBUTTONDOWN => {
            let (x, y) = lparam_xy(lparam);
            EDITOR_STATE.with(|cell| {
                if let Some(s) = cell.borrow_mut().as_mut() {
                    s.panning = true;
                    s.pan_last = (x, y);
                }
            });
            let _ = SetCapture(hwnd);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (x, y) = lparam_xy(lparam);
            let mut dirty = false;
            EDITOR_STATE.with(|cell| {
                if let Some(s) = cell.borrow_mut().as_mut() {
                    if let Some(op) = s.select_drag.clone() {
                        let pt = s.client_to_image(x, y);
                        match op {
                            SelectDragOp::Move {
                                index,
                                start_img,
                                mut orig,
                            } => {
                                translate_annotation(&mut orig, pt.0 - start_img.0, pt.1 - start_img.1);
                                if index < s.annotations.len() {
                                    s.annotations[index] = orig;
                                    s.rebuild_committed();
                                    s.rebuild_preview_buffer();
                                    dirty = true;
                                }
                            }
                            SelectDragOp::Resize {
                                index,
                                handle,
                                mut orig,
                            } => {
                                resize_annotation(&mut orig, handle, pt.0, pt.1);
                                if index < s.annotations.len() {
                                    s.annotations[index] = orig;
                                    s.rebuild_committed();
                                    s.rebuild_preview_buffer();
                                    dirty = true;
                                }
                            }
                        }
                    } else if s.drawing {
                        let pt = s.client_to_image(x, y);
                        s.draw_cur = pt;
                        if matches!(s.tool, ToolKind::Pen | ToolKind::Highlighter) {
                            let push = s
                                .freehand_pts
                                .last()
                                .map(|&(px, py)| (pt.0 - px).abs() + (pt.1 - py).abs() >= 2)
                                .unwrap_or(true);
                            if push {
                                s.freehand_pts.push(pt);
                            }
                            s.rebuild_preview_buffer();
                        } else if s.tool != ToolKind::Crop {
                            s.rebuild_preview_buffer();
                        }
                        dirty = true;
                    } else if s.panning {
                        let dx = x - s.pan_last.0;
                        let dy = y - s.pan_last.1;
                        s.pan_last = (x, y);
                        s.scroll_x -= dx as f32;
                        s.scroll_y -= dy as f32;
                        s.clamp_scroll();
                        dirty = true;
                    } else {
                        let on_link = y >= s.client_h - STATUSBAR_H && {
                            let lr = editor_blog_link_rect(s.client_w, s.client_h);
                            x >= lr.left && x <= lr.right && y >= lr.top && y <= lr.bottom
                        };
                        if on_link {
                            if let Ok(hand) = LoadCursorW(None, IDC_HAND) {
                                let _ = SetCursor(hand);
                            }
                        }
                        let next_hover = if y < TOOLBAR_H {
                            s.buttons.iter().position(|b| {
                                x >= b.rect.left
                                    && x <= b.rect.right
                                    && y >= b.rect.top
                                    && y <= b.rect.bottom
                            })
                        } else {
                            None
                        };
                        if s.hover_btn != next_hover {
                            s.hover_btn = next_hover;
                            dirty = true;
                        }
                    }
                }
            });
            if dirty {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = lparam_xy(lparam);
            let mut was_capturing = false;
            let mut deferred: Option<DeferredEditorAction> = None;
            EDITOR_STATE.with(|cell| {
                if let Some(s) = cell.borrow_mut().as_mut() {
                    if let Some(op) = s.select_drag.take() {
                        was_capturing = true;
                        let (idx, before) = match op {
                            SelectDragOp::Move { index, orig, .. }
                            | SelectDragOp::Resize { index, orig, .. } => (index, orig),
                        };
                        if let Some(after) = s.annotations.get(idx).cloned() {
                            s.undo_stack.push(HistoryOp::Modify {
                                index: idx,
                                before,
                                after,
                            });
                            s.redo_stack.clear();
                            s.set_toast("객체 편집 완료 (Delete: 삭제 · 더블클릭: 텍스트 수정)");
                        }
                    } else if s.drawing {
                        was_capturing = true;
                        let pt = s.client_to_image(x, y);
                        s.draw_cur = pt;
                        if s.tool == ToolKind::Crop {
                            let r = RectI32::new(s.draw_start.0, s.draw_start.1, pt.0, pt.1);
                            s.drawing = false;
                            s.apply_crop(r);
                        } else if s.tool == ToolKind::Callout {
                            let tail = s.draw_start;
                            s.drawing = false;
                            let box_pt = if (pt.0 - tail.0).abs() + (pt.1 - tail.1).abs() < 8 {
                                (tail.0 + 24, (tail.1 - 44).max(4))
                            } else {
                                pt
                            };
                            deferred = Some(DeferredEditorAction::PromptCallout {
                                tail_x: tail.0,
                                tail_y: tail.1,
                                box_x: box_pt.0,
                                box_y: box_pt.1,
                            });
                        } else {
                            if matches!(s.tool, ToolKind::Pen | ToolKind::Highlighter) {
                                s.freehand_pts.push(pt);
                            }
                            if let Some(ann) = s.current_preview() {
                                s.drawing = false;
                                s.freehand_pts.clear();
                                s.push_annotation(ann);
                            } else {
                                s.drawing = false;
                                s.freehand_pts.clear();
                                s.rebuild_preview_buffer();
                            }
                        }
                    }
                }
            });
            if was_capturing {
                let _ = ReleaseCapture();
            }
            if let Some(act) = deferred {
                run_deferred_action(hwnd, act);
            } else if was_capturing {
                let _ = InvalidateRect(hwnd, None, false);
                let _ = UpdateWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_MBUTTONUP | WM_RBUTTONUP => {
            EDITOR_STATE.with(|cell| {
                if let Some(s) = cell.borrow_mut().as_mut() {
                    s.panning = false;
                }
            });
            let _ = ReleaseCapture();
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            EDITOR_STATE.with(|cell| {
                if let Some(s) = cell.borrow_mut().as_mut() {
                    if s.drawing {
                        s.drawing = false;
                        s.freehand_pts.clear();
                        s.rebuild_preview_buffer();
                    }
                    s.select_drag = None;
                    s.panning = false;
                }
            });
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            EDITOR_STATE.with(|cell| {
                if let Some(s) = cell.borrow_mut().as_mut() {
                    paint_editor(hdc, s);
                }
            });
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        0x0318 /* WM_PRINTCLIENT */ => {
            let hdc = windows::Win32::Graphics::Gdi::HDC(wparam.0 as *mut _);
            EDITOR_STATE.with(|cell| {
                if let Some(s) = cell.borrow_mut().as_mut() {
                    paint_editor(hdc, s);
                }
            });
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn paint_editor(hdc: windows::Win32::Graphics::Gdi::HDC, s: &mut EditorState) {
    let cw = s.client_w.max(1);
    let ch = s.client_h.max(1);
    let mem_dc = CreateCompatibleDC(hdc);
    let bmp = CreateCompatibleBitmap(hdc, cw, ch);
    let old_bmp = SelectObject(mem_dc, bmp);

    // 1. Neutral Windows 11 charcoal canvas backdrop (#202020)
    let bg = CreateSolidBrush(COLORREF(0x00202020));
    let full_rc = RECT {
        left: 0,
        top: 0,
        right: cw,
        bottom: ch,
    };
    FillRect(mem_dc, &full_rc, bg);
    let _ = DeleteObject(bg);

    // 2. Render annotated image with HALFTONE high-quality scaling
    let (ox, oy) = s.image_origin_in_client();
    let disp_w = (s.rendered_w as f32 * s.zoom).round().max(1.0) as i32;
    let disp_h = (s.rendered_h as f32 * s.zoom).round().max(1.0) as i32;

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: s.rendered_w,
            biHeight: -s.rendered_h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    SetStretchBltMode(mem_dc, HALFTONE);
    StretchDIBits(
        mem_dc,
        ox.round() as i32,
        oy.round() as i32,
        disp_w,
        disp_h,
        0,
        0,
        s.rendered_w,
        s.rendered_h,
        Some(s.rendered_bgra.as_ptr() as *const _),
        &bmi,
        DIB_RGB_COLORS,
        SRCCOPY,
    );

    // 2.5. Draw editor-only visual guides (mosaic/blur guides + selection handles + crop marquee)
    draw_editor_guides(mem_dc, s, cw, ch);

    // 3. Draw 2-Row Top Toolbar (Native Windows 11 Fluent #2B2B2B + 1px #3E3E3E hairline)
    let tb_bg = CreateSolidBrush(COLORREF(0x002B2B2B));
    let tb_rc = RECT {
        left: 0,
        top: 0,
        right: cw,
        bottom: TOOLBAR_H,
    };
    FillRect(mem_dc, &tb_rc, tb_bg);
    let _ = DeleteObject(tb_bg);

    let sep_bg = CreateSolidBrush(COLORREF(0x003E3E3E));
    let sep_rc = RECT {
        left: 0,
        top: TOOLBAR_H - 1,
        right: cw,
        bottom: TOOLBAR_H,
    };
    FillRect(mem_dc, &sep_rc, sep_bg);
    let _ = DeleteObject(sep_bg);

    let font = CreateFontW(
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
    let old_font = SelectObject(mem_dc, font);
    SetBkMode(mem_dc, TRANSPARENT);

    let prev_hover = s.hover_btn;
    s.buttons.clear();
    let btn_h = 31;
    let en = is_en();

    // Row 1: All 15 Vector, Drawing, Redaction, Effect & Editing Tools (spacious & crisp)
    let row1_y = 8;
    let mut x = 10;
    let tools: [(&str, &str, ToolKind, i32, &str, &str); 15] = [
        ("선택 V", "Select", ToolKind::Select, 64, "선택 [V] · 이동·크기조절 · 더블클릭 텍스트 수정 · Delete 삭제", "Select [V] · Move/resize · double-click text · Delete"),
        ("사각 R", "Rect", ToolKind::Rect, 64, "사각형 [R]", "Rectangle [R]"),
        ("타원 E", "Oval", ToolKind::Ellipse, 64, "타원 [E]", "Ellipse [E]"),
        ("직선 L", "Line", ToolKind::Line, 64, "직선 [L]", "Line [L]"),
        ("화살표 A", "Arrow", ToolKind::Arrow, 74, "화살표 [A]", "Arrow [A]"),
        ("펜 P", "Pen", ToolKind::Pen, 56, "펜 [P]", "Pen [P]"),
        ("형광 H", "Marker", ToolKind::Highlighter, 66, "형광펜 [H] · 반투명 강조", "Highlighter [H]"),
        ("텍스트 T", "Text", ToolKind::Text, 74, "텍스트 [T] · 클릭해 입력", "Text [T] · Click to insert"),
        ("말풍선 Q", "Callout", ToolKind::Callout, 76, "말풍선 [Q] · 대상에서 드래그", "Callout [Q] · Drag from target"),
        ("번호 N", "Step", ToolKind::Step, 64, "번호 배지 [N] · 1, 2, 3...", "Step [N] · 1, 2, 3..."),
        ("모자이크 M", "Mosaic", ToolKind::Mosaic, 84, "모자이크 [M]", "Mosaic [M]"),
        ("블러 B", "Blur", ToolKind::Blur, 64, "블러 [B]", "Blur [B]"),
        ("강조 S", "Spot", ToolKind::Spotlight, 64, "스포트라이트 [S] · 주변 어둡게", "Spotlight [S] · Dim outside"),
        ("자르기 C", "Crop", ToolKind::Crop, 72, "자르기 [C] · Ctrl+Z 복구", "Crop [C] · Undo with Ctrl+Z"),
        ("지우개 X", "Erase", ToolKind::Eraser, 72, "지우개 [X] · 클릭한 주석 삭제", "Eraser [X] · Click to remove"),
    ];
    for (ko, en_lbl, kind, w, hko, hen) in tools {
        let idx = s.buttons.len();
        let rc = RECT {
            left: x,
            top: row1_y,
            right: x + w,
            bottom: row1_y + btn_h,
        };
        let label = if en { en_lbl } else { ko };
        draw_button(mem_dc, rc, label, s.tool == kind, false, true, prev_hover == Some(idx));
        s.buttons.push(ButtonHit {
            rect: rc,
            action: ToolbarAction::Tool(kind),
            hint_ko: hko,
            hint_en: hen,
        });
        x += w + 5;
    }

    // Row 2: Color Swatches + Size + History + View + Effects + OCR/QR + Pin + Lang + Copy/Save
    let row2_y = 45;
    let mut x2 = 10;

    for (idx, col) in PALETTE.iter().enumerate() {
        let rc = RECT {
            left: x2,
            top: row2_y + 4,
            right: x2 + 22,
            bottom: row2_y + 27,
        };
        let cref = COLORREF((col[0] as u32) | ((col[1] as u32) << 8) | ((col[2] as u32) << 16));
        let br = CreateSolidBrush(cref);
        let border_col = if s.color_idx == idx {
            COLORREF(0x00D47800) // Windows 11 accent #0078D4
        } else {
            COLORREF(0x00484848)
        };
        let pen = CreatePen(PS_SOLID, if s.color_idx == idx { 2 } else { 1 }, border_col);
        let old_pen = SelectObject(mem_dc, pen);
        let old_br = SelectObject(mem_dc, br);
        let _ = RoundRect(mem_dc, rc.left, rc.top, rc.right, rc.bottom, 6, 6);
        SelectObject(mem_dc, old_br);
        SelectObject(mem_dc, old_pen);
        let _ = DeleteObject(pen);
        let _ = DeleteObject(br);

        s.buttons.push(ButtonHit {
            rect: rc,
            action: ToolbarAction::Color(idx),
            hint_ko: "색상 선택 · 선택 객체 즉시 변경",
            hint_en: "Color · recolors selected object",
        });
        x2 += 26;
    }

    x2 += 8;
    let can_undo = !s.undo_stack.is_empty();
    let can_redo = !s.redo_stack.is_empty();
    let actions: [(&str, ToolbarAction, i32, bool, bool, bool, &str, &str); 12] = [
        (s.size_label(), ToolbarAction::CycleSize, 72, false, false, true, "굵기/크기 [1 · 2 · 3]", "Size [1 · 2 · 3]"),
        (tr("실행취소", "Undo"), ToolbarAction::Undo, 68, false, false, can_undo, "실행취소 [Ctrl+Z]", "Undo [Ctrl+Z]"),
        (tr("다시실행", "Redo"), ToolbarAction::Redo, 68, false, false, can_redo, "다시실행 [Ctrl+Y / Ctrl+Shift+Z]", "Redo [Ctrl+Y / Ctrl+Shift+Z]"),
        (tr("맞춤/100%", "Fit/100%"), ToolbarAction::ZoomFit, 76, false, false, true, "맞춤 / 100% [0] · Ctrl+휠 확대", "Fit / 100% [0] · Ctrl+Wheel zoom"),
        (tr("프레임", "Frame"), ToolbarAction::ToggleFrame, 64, s.pretty_frame, false, true, "그림자 배경 프레임 토글", "Toggle shadow frame"),
        ("OCR", ToolbarAction::Ocr, 56, false, false, true, "텍스트 OCR [O]", "OCR [O]"),
        (tr("표 OCR", "Table"), ToolbarAction::TableOcr, 64, false, false, true, "표 OCR (TSV) [Ctrl+Shift+O]", "Table OCR (TSV) [Ctrl+Shift+O]"),
        ("QR", ToolbarAction::ScanQr, 46, false, false, true, "QR·바코드 [Ctrl+Q]", "QR / Barcode [Ctrl+Q]"),
        (tr("화면고정", "Pin"), ToolbarAction::Pin, 72, false, false, true, "화면 고정 (휠 크기 · Ctrl+휠 투명도)", "Pin to screen"),
        (if en { "KR" } else { "EN" }, ToolbarAction::ToggleLang, 42, false, false, true, "English로 전환", "Switch to Korean"),
        (tr("복사", "Copy"), ToolbarAction::Copy, 72, false, true, true, "클립보드 복사 [Ctrl+C]", "Copy [Ctrl+C]"),
        (tr("저장", "Save"), ToolbarAction::Save, 72, false, true, true, "파일 저장 [Ctrl+S]", "Save [Ctrl+S]"),
    ];
    for (label, act, w, active, primary, enabled, hko, hen) in actions {
        let idx = s.buttons.len();
        let rc = RECT {
            left: x2,
            top: row2_y,
            right: x2 + w,
            bottom: row2_y + btn_h,
        };
        draw_button(mem_dc, rc, label, active, primary, enabled, prev_hover == Some(idx));
        s.buttons.push(ButtonHit {
            rect: rc,
            action: act,
            hint_ko: hko,
            hint_en: hen,
        });
        x2 += w + 6;
    }

    // 4. Bottom Status Bar (#2B2B2B with 1px #3E3E3E hairline + discreet blog/version link)
    let sb_bg = CreateSolidBrush(COLORREF(0x002B2B2B));
    let sb_full = RECT {
        left: 0,
        top: ch - STATUSBAR_H,
        right: cw,
        bottom: ch,
    };
    FillRect(mem_dc, &sb_full, sb_bg);
    let _ = DeleteObject(sb_bg);

    let sb_line = CreateSolidBrush(COLORREF(0x003E3E3E));
    let sb_lrc = RECT {
        left: 0,
        top: ch - STATUSBAR_H,
        right: cw,
        bottom: ch - STATUSBAR_H + 1,
    };
    FillRect(mem_dc, &sb_lrc, sb_line);
    let _ = DeleteObject(sb_line);

    let link_rc = editor_blog_link_rect(cw, ch);

    let toast_text = s.status_toast.as_ref().and_then(|(t, at)| {
        if at.elapsed() < Duration::from_secs(4) {
            Some(t.as_str())
        } else {
            None
        }
    });

    let hover_hint = s.hover_btn.and_then(|i| s.buttons.get(i)).map(|b| {
        if en { b.hint_en } else { b.hint_ko }
    });

    let hdr_tag = if s.base.hdr_tonemapped {
        tr(" · HDR→SDR", " · HDR→SDR")
    } else {
        ""
    };
    let status = if let Some(hint) = hover_hint {
        format!("  {}", hint)
    } else if let Some(toast) = toast_text {
        format!(
            "  {} × {} px{}  ·  {}%  ·  {}",
            s.base.width,
            s.base.height,
            hdr_tag,
            (s.zoom * 100.0).round() as i32,
            toast
        )
    } else if en {
        format!(
            "  {} × {} px{}  ·  {}%  ·  Wheel: Scroll  ·  Ctrl+Wheel: Zoom  ·  Esc: Close",
            s.base.width,
            s.base.height,
            hdr_tag,
            (s.zoom * 100.0).round() as i32,
        )
    } else {
        format!(
            "  {} × {} px{}  ·  {}%  ·  휠: 스크롤  ·  Ctrl+휠: 확대  ·  Esc: 닫기",
            s.base.width,
            s.base.height,
            hdr_tag,
            (s.zoom * 100.0).round() as i32,
        )
    };

    SetTextColor(
        mem_dc,
        if hover_hint.is_some() {
            COLORREF(0x00F3F3F3)
        } else {
            COLORREF(0x00B8B8B8)
        },
    );
    let mut wide: Vec<u16> = status.encode_utf16().collect();
    let mut sb_rc = RECT {
        left: 8,
        top: ch - STATUSBAR_H,
        right: link_rc.left - 8,
        bottom: ch,
    };
    DrawTextW(mem_dc, &mut wide, &mut sb_rc, DT_LEFT | DT_VCENTER | DT_SINGLELINE);

    // Discreet clickable blog/updates footer link
    SetTextColor(mem_dc, COLORREF(0x00E6A95A)); // #5AA9E6 subtle link blue
    let mut lrc = link_rc;
    let mut wl: Vec<u16> = "Daily Utility Box · v1.1.0".encode_utf16().collect();
    DrawTextW(mem_dc, &mut wl, &mut lrc, DT_RIGHT | DT_VCENTER | DT_SINGLELINE);

    SelectObject(mem_dc, old_font);
    let _ = DeleteObject(font);

    let _ = BitBlt(hdc, 0, 0, cw, ch, mem_dc, 0, 0, SRCCOPY);
    SelectObject(mem_dc, old_bmp);
    let _ = DeleteObject(bmp);
    let _ = DeleteDC(mem_dc);
    let _ = IDC_CROSS;
}

unsafe fn draw_dual_dashed_rect(
    hdc: windows::Win32::Graphics::Gdi::HDC,
    rc: RECT,
    dash_style: windows::Win32::Graphics::Gdi::PEN_STYLE,
    bright_col: COLORREF,
) {
    let old_br = SelectObject(hdc, GetStockObject(NULL_BRUSH));
    SetBkMode(hdc, TRANSPARENT);

    let dark_pen = CreatePen(PS_SOLID, 1, COLORREF(0x00141418));
    let old_pen = SelectObject(hdc, dark_pen);
    let _ = Rectangle(hdc, rc.left, rc.top, rc.right, rc.bottom);

    let bright_pen = CreatePen(dash_style, 1, bright_col);
    SelectObject(hdc, bright_pen);
    let _ = Rectangle(hdc, rc.left, rc.top, rc.right, rc.bottom);

    SelectObject(hdc, old_pen);
    SelectObject(hdc, old_br);
    let _ = DeleteObject(dark_pen);
    let _ = DeleteObject(bright_pen);
}

unsafe fn draw_editor_guides(
    hdc: windows::Win32::Graphics::Gdi::HDC,
    s: &EditorState,
    cw: i32,
    ch: i32,
) {
    let view_top = TOOLBAR_H;
    let view_bottom = (ch - STATUSBAR_H).max(view_top + 1);
    let mosaic_active = s.tool == ToolKind::Mosaic;
    let placed_col = if mosaic_active {
        COLORREF(0x00D47800)
    } else {
        COLORREF(0x008A8A8A)
    };

    // 1. Committed mosaic / blur guides
    for ann in &s.annotations {
        if let Annotation::Mosaic { x0, y0, x1, y1, .. } | Annotation::Blur { x0, y0, x1, y1, .. } = *ann {
            let rc = s.image_rect_to_client(x0, y0, x1, y1);
            if rc.right < 0 || rc.left > cw || rc.bottom < view_top || rc.top > view_bottom {
                continue;
            }
            draw_dual_dashed_rect(hdc, rc, PS_DOT, placed_col);
        }
    }

    // 1.5. Vector selection bounding box + crisp resize handles
    if let Some(sel_idx) = s.selected_idx {
        if let Some(ann) = s.annotations.get(sel_idx) {
            let (l, t, r, b) = annotation_bounds(ann);
            let rc = s.image_rect_to_client(l, t, r, b);
            draw_dual_dashed_rect(hdc, rc, PS_DASH, COLORREF(0x00D47800));

            let handle_fill = CreateSolidBrush(COLORREF(0x00FFFFFF));
            let handle_pen = CreatePen(PS_SOLID, 2, COLORREF(0x00D47800));
            let old_p = SelectObject(hdc, handle_pen);
            let old_b = SelectObject(hdc, handle_fill);
            for (_, hx, hy) in annotation_handles(ann) {
                let (sx, sy) = s.image_pt_to_client(hx, hy);
                let _ = Rectangle(hdc, sx - 5, sy - 5, sx + 5, sy + 5);
            }
            SelectObject(hdc, old_b);
            SelectObject(hdc, old_p);
            let _ = DeleteObject(handle_pen);
            let _ = DeleteObject(handle_fill);
        }
    }

    // 2. Actively dragged Mosaic / Blur / Crop preview marquee + badge
    if s.drawing && matches!(s.tool, ToolKind::Mosaic | ToolKind::Blur | ToolKind::Crop) {
        let (x0, y0) = s.draw_start;
        let (x1, y1) = s.draw_cur;
        let rc = s.image_rect_to_client(x0, y0, x1, y1);
        let col = if s.tool == ToolKind::Crop {
            COLORREF(0x00E6E6E6) // crisp neutral white-gray for Crop
        } else {
            COLORREF(0x00D47800) // Windows 11 accent #0078D4 for Mosaic/Blur
        };
        draw_dual_dashed_rect(hdc, rc, PS_DASH, col);

        let img_w = (x1 - x0).abs();
        let img_h = (y1 - y0).abs();
        let prefix = if s.tool == ToolKind::Crop {
            tr("자르기", "Crop")
        } else if s.tool == ToolKind::Blur {
            tr("블러", "Blur")
        } else {
            tr("모자이크", "Mosaic")
        };
        let label = format!("{} {} × {}", prefix, img_w, img_h);
        let badge_w = 136;
        let badge_h = 22;
        let bx = rc.left.clamp(8, (cw - badge_w - 8).max(8));
        let by = if rc.top >= view_top + badge_h + 6 {
            rc.top - badge_h - 4
        } else {
            (rc.top + 4).clamp(view_top + 4, (view_bottom - badge_h - 4).max(view_top + 4))
        };
        let mut brc = RECT {
            left: bx,
            top: by,
            right: bx + badge_w,
            bottom: by + badge_h,
        };

        let bg = CreateSolidBrush(COLORREF(0x002B2B2B));
        let pen = CreatePen(PS_SOLID, 1, COLORREF(0x003E3E3E));
        let old_pen = SelectObject(hdc, pen);
        let old_br = SelectObject(hdc, bg);
        let _ = RoundRect(hdc, brc.left, brc.top, brc.right, brc.bottom, 5, 5);
        SelectObject(hdc, old_br);
        SelectObject(hdc, old_pen);
        let _ = DeleteObject(pen);
        let _ = DeleteObject(bg);

        let font = CreateFontW(
            -12,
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
        let old_font = SelectObject(hdc, font);
        SetBkMode(hdc, TRANSPARENT);
        SetTextColor(hdc, COLORREF(0x00F6F8FC));
        let mut wide: Vec<u16> = label.encode_utf16().collect();
        DrawTextW(hdc, &mut wide, &mut brc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        SelectObject(hdc, old_font);
        let _ = DeleteObject(font);
    }
}

unsafe fn draw_button(
    hdc: windows::Win32::Graphics::Gdi::HDC,
    mut rc: RECT,
    label: &str,
    active: bool,
    primary: bool,
    enabled: bool,
    hovered: bool,
) {
    let fill = if !enabled {
        COLORREF(0x002B2B2B)
    } else if active || primary {
        if hovered {
            COLORREF(0x00D68319) // #1983D6 hover
        } else {
            COLORREF(0x00D47800) // #0078D4 Windows 11 accent blue
        }
    } else if hovered {
        COLORREF(0x003F3F3F)
    } else {
        COLORREF(0x00343434)
    };
    let border = if !enabled {
        COLORREF(0x00383838)
    } else if active || primary {
        COLORREF(0x00D9861A)
    } else if hovered {
        COLORREF(0x00525252)
    } else {
        COLORREF(0x003E3E3E)
    };
    let br = CreateSolidBrush(fill);
    let pen = CreatePen(PS_SOLID, 1, border);
    let old_pen = SelectObject(hdc, pen);
    let old_br = SelectObject(hdc, br);
    let _ = RoundRect(hdc, rc.left, rc.top, rc.right, rc.bottom, 5, 5);
    SelectObject(hdc, old_br);
    SelectObject(hdc, old_pen);
    let _ = DeleteObject(pen);
    let _ = DeleteObject(br);

    SetTextColor(
        hdc,
        if !enabled {
            COLORREF(0x006E6E6E)
        } else if active || primary || hovered {
            COLORREF(0x00FFFFFF)
        } else {
            COLORREF(0x00EAEAEA)
        },
    );
    let mut wide: Vec<u16> = label.encode_utf16().collect();
    DrawTextW(hdc, &mut wide, &mut rc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mosaic_averages_block_and_preserves_outside() {
        let mut img = CapturedImage::new_blank(32, 32, 0, 0);
        for y in 0..32 {
            for x in 0..32 {
                let px = if (x + y) % 2 == 0 {
                    [200, 100, 50, 255]
                } else {
                    [100, 200, 150, 255]
                };
                img.set_pixel(x, y, px);
            }
        }
        let ann = Annotation::Mosaic {
            x0: 8,
            y0: 8,
            x1: 24,
            y1: 24,
            block_size: 8,
        };
        let out = render_annotated(&img, &[ann], None);
        assert_eq!(out.pixel(8, 8), [150, 150, 100, 255]);
        assert_eq!(out.pixel(15, 15), [150, 150, 100, 255]);
        assert_eq!(out.pixel(0, 0), [200, 100, 50, 255]);
    }

    #[test]
    fn rect_and_arrow_render_visible_pixels() {
        let img = CapturedImage::new_blank(100, 100, 0, 0);
        let red = [255, 0, 0, 255];
        let yellow = [255, 255, 0, 255];
        let out = render_annotated(
            &img,
            &[
                Annotation::Rect {
                    x0: 10,
                    y0: 10,
                    x1: 50,
                    y1: 40,
                    color: red,
                    thickness: 3,
                },
                Annotation::Arrow {
                    x0: 20,
                    y0: 70,
                    x1: 80,
                    y1: 70,
                    color: yellow,
                    thickness: 4,
                },
            ],
            None,
        );
        assert_eq!(out.pixel(10, 10), red);
        assert_eq!(out.pixel(30, 25), [0, 0, 0, 0]);
        assert_eq!(out.pixel(50, 70), yellow);
        assert_eq!(out.pixel(79, 70), yellow);
    }

    #[test]
    fn new_tools_ellipse_pen_highlighter_step_text_and_crop_undo_work() {
        let mut base = CapturedImage::new_blank(200, 160, 0, 0);
        for px in base.rgba.chunks_exact_mut(4) {
            px.copy_from_slice(&[240, 240, 240, 255]);
        }

        let mut st = EditorState::new(base.clone(), 1000, 700);
        // Ellipse
        st.push_annotation(Annotation::Ellipse {
            x0: 10,
            y0: 10,
            x1: 70,
            y1: 50,
            color: [255, 0, 0, 255],
            thickness: 4,
        });
        assert!(st.committed.pixel(40, 10)[0] > 200);
        // Highlighter keeps background tinted yellow without turning opaque solid black
        st.push_annotation(Annotation::Highlighter {
            points: vec![(10, 80), (150, 80)],
            color: [255, 214, 10, 255],
            thickness: 5,
        });
        let hl_px = st.committed.pixel(80, 80);
        assert!(hl_px[0] > 220 && hl_px[1] > 190 && hl_px[2] < 200);
        // Step badge
        st.push_annotation(Annotation::Step {
            x: 150,
            y: 40,
            number: 1,
            color: [10, 132, 255, 255],
            radius: 16,
        });
        assert_ne!(st.committed.pixel(150, 40), [240, 240, 240, 255]);
        // Text annotation
        st.push_annotation(Annotation::Text {
            x: 20,
            y: 110,
            text: "Hello".to_string(),
            color: [20, 20, 24, 255],
            font_size: 24,
        });
        // Object eraser removes Step badge when clicking (150, 40)
        assert_eq!(st.annotations.len(), 4);
        st.erase_at(150, 40);
        assert_eq!(st.annotations.len(), 3);
        st.undo();
        assert_eq!(st.annotations.len(), 4);
        // Crop + Undo + Redo
        st.apply_crop(RectI32::new(20, 20, 120, 100));
        assert_eq!(st.base.width, 100);
        assert_eq!(st.base.height, 80);
        st.undo();
        assert_eq!(st.base.width, 200);
        assert_eq!(st.base.height, 160);
        assert_eq!(st.annotations.len(), 4);
        st.redo();
        assert_eq!(st.base.width, 100);
        assert_eq!(st.base.height, 80);
    }

    #[test]
    fn vector_reedit_blur_spotlight_callout_and_pretty_frame_work() {
        let mut base = CapturedImage::new_blank(160, 120, 0, 0);
        for y in 0..120u32 {
            for x in 0..160u32 {
                let c = if (x / 4 + y / 4) % 2 == 0 { 220 } else { 40 };
                base.set_pixel(x, y, [c, c, c, 255]);
            }
        }
        let mut st = EditorState::new(base.clone(), 1100, 700);

        // 1. Gaussian Blur smooths sharp checkerboard contrast
        st.push_annotation(Annotation::Blur {
            x0: 10,
            y0: 10,
            x1: 60,
            y1: 50,
            radius: 6,
        });
        let bpx = st.committed.pixel(35, 30);
        assert!(bpx[0] > 80 && bpx[0] < 180, "expected blurred mid-gray, got {:?}", bpx);

        // 2. Spotlight dims pixels outside [70..130, 20..80] and preserves inside brightness
        st.push_annotation(Annotation::Spotlight {
            x0: 70,
            y0: 20,
            x1: 130,
            y1: 80,
        });
        let outside_px = st.committed.pixel(2, 2); // originally 220 -> dimmed ~92
        assert!(outside_px[0] < 130, "expected dimmed outside pixel, got {:?}", outside_px);

        // 3. Callout bubble renders colored body + tail
        st.push_annotation(Annotation::Callout {
            tail_x: 100,
            tail_y: 50,
            box_x: 20,
            box_y: 70,
            text: "Tip".to_string(),
            color: [10, 132, 255, 255],
            font_size: 18,
        });
        assert_eq!(st.annotations.len(), 3);

        // 4. Vector translate & resize + Undo
        let before = st.annotations[2].clone();
        let mut moved = before.clone();
        translate_annotation(&mut moved, 15, -10);
        st.annotations[2] = moved.clone();
        st.undo_stack.push(HistoryOp::Modify {
            index: 2,
            before: before.clone(),
            after: moved,
        });
        st.rebuild_committed();
        if let Annotation::Callout { box_x, box_y, .. } = st.annotations[2] {
            assert_eq!((box_x, box_y), (35, 60));
        }
        st.undo();
        if let Annotation::Callout { box_x, box_y, .. } = st.annotations[2] {
            assert_eq!((box_x, box_y), (20, 70));
        }

        // 5. Pretty shadow frame wraps image with padding cleanly
        let framed = wrap_pretty_shadow_frame(&st.committed);
        assert_eq!(framed.width, base.width + PRETTY_FRAME_PAD * 2);
        assert_eq!(framed.height, base.height + PRETTY_FRAME_PAD * 2);
    }

    #[test]
    fn short_and_boundary_arrows_never_panic() {
        let img = CapturedImage::new_blank(64, 64, 0, 0);
        let red = [255, 40, 40, 255];
        for len in 0..=40 {
            for &thickness in &[1, 3, 5, 9] {
                let out = render_annotated(
                    &img,
                    &[
                        Annotation::Arrow {
                            x0: 10,
                            y0: 10,
                            x1: 10 + len,
                            y1: 10,
                            color: red,
                            thickness,
                        },
                        Annotation::Arrow {
                            x0: 0,
                            y0: 0,
                            x1: len,
                            y1: len,
                            color: red,
                            thickness,
                        },
                        Annotation::Arrow {
                            x0: 63,
                            y0: 63,
                            x1: 63 - len,
                            y1: 63 - len / 2,
                            color: red,
                            thickness,
                        },
                    ],
                    None,
                );
                if len >= 4 {
                    assert_eq!(out.pixel(10 + len as u32 - 1, 10), red);
                }
            }
        }
    }

    #[test]
    fn live_editor_draw_undo_redo_buttons_and_ime_scancode() {
        use windows::Win32::Graphics::Gdi::{GetDC, GetDIBits, ReleaseDC};
        use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, PostMessageW};

        assert_eq!(
            resolve_vk(WPARAM(VK_PROCESSKEY.0 as usize), LPARAM((0x2C << 16) as isize)),
            0x5A
        );
        assert_eq!(
            resolve_vk(WPARAM(VK_PROCESSKEY.0 as usize), LPARAM((0x15 << 16) as isize)),
            0x59
        );

        let mut base = CapturedImage::new_blank(400, 300, 0, 0);
        for px in base.rgba.chunks_exact_mut(4) {
            px.copy_from_slice(&[240, 240, 240, 255]);
        }

        let make_lp = |x: i32, y: i32| -> LPARAM {
            LPARAM((((y as i16 as u16 as usize) << 16) | (x as i16 as u16 as usize)) as isize)
        };

        let count_red_pixels = |hwnd: HWND| -> usize {
            unsafe {
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let w = (rc.right - rc.left).max(1);
                let h = (rc.bottom - rc.top).max(1);
                let sdc = GetDC(None);
                let mdc = CreateCompatibleDC(sdc);
                let bmp = CreateCompatibleBitmap(sdc, w, h);
                let old = SelectObject(mdc, bmp);
                let _ = SendMessageW(hwnd, 0x0318, WPARAM(mdc.0 as usize), LPARAM(0x04));
                let mut bmi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: w,
                        biHeight: -h,
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB.0,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut px = vec![0u8; (w as usize) * (h as usize) * 4];
                let _ = GetDIBits(
                    mdc,
                    bmp,
                    0,
                    h as u32,
                    Some(px.as_mut_ptr() as *mut _),
                    &mut bmi,
                    DIB_RGB_COLORS,
                );
                SelectObject(mdc, old);
                let _ = DeleteObject(bmp);
                let _ = DeleteDC(mdc);
                let _ = ReleaseDC(None, sdc);

                let mut red_cnt = 0usize;
                for y in (TOOLBAR_H as usize)..((h - STATUSBAR_H).max(TOOLBAR_H) as usize) {
                    let row = y * (w as usize) * 4;
                    for x in 0..(w as usize) {
                        let i = row + x * 4;
                        if px[i + 2] > 220 && px[i + 1] < 90 && px[i] < 90 {
                            red_cnt += 1;
                        }
                    }
                }
                red_cnt
            }
        };

        let driver = std::thread::spawn(move || {
            let start = Instant::now();
            let hwnd = loop {
                if let Ok(h) = unsafe {
                    FindWindowExW(
                        HWND::default(),
                        HWND::default(),
                        w!("ScanoutCaptureAnnotationEditor"),
                        PCWSTR::null(),
                    )
                } {
                    if !h.is_invalid() {
                        break h;
                    }
                }
                assert!(start.elapsed() < Duration::from_secs(4));
                std::thread::sleep(Duration::from_millis(30));
            };
            std::thread::sleep(Duration::from_millis(120));

            let red_initial = count_red_pixels(hwnd);

            // Draw red rect in canvas
            unsafe {
                let _ = PostMessageW(hwnd, WM_LBUTTONDOWN, WPARAM(1), make_lp(380, 220));
                std::thread::sleep(Duration::from_millis(40));
                let _ = PostMessageW(hwnd, WM_MOUSEMOVE, WPARAM(1), make_lp(580, 360));
                std::thread::sleep(Duration::from_millis(40));
                let _ = PostMessageW(hwnd, WM_LBUTTONUP, WPARAM(0), make_lp(580, 360));
            }
            std::thread::sleep(Duration::from_millis(80));
            let red_after_draw = count_red_pixels(hwnd);

            // Row 2 Undo button: x = 10 + 6*26 + 8 + 72 + 6 = 252..320, y = 43..73 -> center (285, 58)
            unsafe {
                let _ = PostMessageW(hwnd, WM_LBUTTONDOWN, WPARAM(1), make_lp(285, 58));
                std::thread::sleep(Duration::from_millis(40));
                let _ = PostMessageW(hwnd, WM_LBUTTONUP, WPARAM(0), make_lp(285, 58));
            }
            std::thread::sleep(Duration::from_millis(80));
            let red_after_undo = count_red_pixels(hwnd);

            // Row 2 Redo button: x = 326..394, y = 43..73 -> center (360, 58)
            unsafe {
                let _ = PostMessageW(hwnd, WM_LBUTTONDOWN, WPARAM(1), make_lp(360, 58));
                std::thread::sleep(Duration::from_millis(40));
                let _ = PostMessageW(hwnd, WM_LBUTTONUP, WPARAM(0), make_lp(360, 58));
            }
            std::thread::sleep(Duration::from_millis(80));
            let red_after_redo = count_red_pixels(hwnd);

            unsafe {
                let _ = PostMessageW(hwnd, WM_KEYDOWN, WPARAM(VK_ESCAPE.0 as usize), LPARAM(0));
            }

            (red_initial, red_after_draw, red_after_undo, red_after_redo)
        });

        open_annotation_editor(base).unwrap();
        let (r0, r_draw, r_undo, r_redo) = driver.join().unwrap();
        assert_eq!(r0, 0);
        assert!(r_draw > 500, "Expected red rectangle after draw, got {}", r_draw);
        assert_eq!(r_undo, 0, "Undo button MUST remove drawn rectangle, got {}", r_undo);
        assert_eq!(r_redo, r_draw, "Redo button MUST restore drawn rectangle, got {}", r_redo);
    }
}
