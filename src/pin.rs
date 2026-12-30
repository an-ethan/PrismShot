//! Always-on-top floating "Pin to Screen" reference window (Snipaste-style).
//!
//! Each pinned capture runs on its own lightweight UI thread so multiple reference images
//! can stay pinned simultaneously while continuing normal work.
//!
//! Controls:
//! - Left drag: move anywhere
//! - Mouse wheel: scale (25% .. 300%)
//! - Ctrl + Mouse wheel: adjust opacity (25% .. 100%)
//! - Ctrl + C: copy pinned image to clipboard
//! - Esc / Double-click / Right-click: close pinned window

use std::cell::RefCell;
use std::mem::size_of;
use std::thread;

use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreatePen, DeleteDC,
    DeleteObject, EndPaint, GetStockObject, InvalidateRect, Rectangle, SelectObject,
    SetStretchBltMode, StretchDIBits, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
    HALFTONE, NULL_BRUSH, PAINTSTRUCT, PS_SOLID, SRCCOPY,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, VK_CONTROL, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW,
    GetSystemMetrics, GetWindowRect, LoadCursorW, PostQuitMessage, RegisterClassW,
    SetLayeredWindowAttributes, SetWindowPos, ShowWindow, TranslateMessage, CS_DBLCLKS,
    CS_HREDRAW, CS_VREDRAW, HWND_TOPMOST, IDC_SIZEALL, LWA_ALPHA, MSG, SM_CXSCREEN, SM_CYSCREEN,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_SHOW, WM_CAPTURECHANGED, WM_CLOSE,
    WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_RBUTTONUP, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
};

use crate::export::copy_image_to_clipboard;
use crate::types::CapturedImage;

struct PinState {
    img: CapturedImage,
    bgra: Vec<u8>,
    scale: f32,
    alpha: u8,
    dragging: bool,
    drag_cursor_start: POINT,
    drag_win_start: POINT,
}

thread_local! {
    static PIN_STATE: RefCell<Option<PinState>> = const { RefCell::new(None) };
}

/// Spawns a floating, always-on-top pinned image window on its own dedicated UI thread.
pub fn spawn_pinned_window(img: CapturedImage) {
    thread::spawn(move || {
        let _ = run_pin_window(img);
    });
}

fn run_pin_window(img: CapturedImage) -> anyhow::Result<()> {
    let bgra = img.to_bgra_top_down();
    let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) }.max(800);
    let screen_h = unsafe { GetSystemMetrics(SM_CYSCREEN) }.max(600);

    let max_w = (screen_w * 75) / 100;
    let max_h = (screen_h * 75) / 100;
    let init_scale = (max_w as f32 / img.width.max(1) as f32)
        .min(max_h as f32 / img.height.max(1) as f32)
        .min(1.0)
        .max(0.25);

    let win_w = ((img.width as f32 * init_scale).round() as i32).max(60);
    let win_h = ((img.height as f32 * init_scale).round() as i32).max(60);
    let pos_x = ((screen_w - win_w) / 2).max(24);
    let pos_y = ((screen_h - win_h) / 2).max(24);

    PIN_STATE.with(|cell| {
        *cell.borrow_mut() = Some(PinState {
            img,
            bgra,
            scale: init_scale,
            alpha: 255,
            dragging: false,
            drag_cursor_start: POINT::default(),
            drag_win_start: POINT::default(),
        });
    });

    unsafe {
        let hinstance = GetModuleHandleW(None)?;
        let class_name = w!("ScanoutCapturePinnedImage");

        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
            lpfnWndProc: Some(pin_wnd_proc),
            hInstance: hinstance.into(),
            hCursor: LoadCursorW(None, IDC_SIZEALL)?,
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
            class_name,
            w!("Pinned Capture"),
            WS_POPUP | WS_VISIBLE,
            pos_x,
            pos_y,
            win_w,
            win_h,
            None,
            None,
            hinstance,
            None,
        )?;

        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
        let round_pref = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &round_pref as *const _ as *const _,
            size_of::<u32>() as u32,
        );
        let border_col: u32 = 0x004A4A4A; // Calm neutral hairline border
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &border_col as *const _ as *const _,
            size_of::<u32>() as u32,
        );

        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = InvalidateRect(hwnd, None, false);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    PIN_STATE.with(|cell| {
        *cell.borrow_mut() = None;
    });
    Ok(())
}

unsafe extern "system" fn pin_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_LBUTTONDBLCLK | WM_RBUTTONUP => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = (wparam.0 & 0xFFFF) as u16;
            let ctrl = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
            if vk == VK_ESCAPE.0 {
                let _ = DestroyWindow(hwnd);
            } else if ctrl && vk == 0x43 {
                // Ctrl+C copies pinned image
                PIN_STATE.with(|cell| {
                    if let Some(s) = cell.borrow().as_ref() {
                        let _ = copy_image_to_clipboard(&s.img);
                    }
                });
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let mut cur = POINT::default();
            let mut wr = RECT::default();
            let _ = GetCursorPos(&mut cur);
            let _ = GetWindowRect(hwnd, &mut wr);
            PIN_STATE.with(|cell| {
                if let Some(s) = cell.borrow_mut().as_mut() {
                    s.dragging = true;
                    s.drag_cursor_start = cur;
                    s.drag_win_start = POINT {
                        x: wr.left,
                        y: wr.top,
                    };
                }
            });
            let _ = SetCapture(hwnd);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let move_to = PIN_STATE.with(|cell| {
                let borrow = cell.borrow();
                let s = borrow.as_ref()?;
                if !s.dragging {
                    return None;
                }
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                Some((
                    s.drag_win_start.x + (pt.x - s.drag_cursor_start.x),
                    s.drag_win_start.y + (pt.y - s.drag_cursor_start.y),
                ))
            });
            if let Some((nx, ny)) = move_to {
                let _ = SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    nx,
                    ny,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let was = PIN_STATE.with(|cell| {
                if let Some(s) = cell.borrow_mut().as_mut() {
                    let d = s.dragging;
                    s.dragging = false;
                    d
                } else {
                    false
                }
            });
            if was {
                let _ = ReleaseCapture();
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            PIN_STATE.with(|cell| {
                if let Some(s) = cell.borrow_mut().as_mut() {
                    s.dragging = false;
                }
            });
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as i16) as f32 / 120.0;
            let ctrl = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
            if ctrl {
                let new_alpha = PIN_STATE.with(|cell| {
                    let mut borrow = cell.borrow_mut();
                    let s = borrow.as_mut()?;
                    let next = (s.alpha as i32 + (delta * 20.0).round() as i32).clamp(64, 255) as u8;
                    s.alpha = next;
                    Some(next)
                });
                if let Some(a) = new_alpha {
                    let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), a, LWA_ALPHA);
                }
            } else {
                let resize = PIN_STATE.with(|cell| {
                    let mut borrow = cell.borrow_mut();
                    let s = borrow.as_mut()?;
                    let factor = if delta > 0.0 { 1.1 } else { 1.0 / 1.1 };
                    s.scale = (s.scale * factor).clamp(0.2, 3.0);
                    let w = ((s.img.width as f32 * s.scale).round() as i32).max(48);
                    let h = ((s.img.height as f32 * s.scale).round() as i32).max(48);
                    Some((w, h))
                });
                if let Some((nw, nh)) = resize {
                    let _ = SetWindowPos(
                        hwnd,
                        HWND_TOPMOST,
                        0,
                        0,
                        nw,
                        nh,
                        SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut wr = RECT::default();
            let _ = GetWindowRect(hwnd, &mut wr);
            let cw = (wr.right - wr.left).max(1);
            let ch = (wr.bottom - wr.top).max(1);

            PIN_STATE.with(|cell| {
                if let Some(s) = cell.borrow().as_ref() {
                    let mem_dc = CreateCompatibleDC(hdc);
                    let bmp = CreateCompatibleBitmap(hdc, cw, ch);
                    let old_bmp = SelectObject(mem_dc, bmp);

                    let bmi = BITMAPINFO {
                        bmiHeader: BITMAPINFOHEADER {
                            biSize: size_of::<BITMAPINFOHEADER>() as u32,
                            biWidth: s.img.width as i32,
                            biHeight: -(s.img.height as i32),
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
                        0,
                        0,
                        cw,
                        ch,
                        0,
                        0,
                        s.img.width as i32,
                        s.img.height as i32,
                        Some(s.bgra.as_ptr() as *const _),
                        &bmi,
                        DIB_RGB_COLORS,
                        SRCCOPY,
                    );

                    // Crisp 1px neutral border around pinned capture
                    let pen = CreatePen(PS_SOLID, 1, COLORREF(0x003E3E3E));
                    let old_pen = SelectObject(mem_dc, pen);
                    let old_br = SelectObject(mem_dc, GetStockObject(NULL_BRUSH));
                    let _ = Rectangle(mem_dc, 0, 0, cw, ch);
                    SelectObject(mem_dc, old_br);
                    SelectObject(mem_dc, old_pen);
                    let _ = DeleteObject(pen);

                    let _ = BitBlt(hdc, 0, 0, cw, ch, mem_dc, 0, 0, SRCCOPY);
                    SelectObject(mem_dc, old_bmp);
                    let _ = DeleteObject(bmp);
                    let _ = DeleteDC(mem_dc);
                }
            });
            let _ = EndPaint(hwnd, &ps);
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
