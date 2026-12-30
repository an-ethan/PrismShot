//! Capture History Ring Buffer + Visual Thumbnail Gallery Window + Windows Startup Registry Toggle.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::mem::size_of;

use anyhow::Result;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWINDOWATTRIBUTE};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
    CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect,
    InvalidateRect, RoundRect, SelectObject, SetBkMode, SetStretchBltMode, SetTextColor,
    StretchDIBits, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, DT_CENTER, DT_LEFT,
    DT_RIGHT, DT_SINGLELINE, DT_VCENTER, HALFTONE, PAINTSTRUCT, PS_SOLID, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ,
};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyWindow, DispatchMessageW, GetClientRect,
    GetMessageW, GetSystemMetrics, LoadCursorW, PostQuitMessage, RegisterClassW, SendMessageW,
    SetCursor, SetForegroundWindow, ShowWindow, TranslateMessage, CS_HREDRAW, CS_VREDRAW,
    ICON_BIG, ICON_SMALL, IDC_ARROW, IDC_HAND, MSG, SM_CXSCREEN, SM_CYSCREEN, SW_SHOW, WM_CLOSE,
    WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT,
    WM_SETICON, WM_SIZE, WNDCLASSW, WS_EX_APPWINDOW, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};

use crate::export::copy_image_to_clipboard;
use crate::i18n::{is_en, tr};
use crate::icon::create_app_hicon;
use crate::pin::spawn_pinned_window;
use crate::types::CapturedImage;

const STARTUP_REG_PATH: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const STARTUP_VAL_NAME: PCWSTR = w!("PrismShot");
const LEGACY_STARTUP_VAL_NAME: PCWSTR = w!("ScanoutCapture");

/// Check whether `PrismShot` is registered in HKCU Run for Windows startup.
pub fn is_startup_enabled() -> bool {
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, STARTUP_REG_PATH, 0, KEY_READ, &mut hkey).is_err() {
            return false;
        }
        let mut size = 0u32;
        let exists = RegQueryValueExW(hkey, STARTUP_VAL_NAME, None, None, None, Some(&mut size)).is_ok()
            && size > 0;
        let _ = RegCloseKey(hkey);
        exists
    }
}

/// Enable or disable auto-start on Windows login (HKCU Run registry key, no admin required).
pub fn set_startup_enabled(enable: bool) -> Result<()> {
    unsafe {
        let mut hkey = HKEY::default();
        RegOpenKeyExW(HKEY_CURRENT_USER, STARTUP_REG_PATH, 0, KEY_WRITE, &mut hkey)
            .ok()
            .map_err(|e| anyhow::anyhow!("레지스트리 열기 실패: {}", e))?;

        let res = if enable {
            let _ = RegDeleteValueW(hkey, LEGACY_STARTUP_VAL_NAME);
            let exe = std::env::current_exe()?;
            let cmd = format!("\"{}\"", exe.display());
            let wide: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
            let bytes = std::slice::from_raw_parts(
                wide.as_ptr() as *const u8,
                wide.len() * size_of::<u16>(),
            );
            RegSetValueExW(hkey, STARTUP_VAL_NAME, 0, REG_SZ, Some(bytes))
                .ok()
                .map_err(|e| anyhow::anyhow!("시작 프로그램 등록 실패: {}", e))
        } else {
            let _ = RegDeleteValueW(hkey, STARTUP_VAL_NAME);
            let _ = RegDeleteValueW(hkey, LEGACY_STARTUP_VAL_NAME);
            Ok(())
        };
        let _ = RegCloseKey(hkey);
        res
    }
}

// ---------------------------------------------------------------------------
// Capture History Ring Buffer
// ---------------------------------------------------------------------------

const MAX_HISTORY: usize = 20;
const THUMB_MAX_W: u32 = 200;
const THUMB_MAX_H: u32 = 120;

#[derive(Clone)]
pub struct HistoryEntry {
    pub label: String,
    pub timestamp: String,
    pub image: CapturedImage,
    pub thumb_bgra: Vec<u8>,
    pub thumb_w: i32,
    pub thumb_h: i32,
}

pub struct CaptureHistory {
    entries: VecDeque<HistoryEntry>,
}

impl CaptureHistory {
    pub fn new() -> Self {
        Self {
            entries: VecDeque::with_capacity(MAX_HISTORY),
        }
    }

    pub fn push(&mut self, label: &str, image: CapturedImage) {
        let st = unsafe { GetLocalTime() };
        let timestamp = format!("{:02}:{:02}:{:02}", st.wHour, st.wMinute, st.wSecond);
        let (thumb_bgra, thumb_w, thumb_h) = build_thumbnail_bgra(&image, THUMB_MAX_W, THUMB_MAX_H);
        if self.entries.len() >= MAX_HISTORY {
            self.entries.pop_back();
        }
        self.entries.push_front(HistoryEntry {
            label: label.to_string(),
            timestamp,
            image,
            thumb_bgra,
            thumb_w,
            thumb_h,
        });
    }

    pub fn snapshot(&self) -> Vec<HistoryEntry> {
        self.entries.iter().cloned().collect()
    }

    pub fn latest(&self) -> Option<CapturedImage> {
        self.entries.front().map(|e| e.image.clone())
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

fn build_thumbnail_bgra(img: &CapturedImage, max_w: u32, max_h: u32) -> (Vec<u8>, i32, i32) {
    if img.width == 0 || img.height == 0 {
        return (vec![0u8; 4], 1, 1);
    }
    let scale = (max_w as f32 / img.width as f32)
        .min(max_h as f32 / img.height as f32)
        .min(1.0);
    let tw = ((img.width as f32 * scale).round() as u32).max(1);
    let th = ((img.height as f32 * scale).round() as u32).max(1);
    let mut bgra = vec![0u8; (tw as usize) * (th as usize) * 4];
    for y in 0..th {
        let sy = ((y as u64) * (img.height as u64) / (th as u64)).min(img.height as u64 - 1) as u32;
        for x in 0..tw {
            let sx = ((x as u64) * (img.width as u64) / (tw as u64)).min(img.width as u64 - 1) as u32;
            let px = img.pixel(sx, sy);
            let i = ((y * tw + x) * 4) as usize;
            bgra[i] = px[2];
            bgra[i + 1] = px[1];
            bgra[i + 2] = px[0];
            bgra[i + 3] = 255;
        }
    }
    (bgra, tw as i32, th as i32)
}

// ---------------------------------------------------------------------------
// Visual History Gallery Window
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum GalleryCardAction {
    Edit(usize),
    Copy(usize),
    Pin(usize),
    OpenBlog,
}

fn gallery_blog_link_rect(cw: i32, ch: i32) -> RECT {
    RECT {
        left: (cw - 210).max(200),
        top: ch - 28,
        right: cw - 12,
        bottom: ch,
    }
}

struct GalleryHit {
    rect: RECT,
    action: GalleryCardAction,
}

struct GalleryState {
    entries: Vec<HistoryEntry>,
    scroll_y: i32,
    client_w: i32,
    client_h: i32,
    hits: Vec<GalleryHit>,
    status: String,
    chosen_to_edit: Option<CapturedImage>,
}

thread_local! {
    static GALLERY_STATE: RefCell<Option<GalleryState>> = const { RefCell::new(None) };
}

/// Opens the interactive capture history gallery. Returns `Some(img)` if the user chooses to edit one.
pub fn open_history_gallery(entries: Vec<HistoryEntry>) -> Result<Option<CapturedImage>> {
    let win_w = 780;
    let win_h = 560;
    let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) }.max(800);
    let screen_h = unsafe { GetSystemMetrics(SM_CYSCREEN) }.max(600);
    let pos_x = ((screen_w - win_w) / 2).max(0);
    let pos_y = ((screen_h - win_h) / 2).max(0);

    let count = entries.len();
    GALLERY_STATE.with(|c| {
        *c.borrow_mut() = Some(GalleryState {
            entries,
            scroll_y: 0,
            client_w: win_w - 16,
            client_h: win_h - 39,
            hits: Vec::new(),
            status: if is_en() {
                format!("Recent captures ({}) · Click thumbnail to edit · Esc to close", count)
            } else {
                format!("최근 캡쳐 {}개 · 썸네일 클릭: 편집 · Esc: 닫기", count)
            },
            chosen_to_edit: None,
        });
    });

    let big_icon = create_app_hicon(48).ok();
    let small_icon = create_app_hicon(16).ok();

    unsafe {
        let hinstance = GetModuleHandleW(None)?;
        let class_name = w!("ScanoutCaptureHistoryGallery");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(gallery_wnd_proc),
            hInstance: hinstance.into(),
            hIcon: big_icon.unwrap_or_default(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let title_str = tr("PrismShot — 최근 캡쳐 히스토리", "PrismShot — Capture History");
        let wide_t: Vec<u16> = title_str.encode_utf16().chain(std::iter::once(0)).collect();
        let hwnd = CreateWindowExW(
            WS_EX_APPWINDOW,
            class_name,
            PCWSTR(wide_t.as_ptr()),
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
            let _ = SendMessageW(hwnd, WM_SETICON, WPARAM(ICON_SMALL as usize), LPARAM(ico.0 as isize));
        }

        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        GALLERY_STATE.with(|c| {
            if let Some(s) = c.borrow_mut().as_mut() {
                s.client_w = (rc.right - rc.left).max(1);
                s.client_h = (rc.bottom - rc.top).max(1);
            }
        });

        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = InvalidateRect(hwnd, None, false);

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

    Ok(GALLERY_STATE.with(|c| c.borrow_mut().take().and_then(|s| s.chosen_to_edit)))
}

unsafe extern "system" fn gallery_wnd_proc(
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
            GALLERY_STATE.with(|c| {
                if let Some(s) = c.borrow_mut().as_mut() {
                    s.client_w = w.max(1);
                    s.client_h = h.max(1);
                }
            });
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if (wparam.0 & 0xFFFF) as u16 == VK_ESCAPE.0 {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as i16) as i32;
            GALLERY_STATE.with(|c| {
                if let Some(s) = c.borrow_mut().as_mut() {
                    s.scroll_y = (s.scroll_y - delta / 2).max(0);
                }
            });
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let on_link = GALLERY_STATE.with(|c| {
                c.borrow().as_ref().is_some_and(|s| {
                    let lr = gallery_blog_link_rect(s.client_w, s.client_h);
                    x >= lr.left && x <= lr.right && y >= lr.top && y <= lr.bottom
                })
            });
            if on_link {
                if let Ok(hand) = LoadCursorW(None, IDC_HAND) {
                    let _ = SetCursor(hand);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut close_now = false;
            GALLERY_STATE.with(|c| {
                if let Some(s) = c.borrow_mut().as_mut() {
                    let hit = s
                        .hits
                        .iter()
                        .find(|h| {
                            x >= h.rect.left
                                && x <= h.rect.right
                                && y >= h.rect.top
                                && y <= h.rect.bottom
                        })
                        .map(|h| h.action);
                    if let Some(act) = hit {
                        match act {
                            GalleryCardAction::Edit(idx) => {
                                if let Some(e) = s.entries.get(idx) {
                                    s.chosen_to_edit = Some(e.image.clone());
                                    close_now = true;
                                }
                            }
                            GalleryCardAction::Copy(idx) => {
                                if let Some(e) = s.entries.get(idx) {
                                    match copy_image_to_clipboard(&e.image) {
                                        Ok(()) => {
                                            s.status = if is_en() {
                                                format!(
                                                    "Copied [{}] {} ({}×{})",
                                                    e.timestamp, e.label, e.image.width, e.image.height
                                                )
                                            } else {
                                                format!(
                                                    "복사됨: [{}] {} ({}×{})",
                                                    e.timestamp, e.label, e.image.width, e.image.height
                                                )
                                            };
                                        }
                                        Err(err) => {
                                            s.status = format!("{}: {}", tr("복사 실패", "Copy failed"), err)
                                        }
                                    }
                                }
                            }
                            GalleryCardAction::Pin(idx) => {
                                if let Some(e) = s.entries.get(idx) {
                                    spawn_pinned_window(e.image.clone());
                                    s.status = if is_en() {
                                        format!("Pinned [{}] {}", e.timestamp, e.label)
                                    } else {
                                        format!("화면 고정됨: [{}] {}", e.timestamp, e.label)
                                    };
                                }
                            }
                            GalleryCardAction::OpenBlog => {
                                crate::qr::open_http_url(crate::tray::BLOG_URL);
                            }
                        }
                    }
                }
            });
            if close_now {
                let _ = DestroyWindow(hwnd);
            } else {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            GALLERY_STATE.with(|c| {
                if let Some(s) = c.borrow_mut().as_mut() {
                    paint_gallery(hdc, s);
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

unsafe fn paint_gallery(hdc: windows::Win32::Graphics::Gdi::HDC, s: &mut GalleryState) {
    let cw = s.client_w.max(1);
    let ch = s.client_h.max(1);
    let mem_dc = CreateCompatibleDC(hdc);
    let bmp = CreateCompatibleBitmap(hdc, cw, ch);
    let old_bmp = SelectObject(mem_dc, bmp);

    let full = RECT {
        left: 0,
        top: 0,
        right: cw,
        bottom: ch,
    };
    let bg = CreateSolidBrush(COLORREF(0x00202020)); // Native Win11 #202020
    FillRect(mem_dc, &full, bg);
    let _ = DeleteObject(bg);

    let font = CreateFontW(
        -12,
        0,
        0,
        0,
        500,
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
    SetBkMode(mem_dc, TRANSPARENT);

    s.hits.clear();

    if s.entries.is_empty() {
        SetTextColor(mem_dc, COLORREF(0x009E9E9E));
        let mut rc = full;
        let mut w_empty: Vec<u16> = tr(
            "아직 캡쳐 기록이 없습니다.",
            "No recent captures yet.",
        )
        .encode_utf16()
        .collect();
        DrawTextW(mem_dc, &mut w_empty, &mut rc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
    } else {
        let card_w = 232;
        let card_h = 192;
        let gap = 16;
        let cols = ((cw - gap) / (card_w + gap)).max(1);
        let rows = ((s.entries.len() as i32) + cols - 1) / cols;
        let total_h = rows * (card_h + gap) + gap + 36;
        let max_scroll = (total_h - ch).max(0);
        s.scroll_y = s.scroll_y.clamp(0, max_scroll);

        let start_x = ((cw - (cols * card_w + (cols - 1) * gap)) / 2).max(gap);

        for (idx, entry) in s.entries.iter().enumerate() {
            let col = (idx as i32) % cols;
            let row = (idx as i32) / cols;
            let cx = start_x + col * (card_w + gap);
            let cy = gap + row * (card_h + gap) - s.scroll_y;
            if cy + card_h < 0 || cy > ch - 28 {
                continue;
            }

            let card_rc = RECT {
                left: cx,
                top: cy,
                right: cx + card_w,
                bottom: cy + card_h,
            };
            let card_bg = CreateSolidBrush(COLORREF(0x002B2B2B));
            let border = CreatePen(PS_SOLID, 1, COLORREF(0x003E3E3E));
            let op = SelectObject(mem_dc, border);
            let ob = SelectObject(mem_dc, card_bg);
            let _ = RoundRect(mem_dc, card_rc.left, card_rc.top, card_rc.right, card_rc.bottom, 6, 6);
            SelectObject(mem_dc, ob);
            SelectObject(mem_dc, op);
            let _ = DeleteObject(border);
            let _ = DeleteObject(card_bg);

            // Thumbnail box
            let thumb_box = RECT {
                left: cx + 10,
                top: cy + 10,
                right: cx + card_w - 10,
                bottom: cy + 130,
            };
            let tb = CreateSolidBrush(COLORREF(0x001A1A1A));
            let tpen = CreatePen(PS_SOLID, 1, COLORREF(0x00383838));
            let top_p = SelectObject(mem_dc, tpen);
            let top_b = SelectObject(mem_dc, tb);
            let _ = RoundRect(mem_dc, thumb_box.left, thumb_box.top, thumb_box.right, thumb_box.bottom, 4, 4);
            SelectObject(mem_dc, top_b);
            SelectObject(mem_dc, top_p);
            let _ = DeleteObject(tpen);
            let _ = DeleteObject(tb);

            let dx = thumb_box.left + ((thumb_box.right - thumb_box.left) - entry.thumb_w) / 2;
            let dy = thumb_box.top + ((thumb_box.bottom - thumb_box.top) - entry.thumb_h) / 2;
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: entry.thumb_w,
                    biHeight: -entry.thumb_h,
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
                dx,
                dy,
                entry.thumb_w,
                entry.thumb_h,
                0,
                0,
                entry.thumb_w,
                entry.thumb_h,
                Some(entry.thumb_bgra.as_ptr() as *const _),
                &bmi,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
            s.hits.push(GalleryHit {
                rect: thumb_box,
                action: GalleryCardAction::Edit(idx),
            });

            // Metadata label
            SetTextColor(mem_dc, COLORREF(0x00E0E0E0));
            let meta = format!(
                "{} · {} · {}×{}",
                entry.timestamp, entry.label, entry.image.width, entry.image.height
            );
            let mut mrc = RECT {
                left: cx + 10,
                top: cy + 134,
                right: cx + card_w - 10,
                bottom: cy + 154,
            };
            let mut wm: Vec<u16> = meta.encode_utf16().collect();
            DrawTextW(mem_dc, &mut wm, &mut mrc, DT_LEFT | DT_VCENTER | DT_SINGLELINE);

            // 3 action buttons: 편집 / 복사 / 고정
            let btns = [
                (tr("편집", "Edit"), GalleryCardAction::Edit(idx), COLORREF(0x00D47800), COLORREF(0x00D9861A)),
                (tr("복사", "Copy"), GalleryCardAction::Copy(idx), COLORREF(0x00343434), COLORREF(0x00454545)),
                (tr("고정", "Pin"), GalleryCardAction::Pin(idx), COLORREF(0x00343434), COLORREF(0x00454545)),
            ];
            let bw = 66;
            let mut bx = cx + 10;
            for (lbl, act, col, bcol) in btns {
                let mut brc = RECT {
                    left: bx,
                    top: cy + 158,
                    right: bx + bw,
                    bottom: cy + 182,
                };
                let bb = CreateSolidBrush(col);
                let bp = CreatePen(PS_SOLID, 1, bcol);
                let old_p = SelectObject(mem_dc, bp);
                let old_b = SelectObject(mem_dc, bb);
                let _ = RoundRect(mem_dc, brc.left, brc.top, brc.right, brc.bottom, 4, 4);
                SelectObject(mem_dc, old_b);
                SelectObject(mem_dc, old_p);
                let _ = DeleteObject(bp);
                let _ = DeleteObject(bb);
                SetTextColor(mem_dc, COLORREF(0x00F3F3F3));
                let mut wl: Vec<u16> = lbl.encode_utf16().collect();
                DrawTextW(mem_dc, &mut wl, &mut brc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                s.hits.push(GalleryHit {
                    rect: brc,
                    action: act,
                });
                bx += bw + 7;
            }
        }
    }

    // Bottom status bar with discreet blog/updates footer link
    let bar_rc = RECT {
        left: 0,
        top: ch - 28,
        right: cw,
        bottom: ch,
    };
    let sbg = CreateSolidBrush(COLORREF(0x002B2B2B));
    FillRect(mem_dc, &bar_rc, sbg);
    let _ = DeleteObject(sbg);

    let sep = CreateSolidBrush(COLORREF(0x003E3E3E));
    let sep_rc = RECT { left: 0, top: ch - 28, right: cw, bottom: ch - 27 };
    FillRect(mem_dc, &sep_rc, sep);
    let _ = DeleteObject(sep);

    let link_rc = gallery_blog_link_rect(cw, ch);
    SetTextColor(mem_dc, COLORREF(0x00B8B8B8));
    let mut sb_rc = RECT {
        left: 10,
        top: ch - 28,
        right: link_rc.left - 10,
        bottom: ch,
    };
    let mut ws: Vec<u16> = s.status.encode_utf16().collect();
    DrawTextW(mem_dc, &mut ws, &mut sb_rc, DT_LEFT | DT_VCENTER | DT_SINGLELINE);

    SetTextColor(mem_dc, COLORREF(0x00E6A95A)); // subtle Win11 link blue #5AA9E6
    let mut lrc = link_rc;
    let mut wl: Vec<u16> = tr("Daily Utility Box · 업데이트", "Daily Utility Box · Updates")
        .encode_utf16()
        .collect();
    DrawTextW(mem_dc, &mut wl, &mut lrc, DT_RIGHT | DT_VCENTER | DT_SINGLELINE);
    s.hits.push(GalleryHit {
        rect: link_rc,
        action: GalleryCardAction::OpenBlog,
    });

    SelectObject(mem_dc, old_f);
    let _ = DeleteObject(font);
    let _ = BitBlt(hdc, 0, 0, cw, ch, mem_dc, 0, 0, SRCCOPY);
    SelectObject(mem_dc, old_bmp);
    let _ = DeleteObject(bmp);
    let _ = DeleteDC(mem_dc);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_history_caps_at_max_and_builds_thumbnails() {
        let mut h = CaptureHistory::new();
        for i in 0..25u32 {
            let img = CapturedImage::new_blank(400 + i, 200, 0, 0);
            h.push("영역", img);
        }
        assert_eq!(h.len(), MAX_HISTORY);
        let snap = h.snapshot();
        assert_eq!(snap[0].image.width, 424);
        assert!(snap[0].thumb_w <= THUMB_MAX_W as i32);
        assert!(snap[0].thumb_h <= THUMB_MAX_H as i32);
    }
}
