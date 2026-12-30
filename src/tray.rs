use std::cell::RefCell;
use std::mem::size_of;
use std::process::Command;
use std::thread;
use std::time::Duration;

use anyhow::Result;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    DWMWINDOWATTRIBUTE,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateDIBSection, CreateFontW,
    CreatePen, CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect,
    InvalidateRect, RoundRect, SelectObject, SetBkMode, SetTextColor, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, DIB_RGB_COLORS, DT_CALCRECT, DT_CENTER, DT_LEFT, DT_RIGHT, DT_SINGLELINE, DT_VCENTER,
    PAINTSTRUCT, PS_SOLID, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, ReleaseCapture, SetCapture, TrackMouseEvent, UnregisterHotKey,
    HOT_KEY_MODIFIERS, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, TME_LEAVE, TRACKMOUSEEVENT,
    VK_ESCAPE, VK_SNAPSHOT,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
    DestroyWindow, DispatchMessageW, GetClientRect, GetCursorPos, GetMessageW, GetSystemMetrics,
    GetWindowRect, LoadCursorW, MessageBoxW, PostMessageW, PostQuitMessage, RegisterClassW,
    SendMessageW, SetCursor, SetForegroundWindow, SetWindowDisplayAffinity, SetWindowPos,
    ShowWindow, TrackPopupMenu, TranslateMessage, CS_HREDRAW, CS_VREDRAW, HICON, HWND_TOPMOST,
    ICON_BIG, ICON_SMALL, IDC_ARROW, IDC_HAND, MB_ICONERROR, MB_OK, MF_CHECKED, MF_SEPARATOR,
    MF_STRING, MF_UNCHECKED, MSG, SM_CXSCREEN, SM_CYSCREEN, SWP_NOACTIVATE, SWP_NOSIZE,
    SWP_NOZORDER, SW_HIDE, SW_SHOW, SW_SHOWNOACTIVATE, TPM_BOTTOMALIGN, TPM_LEFTALIGN,
    WDA_EXCLUDEFROMCAPTURE, WINDOW_EX_STYLE, WM_APP, WM_CAPTURECHANGED, WM_CLOSE, WM_COMMAND,
    WM_DESTROY, WM_ERASEBKGND, WM_HOTKEY, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_PAINT, WM_RBUTTONUP, WM_SETICON, WNDCLASSW, WS_EX_APPWINDOW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_OVERLAPPED, WS_OVERLAPPEDWINDOW, WS_POPUP, WS_VISIBLE,
};

use crate::capture::CaptureBackend;
use crate::editor::open_annotation_editor;
use crate::export::{auto_save_image, copy_text_to_clipboard, default_save_dir};
use crate::history::{
    is_startup_enabled, open_history_gallery, set_startup_enabled, CaptureHistory,
};
use crate::i18n::{is_en, toggle_lang, tr};
use crate::icon::{art, create_app_hicon};
use crate::overlay::{
    enumerate_visible_windows, pick_color_overlay, run_delay_countdown, select_freeform_overlay,
    select_region_overlay, select_window_overlay,
};
use crate::recorder::{run_screen_recording, RecordConfig};
use crate::scroll::{run_scroll_capture, ScrollCaptureConfig, ScrollDirection, ScrollMode};
use crate::types::CapturedImage;

const WM_TRAY_ICON: u32 = WM_APP + 1;
const WM_MOUSEACTIVATE_MSG: u32 = 0x0021;
const MA_NOACTIVATE_RET: isize = 3;
const WM_MOUSELEAVE_MSG: u32 = 0x02A3;

const TRAY_UID: u32 = 1001;

const HK_FULLSCREEN: i32 = 1;
const HK_REGION: i32 = 2;
const HK_SCROLL_AUTO: i32 = 3;
const HK_SCROLL_MANUAL: i32 = 4;
const HK_WINDOW: i32 = 5;
const HK_COLOR_PICKER: i32 = 6;
const HK_PRTSCN: i32 = 7;
const HK_HSCROLL_AUTO: i32 = 8;
const HK_RECORD_MP4: i32 = 9;
const HK_RECORD_GIF: i32 = 10;

const CMD_FULLSCREEN: usize = 2001;
const CMD_REGION: usize = 2002;
const CMD_SCROLL_AUTO: usize = 2003;
const CMD_SCROLL_MANUAL: usize = 2004;
const CMD_OPEN_LAST: usize = 2005;
const CMD_OPEN_FOLDER: usize = 2006;
const CMD_EXIT: usize = 2007;
const CMD_TOGGLE_FLOATING: usize = 2008;
const CMD_HIDE_FLOATING: usize = 2009;
const CMD_WINDOW: usize = 2010;
const CMD_FREEFORM: usize = 2011;
const CMD_COLOR_PICKER: usize = 2012;
const CMD_CYCLE_DELAY: usize = 2013;
const CMD_TOGGLE_AUTOSAVE: usize = 2014;
const CMD_TOGGLE_PRTSCN: usize = 2015;
const CMD_HSCROLL_AUTO: usize = 2016;
const CMD_HSCROLL_MANUAL: usize = 2017;
const CMD_RECORD_MP4: usize = 2018;
const CMD_RECORD_GIF: usize = 2019;
const CMD_OPEN_HISTORY: usize = 2020;
const CMD_TOGGLE_STARTUP: usize = 2021;
const CMD_TOGGLE_LANG: usize = 2022;
pub(crate) const BLOG_URL: &str = "https://app-craft.blogspot.com/";
const APP_VERSION: &str = "v1.1.0";

const CMD_OPEN_GUIDE: usize = 2023;
const CMD_OPEN_BLOG: usize = 2024;
const CMD_CHECK_UPDATES: usize = 2025;

pub(crate) const BAR_WIDTH: i32 = 956;
pub(crate) const BAR_HEIGHT: i32 = 96;
const DOCK_TOP: i32 = 8;
const DOCK_BOTTOM: i32 = 62;
const FOOTER_TOP: i32 = 67;
const LOGO_DIM: u32 = 34;

const DIVIDER_XS: [i32; 3] = [324, 606, 864];

#[derive(Clone, Copy, PartialEq, Eq)]
enum BtnGlyph {
    Region,
    Window,
    Freeform,
    Fullscreen,
    ScrollAuto,
    ScrollHoriz,
    RecordMp4,
    RecordGif,
    ColorPicker,
    Delay,
    History,
    Folder,
    LangToggle,
    HelpGuide,
    Minimize,
    Close,
}

#[derive(Clone, Copy)]
struct FloatingBtn {
    rect: RECT,
    cmd: usize,
    glyph: BtnGlyph,
    label_ko: &'static str,
    label_en: &'static str,
    full_ko: &'static str,
    full_en: &'static str,
    shortcut: &'static str,
    desc_ko: &'static str,
    desc_en: &'static str,
    accent: bool,
    danger: bool,
    compact: bool,
}

fn build_floating_buttons() -> Vec<FloatingBtn> {
    let mut btns = Vec::new();

    // Group 1 — Capture (x = 60..316)
    let mut x = 60;
    let g1 = [
        (
            "영역",
            "Region",
            "영역 캡쳐",
            "Region Capture",
            "Ctrl + Shift + 2",
            "드래그해 사각형 영역 캡쳐",
            "Drag to select an area",
            60,
            CMD_REGION,
            BtnGlyph::Region,
            true,
        ),
        (
            "창",
            "Window",
            "창 캡쳐",
            "Window Capture",
            "Ctrl + Shift + 5",
            "창 위 클릭 (그림자 제외)",
            "Click any window",
            58,
            CMD_WINDOW,
            BtnGlyph::Window,
            false,
        ),
        (
            "자유형",
            "Lasso",
            "자유형 캡쳐",
            "Lasso Capture",
            "",
            "자유 곡선 선택 · 투명 PNG",
            "Draw shape · transparent PNG",
            62,
            CMD_FREEFORM,
            BtnGlyph::Freeform,
            false,
        ),
        (
            "전체",
            "Full",
            "전체 화면",
            "Full Screen",
            "Ctrl + Shift + 1",
            "모든 모니터 전체 캡쳐",
            "Capture all displays",
            58,
            CMD_FULLSCREEN,
            BtnGlyph::Fullscreen,
            false,
        ),
    ];
    for (lk, le, fk, fe, sc, dk, de, w, cmd, glyph, accent) in g1 {
        btns.push(FloatingBtn {
            rect: RECT {
                left: x,
                top: DOCK_TOP,
                right: x + w,
                bottom: DOCK_BOTTOM,
            },
            cmd,
            glyph,
            label_ko: lk,
            label_en: le,
            full_ko: fk,
            full_en: fe,
            shortcut: sc,
            desc_ko: dk,
            desc_en: de,
            accent,
            danger: false,
            compact: false,
        });
        x += w + 6;
    }

    // Group 2 — Scroll & Record (x = 332..598)
    x = DIVIDER_XS[0] + 8;
    let g2 = [
        (
            "종스크롤",
            "V-Scroll",
            "종스크롤",
            "Vertical Scroll",
            "Ctrl + Shift + 3",
            "긴 페이지 자동 세로 캡쳐",
            "Auto-scroll & stitch vertically",
            68,
            CMD_SCROLL_AUTO,
            BtnGlyph::ScrollAuto,
        ),
        (
            "횡스크롤",
            "H-Scroll",
            "횡스크롤",
            "Horizontal Scroll",
            "Ctrl + Shift + 7",
            "넓은 표 자동 가로 캡쳐",
            "Auto-scroll & stitch horizontally",
            68,
            CMD_HSCROLL_AUTO,
            BtnGlyph::ScrollHoriz,
        ),
        (
            "MP4",
            "MP4",
            "MP4 녹화",
            "Record MP4",
            "Ctrl + Shift + 8",
            "H.264 영상 + 시스템 오디오",
            "H.264 video + system audio",
            56,
            CMD_RECORD_MP4,
            BtnGlyph::RecordMp4,
        ),
        (
            "GIF",
            "GIF",
            "GIF 녹화",
            "Record GIF",
            "Ctrl + Shift + 9",
            "선택 영역 애니메이션 GIF",
            "Looping animated GIF",
            56,
            CMD_RECORD_GIF,
            BtnGlyph::RecordGif,
        ),
    ];
    for (lk, le, fk, fe, sc, dk, de, w, cmd, glyph) in g2 {
        btns.push(FloatingBtn {
            rect: RECT {
                left: x,
                top: DOCK_TOP,
                right: x + w,
                bottom: DOCK_BOTTOM,
            },
            cmd,
            glyph,
            label_ko: lk,
            label_en: le,
            full_ko: fk,
            full_en: fe,
            shortcut: sc,
            desc_ko: dk,
            desc_en: de,
            accent: false,
            danger: false,
            compact: false,
        });
        x += w + 6;
    }

    // Group 3 — Tools (x = 614..856)
    x = DIVIDER_XS[1] + 8;
    let g3 = [
        (
            "색상",
            "Color",
            "색상 추출",
            "Color Picker",
            "Ctrl + Shift + 6",
            "클릭 HEX · Shift+클릭 RGB",
            "Click HEX · Shift+Click RGB",
            56,
            CMD_COLOR_PICKER,
            BtnGlyph::ColorPicker,
        ),
        (
            "지연",
            "Delay",
            "지연 타이머",
            "Capture Delay",
            "0 / 3 / 5 / 10s",
            "캡쳐·녹화 전 대기 시간",
            "Wait before capture or record",
            58,
            CMD_CYCLE_DELAY,
            BtnGlyph::Delay,
        ),
        (
            "기록",
            "History",
            "캡쳐 기록",
            "History",
            "",
            "최근 20개 열기·복사·고정",
            "Recent 20 captures",
            56,
            CMD_OPEN_HISTORY,
            BtnGlyph::History,
        ),
        (
            "폴더",
            "Folder",
            "저장 폴더",
            "Save Folder",
            "Pictures\\PrismShot",
            "저장된 파일 폴더 열기",
            "Open output folder",
            56,
            CMD_OPEN_FOLDER,
            BtnGlyph::Folder,
        ),
    ];
    for (lk, le, fk, fe, sc, dk, de, w, cmd, glyph) in g3 {
        btns.push(FloatingBtn {
            rect: RECT {
                left: x,
                top: DOCK_TOP,
                right: x + w,
                bottom: DOCK_BOTTOM,
            },
            cmd,
            glyph,
            label_ko: lk,
            label_en: le,
            full_ko: fk,
            full_en: fe,
            shortcut: sc,
            desc_ko: dk,
            desc_en: de,
            accent: false,
            danger: false,
            compact: false,
        });
        x += w + 6;
    }

    // Group 4 — Sleek 2x2 Utility Controls (x = 872..944)
    let gx = DIVIDER_XS[2] + 8;
    let cw = 34;
    let ch = 25;
    let gap = 4;

    btns.push(FloatingBtn {
        rect: RECT {
            left: gx,
            top: DOCK_TOP,
            right: gx + cw,
            bottom: DOCK_TOP + ch,
        },
        cmd: CMD_TOGGLE_LANG,
        glyph: BtnGlyph::LangToggle,
        label_ko: "EN",
        label_en: "KR",
        full_ko: "언어 전환",
        full_en: "Language",
        shortcut: "KR / EN",
        desc_ko: "English로 전환",
        desc_en: "Switch to Korean",
        accent: false,
        danger: false,
        compact: true,
    });
    btns.push(FloatingBtn {
        rect: RECT {
            left: gx + cw + gap,
            top: DOCK_TOP,
            right: gx + cw * 2 + gap,
            bottom: DOCK_TOP + ch,
        },
        cmd: CMD_OPEN_GUIDE,
        glyph: BtnGlyph::HelpGuide,
        label_ko: "?",
        label_en: "?",
        full_ko: "도움말",
        full_en: "Guide",
        shortcut: "",
        desc_ko: "단축키 · 정보 · 업데이트",
        desc_en: "Shortcuts, about & updates",
        accent: false,
        danger: false,
        compact: true,
    });
    btns.push(FloatingBtn {
        rect: RECT {
            left: gx,
            top: DOCK_TOP + ch + gap,
            right: gx + cw,
            bottom: DOCK_BOTTOM,
        },
        cmd: CMD_HIDE_FLOATING,
        glyph: BtnGlyph::Minimize,
        label_ko: "",
        label_en: "",
        full_ko: "트레이로 숨기기",
        full_en: "Hide to Tray",
        shortcut: "",
        desc_ko: "트레이 아이콘 클릭 시 다시 표시",
        desc_en: "Click tray icon to restore",
        accent: false,
        danger: false,
        compact: true,
    });
    btns.push(FloatingBtn {
        rect: RECT {
            left: gx + cw + gap,
            top: DOCK_TOP + ch + gap,
            right: gx + cw * 2 + gap,
            bottom: DOCK_BOTTOM,
        },
        cmd: CMD_EXIT,
        glyph: BtnGlyph::Close,
        label_ko: "",
        label_en: "",
        full_ko: "종료",
        full_en: "Exit",
        shortcut: "",
        desc_ko: "단축키 해제 후 종료",
        desc_en: "Quit PrismShot",
        accent: false,
        danger: true,
        compact: true,
    });

    btns
}

struct FloatingBarState {
    tray_hwnd: HWND,
    buttons: Vec<FloatingBtn>,
    logo_rgba: Vec<u8>,
    delay_secs: u32,
    auto_save: bool,
    prtscn_enabled: bool,
    hover_idx: Option<usize>,
    pressed_idx: Option<usize>,
    tracking_mouse: bool,
    dragging: bool,
    drag_cursor_start: POINT,
    drag_win_start: POINT,
}

struct TrayAppState {
    backend: Option<Box<dyn CaptureBackend>>,
    floating_hwnd: HWND,
    tray_icon: HICON,
    floating_visible: bool,
    delay_secs: u32,
    auto_save: bool,
    prtscn_enabled: bool,
    history: CaptureHistory,
    busy: bool,
}

fn should_delay_before_selection(cmd: usize) -> bool {
    !matches!(cmd, CMD_RECORD_MP4 | CMD_RECORD_GIF)
}

thread_local! {
    static TRAY_STATE: RefCell<Option<TrayAppState>> = const { RefCell::new(None) };
    static FLOATING_STATE: RefCell<Option<FloatingBarState>> = const { RefCell::new(None) };
    static GUIDE_HOVER: RefCell<Option<usize>> = const { RefCell::new(None) };
}

fn next_delay_secs(cur: u32) -> u32 {
    match cur {
        0 => 3,
        3 => 5,
        5 => 10,
        _ => 0,
    }
}

/// Runs the background System Tray + Global Hotkey + Always-on-top Floating Command Bar loop.
pub fn run_tray_app(backend: Box<dyn CaptureBackend>) -> Result<()> {
    let icon = create_app_hicon(32)?;

    unsafe {
        let hinstance = GetModuleHandleW(None)?;
        let tray_class = w!("ScanoutCaptureTrayHost");

        let wc = WNDCLASSW {
            lpfnWndProc: Some(tray_wnd_proc),
            hInstance: hinstance.into(),
            hIcon: icon,
            lpszClassName: tray_class,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let tray_hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            tray_class,
            w!("PrismShot"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            hinstance,
            None,
        )?;

        // Register global hotkeys: Ctrl+Shift+1..9
        let mods = HOT_KEY_MODIFIERS(MOD_CONTROL.0 | MOD_SHIFT.0 | MOD_NOREPEAT.0);
        let _ = RegisterHotKey(tray_hwnd, HK_FULLSCREEN, mods, 0x31);
        let _ = RegisterHotKey(tray_hwnd, HK_REGION, mods, 0x32);
        let _ = RegisterHotKey(tray_hwnd, HK_SCROLL_AUTO, mods, 0x33);
        let _ = RegisterHotKey(tray_hwnd, HK_SCROLL_MANUAL, mods, 0x34);
        let _ = RegisterHotKey(tray_hwnd, HK_WINDOW, mods, 0x35);
        let _ = RegisterHotKey(tray_hwnd, HK_COLOR_PICKER, mods, 0x36);
        let _ = RegisterHotKey(tray_hwnd, HK_HSCROLL_AUTO, mods, 0x37);
        let _ = RegisterHotKey(tray_hwnd, HK_RECORD_MP4, mods, 0x38);
        let _ = RegisterHotKey(tray_hwnd, HK_RECORD_GIF, mods, 0x39);

        let prtscn_ok = RegisterHotKey(
            tray_hwnd,
            HK_PRTSCN,
            HOT_KEY_MODIFIERS(MOD_NOREPEAT.0),
            VK_SNAPSHOT.0 as u32,
        )
        .is_ok();

        let floating_hwnd = create_floating_bar_window(tray_hwnd, prtscn_ok)?;

        TRAY_STATE.with(|cell| {
            *cell.borrow_mut() = Some(TrayAppState {
                backend: Some(backend),
                floating_hwnd,
                tray_icon: icon,
                floating_visible: true,
                delay_secs: 0,
                auto_save: true,
                prtscn_enabled: prtscn_ok,
                history: CaptureHistory::new(),
                busy: false,
            });
        });

        let mut nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: tray_hwnd,
            uID: TRAY_UID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_INFO,
            uCallbackMessage: WM_TRAY_ICON,
            hIcon: icon,
            dwInfoFlags: NIIF_INFO,
            ..Default::default()
        };
        write_utf16_fixed(
            &mut nid.szTip,
            tr(
                "PrismShot (클릭: 플로팅 바 표시/숨기기)",
                "PrismShot (Click: Show/Hide Floating Bar)",
            ),
        );
        write_utf16_fixed(&mut nid.szInfoTitle, tr("PrismShot 실행됨", "PrismShot Ready"));
        write_utf16_fixed(
            &mut nid.szInfo,
            if prtscn_ok {
                tr(
                    "플로팅 바 · PrintScreen · Ctrl+Shift+1~9 단축키로 즉시 캡쳐/녹화할 수 있습니다.",
                    "Use the floating bar, PrintScreen, or Ctrl+Shift+1~9 to capture & record.",
                )
            } else {
                tr(
                    "플로팅 바에 마우스를 올리면 단축키와 사용법을 바로 확인할 수 있습니다.",
                    "Hover any tool on the floating bar to see shortcuts & usage tips.",
                )
            },
        );
        let _ = Shell_NotifyIconW(NIM_ADD, &nid);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        for hk in [
            HK_FULLSCREEN,
            HK_REGION,
            HK_SCROLL_AUTO,
            HK_SCROLL_MANUAL,
            HK_WINDOW,
            HK_COLOR_PICKER,
            HK_PRTSCN,
            HK_HSCROLL_AUTO,
            HK_RECORD_MP4,
            HK_RECORD_GIF,
        ] {
            let _ = UnregisterHotKey(tray_hwnd, hk);
        }
        let _ = DestroyWindow(floating_hwnd);
        let _ = DestroyIcon(icon);
    }

    FLOATING_STATE.with(|cell| {
        *cell.borrow_mut() = None;
    });
    TRAY_STATE.with(|cell| {
        *cell.borrow_mut() = None;
    });
    Ok(())
}

unsafe fn show_tray_balloon(tray_hwnd: HWND, icon: HICON, title: &str, body: &str) {
    let mut nid = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: tray_hwnd,
        uID: TRAY_UID,
        uFlags: NIF_ICON | NIF_INFO,
        hIcon: icon,
        dwInfoFlags: NIIF_INFO,
        ..Default::default()
    };
    write_utf16_fixed(&mut nid.szInfoTitle, title);
    write_utf16_fixed(&mut nid.szInfo, body);
    let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
}

unsafe fn create_floating_bar_window(tray_hwnd: HWND, prtscn_enabled: bool) -> Result<HWND> {
    let hinstance = GetModuleHandleW(None)?;
    let class_name = w!("ScanoutCaptureFloatingBar");

    let wc = WNDCLASSW {
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(floating_wnd_proc),
        hInstance: hinstance.into(),
        hCursor: LoadCursorW(None, IDC_ARROW)?,
        lpszClassName: class_name,
        ..Default::default()
    };
    let _ = RegisterClassW(&wc);

    let screen_w = GetSystemMetrics(SM_CXSCREEN).max(1024);
    let x = ((screen_w - BAR_WIDTH) / 2).max(8);
    let y = 18;

    let logo_rgba = art::render_icon_rgba(LOGO_DIM);

    FLOATING_STATE.with(|cell| {
        *cell.borrow_mut() = Some(FloatingBarState {
            tray_hwnd,
            buttons: build_floating_buttons(),
            logo_rgba,
            delay_secs: 0,
            auto_save: true,
            prtscn_enabled,
            hover_idx: None,
            pressed_idx: None,
            tracking_mouse: false,
            dragging: false,
            drag_cursor_start: POINT::default(),
            drag_win_start: POINT::default(),
        });
    });

    let hwnd = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        class_name,
        w!("PrismShot Menu"),
        WS_POPUP | WS_VISIBLE,
        x,
        y,
        BAR_WIDTH,
        BAR_HEIGHT,
        None,
        None,
        hinstance,
        None,
    )?;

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
        DWMWA_BORDER_COLOR,
        &border_col as *const _ as *const _,
        size_of::<u32>() as u32,
    );

    let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    let _ = InvalidateRect(hwnd, None, false);

    Ok(hwnd)
}

#[inline]
fn lparam_xy(lparam: LPARAM) -> (i32, i32) {
    let x = (lparam.0 & 0xFFFF) as i16 as i32;
    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
    (x, y)
}

fn hit_test_button(buttons: &[FloatingBtn], x: i32, y: i32) -> Option<usize> {
    buttons.iter().position(|b| {
        x >= b.rect.left && x <= b.rect.right && y >= b.rect.top && y <= b.rect.bottom
    })
}

unsafe extern "system" fn floating_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_MOUSEACTIVATE_MSG => LRESULT(MA_NOACTIVATE_RET),
        WM_MOUSEMOVE => {
            let (x, y) = lparam_xy(lparam);
            let mut need_repaint = false;
            let mut move_to: Option<(i32, i32)> = None;

            FLOATING_STATE.with(|cell| {
                if let Some(s) = cell.borrow_mut().as_mut() {
                    if s.dragging {
                        let mut pt = POINT::default();
                        let _ = GetCursorPos(&mut pt);
                        let nx = s.drag_win_start.x + (pt.x - s.drag_cursor_start.x);
                        let ny = s.drag_win_start.y + (pt.y - s.drag_cursor_start.y);
                        move_to = Some((nx, ny));
                    } else {
                        if !s.tracking_mouse {
                            let mut tme = TRACKMOUSEEVENT {
                                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                                dwFlags: TME_LEAVE,
                                hwndTrack: hwnd,
                                dwHoverTime: 0,
                            };
                            let _ = TrackMouseEvent(&mut tme);
                            s.tracking_mouse = true;
                        }
                        let next_hover = hit_test_button(&s.buttons, x, y);
                        if s.hover_idx != next_hover {
                            s.hover_idx = next_hover;
                            need_repaint = true;
                        }
                    }
                }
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
            } else if need_repaint {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE_MSG => {
            FLOATING_STATE.with(|cell| {
                if let Some(s) = cell.borrow_mut().as_mut() {
                    s.tracking_mouse = false;
                    s.hover_idx = None;
                }
            });
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = lparam_xy(lparam);
            let mut capture = false;
            FLOATING_STATE.with(|cell| {
                if let Some(s) = cell.borrow_mut().as_mut() {
                    if let Some(idx) = hit_test_button(&s.buttons, x, y) {
                        s.pressed_idx = Some(idx);
                        capture = true;
                    } else {
                        let mut cur = POINT::default();
                        let mut wr = RECT::default();
                        let _ = GetCursorPos(&mut cur);
                        let _ = GetWindowRect(hwnd, &mut wr);
                        s.dragging = true;
                        s.drag_cursor_start = cur;
                        s.drag_win_start = POINT {
                            x: wr.left,
                            y: wr.top,
                        };
                        capture = true;
                    }
                }
            });
            if capture {
                let _ = SetCapture(hwnd);
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = lparam_xy(lparam);
            let mut post_cmd: Option<(HWND, usize)> = None;
            let mut had_capture = false;

            FLOATING_STATE.with(|cell| {
                if let Some(s) = cell.borrow_mut().as_mut() {
                    if s.dragging {
                        s.dragging = false;
                        had_capture = true;
                    }
                    if let Some(pressed) = s.pressed_idx.take() {
                        had_capture = true;
                        if hit_test_button(&s.buttons, x, y) == Some(pressed) {
                            post_cmd = Some((s.tray_hwnd, s.buttons[pressed].cmd));
                        }
                    }
                }
            });

            if had_capture {
                let _ = ReleaseCapture();
                let _ = InvalidateRect(hwnd, None, false);
            }
            if let Some((tray_hwnd, cmd)) = post_cmd {
                let _ = PostMessageW(tray_hwnd, WM_COMMAND, WPARAM(cmd), LPARAM(0));
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let tray_hwnd = FLOATING_STATE.with(|cell| cell.borrow().as_ref().map(|s| s.tray_hwnd));
            if let Some(th) = tray_hwnd {
                show_context_menu(th);
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            FLOATING_STATE.with(|cell| {
                if let Some(s) = cell.borrow_mut().as_mut() {
                    s.dragging = false;
                    s.pressed_idx = None;
                }
            });
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            FLOATING_STATE.with(|cell| {
                if let Some(s) = cell.borrow().as_ref() {
                    paint_floating_bar(hdc, s);
                }
            });
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

// ---------------------------------------------------------------------------
// Luxury Dark-Glass Floating Dock Renderer (Anti-Aliased Surface + ClearType)
// ---------------------------------------------------------------------------

struct BgraCanvas<'a> {
    w: i32,
    h: i32,
    pixels: &'a mut [u8],
}

impl<'a> BgraCanvas<'a> {
    #[inline]
    fn blend_px(&mut self, x: i32, y: i32, r: u8, g: u8, b: u8, a: f32) {
        if x < 0 || y < 0 || x >= self.w || y >= self.h || a <= 0.002 {
            return;
        }
        let a = a.clamp(0.0, 1.0);
        let idx = ((y as usize) * (self.w as usize) + (x as usize)) * 4;
        let inv = 1.0 - a;
        self.pixels[idx] = (b as f32 * a + self.pixels[idx] as f32 * inv + 0.5) as u8;
        self.pixels[idx + 1] = (g as f32 * a + self.pixels[idx + 1] as f32 * inv + 0.5) as u8;
        self.pixels[idx + 2] = (r as f32 * a + self.pixels[idx + 2] as f32 * inv + 0.5) as u8;
        self.pixels[idx + 3] = 255;
    }

    fn blit_rgba_alpha(&mut self, dst_x: i32, dst_y: i32, src_w: u32, src_h: u32, rgba: &[u8]) {
        for sy in 0..src_h {
            for sx in 0..src_w {
                let si = ((sy as usize) * (src_w as usize) + (sx as usize)) * 4;
                let a = rgba[si + 3] as f32 / 255.0;
                if a > 0.002 {
                    self.blend_px(
                        dst_x + sx as i32,
                        dst_y + sy as i32,
                        rgba[si],
                        rgba[si + 1],
                        rgba[si + 2],
                        a,
                    );
                }
            }
        }
    }

    fn fill_rounded_rect_grad(
        &mut self,
        rc: RECT,
        radius: f32,
        top_rgb: [u8; 3],
        bot_rgb: [u8; 3],
        border_rgb: [u8; 3],
        border_alpha: f32,
    ) {
        let x0 = rc.left.max(0);
        let x1 = rc.right.min(self.w);
        let y0 = rc.top.max(0);
        let y1 = rc.bottom.min(self.h);
        let cx = (rc.left + rc.right) as f32 * 0.5;
        let cy = (rc.top + rc.bottom) as f32 * 0.5;
        let hx = ((rc.right - rc.left) as f32 * 0.5).max(1.0);
        let hy = ((rc.bottom - rc.top) as f32 * 0.5).max(1.0);
        let r = radius.min(hx).min(hy);
        let span_y = (rc.bottom - rc.top).max(1) as f32;

        for y in y0..y1 {
            let py = y as f32 + 0.5;
            let ty = ((py - rc.top as f32) / span_y).clamp(0.0, 1.0);
            let fr = (top_rgb[0] as f32 + (bot_rgb[0] as f32 - top_rgb[0] as f32) * ty) as u8;
            let fg = (top_rgb[1] as f32 + (bot_rgb[1] as f32 - top_rgb[1] as f32) * ty) as u8;
            let fb = (top_rgb[2] as f32 + (bot_rgb[2] as f32 - top_rgb[2] as f32) * ty) as u8;

            for x in x0..x1 {
                let px = x as f32 + 0.5;
                let qx = (px - cx).abs() - (hx - r);
                let qy = (py - cy).abs() - (hy - r);
                let sd =
                    (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r;

                let fill_cov = (0.5 - sd).clamp(0.0, 1.0);
                if fill_cov > 0.002 {
                    self.blend_px(x, y, fr, fg, fb, fill_cov);
                    if y == rc.top + 1 && sd < -0.5 {
                        self.blend_px(x, y, 255, 255, 255, 0.09 * fill_cov);
                    }
                    let border_cov =
                        (1.0 - (sd + 0.6).abs()).clamp(0.0, 1.0) * fill_cov * border_alpha;
                    if border_cov > 0.002 {
                        self.blend_px(
                            x,
                            y,
                            border_rgb[0],
                            border_rgb[1],
                            border_rgb[2],
                            border_cov,
                        );
                    }
                }
            }
        }
    }

    fn draw_capsule(
        &mut self,
        ax: f32,
        ay: f32,
        bx: f32,
        by: f32,
        rad: f32,
        rgb: [u8; 3],
        alpha: f32,
    ) {
        let min_x = (ax.min(bx) - rad - 1.5).floor() as i32;
        let max_x = (ax.max(bx) + rad + 1.5).ceil() as i32;
        let min_y = (ay.min(by) - rad - 1.5).floor() as i32;
        let max_y = (ay.max(by) + rad + 1.5).ceil() as i32;
        let abx = bx - ax;
        let aby = by - ay;
        let ab2 = (abx * abx + aby * aby).max(1e-5);

        for y in min_y..=max_y {
            let py = y as f32 + 0.5;
            for x in min_x..=max_x {
                let px = x as f32 + 0.5;
                let h = (((px - ax) * abx + (py - ay) * aby) / ab2).clamp(0.0, 1.0);
                let dx = px - (ax + abx * h);
                let dy = py - (ay + aby * h);
                let d = (dx * dx + dy * dy).sqrt() - rad;
                let cov = (0.5 - d).clamp(0.0, 1.0) * alpha;
                if cov > 0.002 {
                    self.blend_px(x, y, rgb[0], rgb[1], rgb[2], cov);
                }
            }
        }
    }

    fn draw_circle(&mut self, cx: f32, cy: f32, rad: f32, rgb: [u8; 3], alpha: f32) {
        let min_x = (cx - rad - 1.5).floor() as i32;
        let max_x = (cx + rad + 1.5).ceil() as i32;
        let min_y = (cy - rad - 1.5).floor() as i32;
        let max_y = (cy + rad + 1.5).ceil() as i32;
        for y in min_y..=max_y {
            let py = y as f32 + 0.5;
            for x in min_x..=max_x {
                let px = x as f32 + 0.5;
                let d = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt() - rad;
                let cov = (0.5 - d).clamp(0.0, 1.0) * alpha;
                if cov > 0.002 {
                    self.blend_px(x, y, rgb[0], rgb[1], rgb[2], cov);
                }
            }
        }
    }

    fn stroke_circle(
        &mut self,
        cx: f32,
        cy: f32,
        rad: f32,
        stroke: f32,
        rgb: [u8; 3],
        alpha: f32,
    ) {
        let half_s = stroke * 0.5;
        let min_x = (cx - rad - half_s - 1.5).floor() as i32;
        let max_x = (cx + rad + half_s + 1.5).ceil() as i32;
        let min_y = (cy - rad - half_s - 1.5).floor() as i32;
        let max_y = (cy + rad + half_s + 1.5).ceil() as i32;
        for y in min_y..=max_y {
            let py = y as f32 + 0.5;
            for x in min_x..=max_x {
                let px = x as f32 + 0.5;
                let d = (((px - cx).powi(2) + (py - cy).powi(2)).sqrt() - rad).abs() - half_s;
                let cov = (0.5 - d).clamp(0.0, 1.0) * alpha;
                if cov > 0.002 {
                    self.blend_px(x, y, rgb[0], rgb[1], rgb[2], cov);
                }
            }
        }
    }

    fn stroke_rounded_rect(
        &mut self,
        cx: f32,
        cy: f32,
        hx: f32,
        hy: f32,
        r: f32,
        stroke: f32,
        rgb: [u8; 3],
        alpha: f32,
    ) {
        let min_x = (cx - hx - stroke - 1.5).floor() as i32;
        let max_x = (cx + hx + stroke + 1.5).ceil() as i32;
        let min_y = (cy - hy - stroke - 1.5).floor() as i32;
        let max_y = (cy + hy + stroke + 1.5).ceil() as i32;
        let half_s = stroke * 0.5;
        for y in min_y..=max_y {
            let py = y as f32 + 0.5;
            for x in min_x..=max_x {
                let px = x as f32 + 0.5;
                let qx = (px - cx).abs() - (hx - r);
                let qy = (py - cy).abs() - (hy - r);
                let sd =
                    (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r;
                let cov = (0.5 - (sd.abs() - half_s)).clamp(0.0, 1.0) * alpha;
                if cov > 0.002 {
                    self.blend_px(x, y, rgb[0], rgb[1], rgb[2], cov);
                }
            }
        }
    }

    fn fill_rounded_box(
        &mut self,
        cx: f32,
        cy: f32,
        hx: f32,
        hy: f32,
        r: f32,
        rgb: [u8; 3],
        alpha: f32,
    ) {
        let min_x = (cx - hx - 1.5).floor() as i32;
        let max_x = (cx + hx + 1.5).ceil() as i32;
        let min_y = (cy - hy - 1.5).floor() as i32;
        let max_y = (cy + hy + 1.5).ceil() as i32;
        for y in min_y..=max_y {
            let py = y as f32 + 0.5;
            for x in min_x..=max_x {
                let px = x as f32 + 0.5;
                let qx = (px - cx).abs() - (hx - r);
                let qy = (py - cy).abs() - (hy - r);
                let sd =
                    (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r;
                let cov = (0.5 - sd).clamp(0.0, 1.0) * alpha;
                if cov > 0.002 {
                    self.blend_px(x, y, rgb[0], rgb[1], rgb[2], cov);
                }
            }
        }
    }
}

fn draw_button_glyph(
    canvas: &mut BgraCanvas<'_>,
    glyph: BtnGlyph,
    cx: f32,
    cy: f32,
    accent: bool,
    hovered: bool,
    delay_active: bool,
) {
    // Consistent minimalist Windows 11 Fluent monochrome stroke palette
    let fg = if accent || hovered {
        [255, 255, 255]
    } else {
        [230, 230, 230]
    };
    let fg_muted = if accent {
        [232, 242, 252]
    } else {
        [182, 182, 182]
    };
    let accent_blue = [76, 166, 232]; // restrained link/active blue Derived from #0078D4
    let rec_red = [209, 52, 56]; // semantic Windows Fluent red #D13438
    let stroke = 0.72f32; // uniform ~1.44px Fluent stroke weight

    match glyph {
        BtnGlyph::Region => {
            let r = 6.8;
            let arm = 3.2;
            for &(sx, sy) in &[(-1.0f32, -1.0f32), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                let x = cx + sx * r;
                let y = cy + sy * r;
                canvas.draw_capsule(x, y, x - sx * arm, y, stroke, fg, 0.96);
                canvas.draw_capsule(x, y, x, y - sy * arm, stroke, fg, 0.96);
            }
            canvas.draw_capsule(cx - 2.4, cy, cx + 2.4, cy, 0.62, fg, 0.9);
            canvas.draw_capsule(cx, cy - 2.4, cx, cy + 2.4, 0.62, fg, 0.9);
        }
        BtnGlyph::Window => {
            canvas.stroke_rounded_rect(cx, cy, 7.8, 6.0, 1.6, 1.35, fg, 0.94);
            canvas.draw_capsule(cx - 7.0, cy - 2.4, cx + 7.0, cy - 2.4, 0.58, fg, 0.85);
            canvas.draw_circle(cx - 4.6, cy - 4.2, 0.8, fg_muted, 0.9);
            canvas.draw_circle(cx - 2.2, cy - 4.2, 0.8, fg_muted, 0.9);
            canvas.draw_circle(cx + 0.2, cy - 4.2, 0.8, fg_muted, 0.9);
        }
        BtnGlyph::Freeform => {
            let pts = [
                (cx - 6.2, cy - 1.8),
                (cx - 2.2, cy - 6.2),
                (cx + 4.8, cy - 4.4),
                (cx + 6.2, cy + 1.6),
                (cx + 1.0, cy + 5.8),
                (cx - 5.2, cy + 4.0),
            ];
            for i in 0..pts.len() {
                let (x0, y0) = pts[i];
                let (x1, y1) = pts[(i + 1) % pts.len()];
                canvas.draw_capsule(x0, y0, x1, y1, stroke, fg, 0.92);
            }
            canvas.draw_circle(pts[0].0, pts[0].1, 1.5, fg, 0.96);
        }
        BtnGlyph::Fullscreen => {
            canvas.stroke_rounded_rect(cx, cy - 1.3, 7.6, 5.2, 1.6, 1.35, fg, 0.94);
            canvas.draw_capsule(cx, cy + 4.1, cx, cy + 6.2, 0.68, fg, 0.9);
            canvas.draw_capsule(cx - 3.6, cy + 6.5, cx + 3.6, cy + 6.5, 0.68, fg, 0.9);
            canvas.draw_capsule(cx - 4.6, cy - 3.8, cx - 2.4, cy - 3.8, 0.58, fg_muted, 0.9);
            canvas.draw_capsule(cx - 4.6, cy - 3.8, cx - 4.6, cy - 1.6, 0.58, fg_muted, 0.9);
            canvas.draw_capsule(cx + 4.6, cy + 1.2, cx + 2.4, cy + 1.2, 0.58, fg_muted, 0.9);
            canvas.draw_capsule(cx + 4.6, cy + 1.2, cx + 4.6, cy - 1.0, 0.58, fg_muted, 0.9);
        }
        BtnGlyph::ScrollAuto => {
            canvas.stroke_rounded_rect(cx - 2.6, cy, 4.9, 6.8, 1.4, 1.3, fg, 0.92);
            canvas.draw_capsule(cx - 5.0, cy - 3.0, cx - 0.6, cy - 3.0, 0.52, fg_muted, 0.8);
            canvas.draw_capsule(cx - 5.0, cy, cx - 0.2, cy, 0.52, fg_muted, 0.8);
            canvas.draw_capsule(cx - 5.0, cy + 3.0, cx - 1.2, cy + 3.0, 0.52, fg_muted, 0.8);
            let ax = cx + 5.6;
            canvas.draw_capsule(ax, cy - 5.8, ax, cy + 4.6, stroke, fg, 0.96);
            canvas.draw_capsule(ax - 2.6, cy + 2.2, ax, cy + 5.2, stroke, fg, 0.96);
            canvas.draw_capsule(ax + 2.6, cy + 2.2, ax, cy + 5.2, stroke, fg, 0.96);
        }
        BtnGlyph::ScrollHoriz => {
            canvas.stroke_rounded_rect(cx, cy - 2.4, 7.2, 4.4, 1.4, 1.3, fg, 0.92);
            canvas.draw_capsule(cx - 3.2, cy - 4.4, cx - 3.2, cy - 0.4, 0.52, fg_muted, 0.8);
            canvas.draw_capsule(cx + 0.8, cy - 4.4, cx + 0.8, cy - 0.4, 0.52, fg_muted, 0.8);
            let ay = cy + 5.2;
            canvas.draw_capsule(cx - 5.8, ay, cx + 4.6, ay, stroke, fg, 0.96);
            canvas.draw_capsule(cx + 2.2, ay - 2.5, cx + 5.2, ay, stroke, fg, 0.96);
            canvas.draw_capsule(cx + 2.2, ay + 2.5, cx + 5.2, ay, stroke, fg, 0.96);
        }
        BtnGlyph::RecordMp4 => {
            canvas.stroke_circle(cx, cy, 6.8, 1.35, fg, 0.94);
            canvas.draw_circle(cx, cy, 3.6, rec_red, 0.96);
        }
        BtnGlyph::RecordGif => {
            canvas.stroke_rounded_rect(cx, cy, 7.6, 5.4, 1.6, 1.35, fg, 0.94);
            canvas.stroke_circle(cx - 2.6, cy, 1.9, 1.1, fg_muted, 0.9);
            canvas.draw_circle(cx + 2.6, cy, 1.9, fg, 0.9);
        }
        BtnGlyph::ColorPicker => {
            canvas.draw_capsule(cx - 5.0, cy + 5.0, cx + 2.2, cy - 2.2, 1.25, fg, 0.94);
            canvas.draw_capsule(cx + 1.0, cy - 4.4, cx + 4.4, cy - 1.0, 1.0, fg, 0.94);
            canvas.draw_circle(cx + 4.6, cy - 4.6, 2.0, fg, 0.94);
            canvas.draw_circle(cx - 5.6, cy + 5.6, 1.1, fg_muted, 0.9);
        }
        BtnGlyph::Delay => {
            let ring_col = if delay_active { accent_blue } else { fg };
            let hand_col = if delay_active { accent_blue } else { fg };
            canvas.stroke_circle(cx, cy + 0.8, 6.0, 1.35, ring_col, 0.95);
            canvas.draw_capsule(cx - 2.0, cy - 6.4, cx + 2.0, cy - 6.4, 0.72, ring_col, 0.92);
            canvas.draw_capsule(cx, cy + 0.8, cx, cy - 2.6, 0.72, hand_col, 0.96);
            canvas.draw_capsule(cx, cy + 0.8, cx + 2.9, cy + 2.1, 0.72, hand_col, 0.96);
        }
        BtnGlyph::History => {
            let inner_bg = if hovered { [63, 63, 63] } else { [52, 52, 52] };
            canvas.stroke_rounded_rect(cx - 2.0, cy - 1.4, 5.8, 4.3, 1.3, 1.25, fg_muted, 0.9);
            canvas.fill_rounded_box(cx + 1.8, cy + 1.4, 5.8, 4.3, 1.3, inner_bg, 1.0);
            canvas.stroke_rounded_rect(cx + 1.8, cy + 1.4, 5.8, 4.3, 1.3, 1.25, fg, 0.95);
            canvas.draw_circle(cx - 0.6, cy + 0.2, 0.95, fg_muted, 0.92);
            canvas.draw_capsule(cx + 0.8, cy + 3.4, cx + 4.8, cy + 0.2, 0.58, fg, 0.9);
        }
        BtnGlyph::Folder => {
            canvas.fill_rounded_box(cx, cy + 0.8, 7.2, 4.8, 1.4, fg, 0.08);
            canvas.draw_capsule(cx - 6.8, cy - 4.0, cx - 1.4, cy - 4.0, 0.68, fg, 0.92);
            canvas.draw_capsule(cx - 1.4, cy - 4.0, cx + 0.4, cy - 2.3, 0.68, fg, 0.92);
            canvas.draw_capsule(cx + 0.4, cy - 2.3, cx + 6.8, cy - 2.3, 0.68, fg, 0.92);
            canvas.draw_capsule(cx + 6.8, cy - 2.3, cx + 6.8, cy + 5.2, 0.68, fg, 0.92);
            canvas.draw_capsule(cx + 6.8, cy + 5.2, cx - 6.8, cy + 5.2, 0.68, fg, 0.92);
            canvas.draw_capsule(cx - 6.8, cy + 5.2, cx - 6.8, cy - 4.0, 0.68, fg, 0.92);
        }
        BtnGlyph::Minimize => {
            canvas.draw_capsule(cx - 4.5, cy + 0.5, cx + 4.5, cy + 0.5, 0.72, fg, 0.94);
        }
        BtnGlyph::Close => {
            let col = if hovered { [255, 255, 255] } else { fg };
            canvas.draw_capsule(cx - 4.0, cy - 4.0, cx + 4.0, cy + 4.0, 0.72, col, 0.95);
            canvas.draw_capsule(cx + 4.0, cy - 4.0, cx - 4.0, cy + 4.0, 0.72, col, 0.95);
        }
        BtnGlyph::LangToggle | BtnGlyph::HelpGuide => {}
    }
}

fn render_floating_bar_bgra(s: &FloatingBarState, dst: &mut [u8]) {
    let w = BAR_WIDTH as usize;
    let h = BAR_HEIGHT as usize;

    // 1. Calm native Windows 11 charcoal surfaces (#2B2B2B dock, #202020 footer) — no neon gradient stripe
    for y in 0..h {
        let (r, g, b) = if (y as i32) < FOOTER_TOP {
            (43u8, 43u8, 43u8) // #2B2B2B
        } else {
            (32u8, 32u8, 32u8) // #202020
        };
        let row_off = y * w * 4;
        for x in 0..w {
            let i = row_off + x * 4;
            dst[i] = b;
            dst[i + 1] = g;
            dst[i + 2] = r;
            dst[i + 3] = 255;
        }
    }

    let mut canvas = BgraCanvas {
        w: BAR_WIDTH,
        h: BAR_HEIGHT,
        pixels: dst,
    };

    // 2. Crisp 1px #3E3E3E hairlines (outer border + dock/footer divider)
    for x in 0..BAR_WIDTH {
        canvas.blend_px(x, 0, 62, 62, 62, 1.0);
        canvas.blend_px(x, FOOTER_TOP - 1, 62, 62, 62, 1.0);
        canvas.blend_px(x, BAR_HEIGHT - 1, 62, 62, 62, 1.0);
    }
    for y in 0..BAR_HEIGHT {
        canvas.blend_px(0, y, 62, 62, 62, 1.0);
        canvas.blend_px(BAR_WIDTH - 1, y, 62, 62, 62, 1.0);
    }

    // 3. PrismShot icon + understated 2x3 grip dots on left
    let logo_y = DOCK_TOP + (DOCK_BOTTOM - DOCK_TOP - LOGO_DIM as i32) / 2;
    canvas.blit_rgba_alpha(11, logo_y, LOGO_DIM, LOGO_DIM, &s.logo_rgba);
    for row in 0..3 {
        for col in 0..2 {
            let dx = 49.0 + col as f32 * 4.5;
            let dy = (DOCK_TOP + 17) as f32 + row as f32 * 10.0;
            canvas.draw_circle(dx, dy, 1.0, [107, 107, 107], 0.85);
        }
    }

    // 4. Crisp 1px #3E3E3E vertical group dividers
    for &dx in &DIVIDER_XS {
        for y in (DOCK_TOP + 9)..(DOCK_BOTTOM - 9) {
            canvas.blend_px(dx, y, 62, 62, 62, 1.0);
        }
    }

    // 5. Native Fluent neutral charcoal buttons + single restrained #0078D4 primary accent
    for (idx, btn) in s.buttons.iter().enumerate() {
        let hovered = s.hover_idx == Some(idx);
        let pressed = s.pressed_idx == Some(idx);
        let delay_active = btn.glyph == BtnGlyph::Delay && s.delay_secs > 0;

        let (top_rgb, bot_rgb, border_rgb, border_a) = if btn.danger {
            if pressed {
                ([165, 34, 22], [165, 34, 22], [165, 34, 22], 1.0)
            } else if hovered {
                ([196, 43, 28], [196, 43, 28], [196, 43, 28], 1.0)
            } else {
                ([52, 52, 52], [52, 52, 52], [62, 62, 62], 1.0)
            }
        } else if btn.accent {
            if pressed {
                ([0, 108, 190], [0, 108, 190], [0, 108, 190], 1.0)
            } else if hovered {
                ([25, 131, 214], [25, 131, 214], [51, 144, 217], 1.0)
            } else {
                ([0, 120, 212], [0, 120, 212], [26, 134, 217], 1.0)
            }
        } else if delay_active {
            if hovered {
                ([44, 62, 78], [44, 62, 78], [0, 120, 212], 1.0)
            } else {
                ([36, 52, 66], [36, 52, 66], [0, 120, 212], 1.0)
            }
        } else if pressed {
            ([47, 47, 47], [47, 47, 47], [72, 72, 72], 1.0)
        } else if hovered {
            ([63, 63, 63], [63, 63, 63], [82, 82, 82], 1.0)
        } else {
            ([52, 52, 52], [52, 52, 52], [62, 62, 62], 1.0)
        };

        let rad = if btn.compact { 5.0 } else { 6.0 };
        canvas.fill_rounded_rect_grad(btn.rect, rad, top_rgb, bot_rgb, border_rgb, border_a);

        let press_shift = if pressed { 1.0 } else { 0.0 };
        let gx = (btn.rect.left + btn.rect.right) as f32 * 0.5;
        if btn.compact {
            let gy = (btn.rect.top + btn.rect.bottom) as f32 * 0.5 + press_shift;
            draw_button_glyph(&mut canvas, btn.glyph, gx, gy, false, hovered, false);
        } else {
            let gy = btn.rect.top as f32 + 19.0 + press_shift;
            draw_button_glyph(
                &mut canvas,
                btn.glyph,
                gx,
                gy,
                btn.accent,
                hovered,
                delay_active,
            );
        }
    }

    // 6. Quiet indicator dot in footer strip
    let dot_rgb = if s.hover_idx.is_some() {
        [0, 120, 212] // Windows 11 accent blue
    } else if s.auto_save {
        [107, 107, 107]
    } else {
        [78, 78, 78]
    };
    canvas.draw_circle(16.0, (FOOTER_TOP + BAR_HEIGHT) as f32 * 0.5, 2.5, dot_rgb, 0.95);
}

unsafe fn paint_floating_bar(hdc: windows::Win32::Graphics::Gdi::HDC, s: &FloatingBarState) {
    let mem_dc = CreateCompatibleDC(hdc);
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: BAR_WIDTH,
            biHeight: -BAR_HEIGHT,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
    let dib = match CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
        Ok(b) => b,
        Err(_) => {
            let _ = DeleteDC(mem_dc);
            return;
        }
    };
    let old_bmp = SelectObject(mem_dc, dib);

    let slice = std::slice::from_raw_parts_mut(
        bits as *mut u8,
        (BAR_WIDTH as usize) * (BAR_HEIGHT as usize) * 4,
    );
    render_floating_bar_bgra(s, slice);

    let label_font = CreateFontW(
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
    let compact_font = CreateFontW(
        -12,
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
    let footer_bold = CreateFontW(
        -13,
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
    let footer_reg = CreateFontW(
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
    let keycap_font = CreateFontW(
        -12,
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
    SetBkMode(mem_dc, TRANSPARENT);

    let en = is_en();

    // 1. Draw crisp centered labels on every button
    for (idx, btn) in s.buttons.iter().enumerate() {
        let pressed = s.pressed_idx == Some(idx);
        let dy = if pressed { 1 } else { 0 };
        let base_lbl = if en { btn.label_en } else { btn.label_ko };
        if base_lbl.is_empty() {
            continue;
        }

        if btn.compact {
            let of = SelectObject(mem_dc, compact_font);
            SetTextColor(mem_dc, COLORREF(0x00EAEAEA));
            let mut rc = RECT {
                left: btn.rect.left,
                top: btn.rect.top + dy,
                right: btn.rect.right,
                bottom: btn.rect.bottom + dy,
            };
            let mut wide: Vec<u16> = base_lbl.encode_utf16().collect();
            DrawTextW(mem_dc, &mut wide, &mut rc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            SelectObject(mem_dc, of);
        } else {
            let of = SelectObject(mem_dc, label_font);
            let display_lbl = if btn.glyph == BtnGlyph::Delay && s.delay_secs > 0 {
                if en {
                    format!("{}s", s.delay_secs)
                } else {
                    format!("{}초", s.delay_secs)
                }
            } else {
                base_lbl.to_string()
            };
            let col = if btn.glyph == BtnGlyph::Delay && s.delay_secs > 0 {
                COLORREF(0x00E6A95A) // restrained Fluent light blue BGR (#5AA9E6)
            } else if btn.accent {
                COLORREF(0x00FFFFFF)
            } else {
                COLORREF(0x00EAEAEA)
            };
            SetTextColor(mem_dc, col);
            let mut rc = RECT {
                left: btn.rect.left + 1,
                top: btn.rect.top + 33 + dy,
                right: btn.rect.right - 1,
                bottom: btn.rect.bottom - 3 + dy,
            };
            let mut wide: Vec<u16> = display_lbl.encode_utf16().collect();
            DrawTextW(mem_dc, &mut wide, &mut rc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            SelectObject(mem_dc, of);
        }
    }

    // 2. Draw integrated high-contrast Shortcut & Usage Hint Footer Strip
    let f_top = FOOTER_TOP;
    let f_bot = BAR_HEIGHT - 1;
    if let Some(hidx) = s.hover_idx {
        let btn = &s.buttons[hidx];
        let full_name = if en { btn.full_en } else { btn.full_ko };
        let desc = if en { btn.desc_en } else { btn.desc_ko };

        // Measure & draw tool title
        let of = SelectObject(mem_dc, footer_bold);
        SetTextColor(mem_dc, COLORREF(0x00F3F3F3));
        let mut wide_name: Vec<u16> = full_name.encode_utf16().collect();
        let mut m_name = RECT::default();
        DrawTextW(mem_dc, &mut wide_name, &mut m_name, DT_CALCRECT | DT_SINGLELINE);
        let name_w = m_name.right - m_name.left;
        let mut name_rc = RECT {
            left: 26,
            top: f_top,
            right: 26 + name_w + 4,
            bottom: f_bot,
        };
        DrawTextW(mem_dc, &mut wide_name, &mut name_rc, DT_LEFT | DT_VCENTER | DT_SINGLELINE);

        // Restrained Windows 11 keycap badge
        let mut cursor_x = name_rc.right + 10;
        let shortcut_label = if btn.glyph == BtnGlyph::Region && s.prtscn_enabled {
            "PrintScreen / Ctrl + Shift + 2"
        } else {
            btn.shortcut
        };
        if !shortcut_label.is_empty() {
            SelectObject(mem_dc, keycap_font);
            let mut wide_sc: Vec<u16> = shortcut_label.encode_utf16().collect();
            let mut m_sc = RECT::default();
            DrawTextW(mem_dc, &mut wide_sc, &mut m_sc, DT_CALCRECT | DT_SINGLELINE);
            let pill_w = (m_sc.right - m_sc.left) + 14;
            let pill_rc = RECT {
                left: cursor_x,
                top: f_top + 4,
                right: cursor_x + pill_w,
                bottom: f_bot - 4,
            };

            let p_brush = CreateSolidBrush(COLORREF(0x00343434));
            let p_pen = CreatePen(PS_SOLID, 1, COLORREF(0x004A4A4A));
            let old_p = SelectObject(mem_dc, p_pen);
            let old_b = SelectObject(mem_dc, p_brush);
            let _ = RoundRect(
                mem_dc,
                pill_rc.left,
                pill_rc.top,
                pill_rc.right,
                pill_rc.bottom,
                5,
                5,
            );
            SelectObject(mem_dc, old_b);
            SelectObject(mem_dc, old_p);
            let _ = DeleteObject(p_brush);
            let _ = DeleteObject(p_pen);

            SetTextColor(mem_dc, COLORREF(0x00E6E6E6));
            let mut sc_rc = pill_rc;
            DrawTextW(mem_dc, &mut wide_sc, &mut sc_rc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            cursor_x = pill_rc.right + 12;
        }

        // Concise usage description
        SelectObject(mem_dc, footer_reg);
        SetTextColor(mem_dc, COLORREF(0x00B8B8B8));
        let mut desc_rc = RECT {
            left: cursor_x,
            top: f_top,
            right: BAR_WIDTH - 14,
            bottom: f_bot,
        };
        let mut wide_desc: Vec<u16> = desc.encode_utf16().collect();
        DrawTextW(mem_dc, &mut wide_desc, &mut desc_rc, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
        SelectObject(mem_dc, of);
    } else {
        let of = SelectObject(mem_dc, footer_reg);
        SetTextColor(mem_dc, COLORREF(0x009E9E9E));
        let idle_left = tr(
            "로고 드래그: 이동  ·  우클릭: 메뉴  ·  ? 단축키",
            "Drag logo to move  ·  Right-click: menu  ·  ? Guide",
        );
        let mut lrc = RECT {
            left: 26,
            top: f_top,
            right: BAR_WIDTH - 245,
            bottom: f_bot,
        };
        let mut wl: Vec<u16> = idle_left.encode_utf16().collect();
        DrawTextW(mem_dc, &mut wl, &mut lrc, DT_LEFT | DT_VCENTER | DT_SINGLELINE);

        let right_status = if en {
            format!(
                "Delay {}s  ·  Auto-save {}  ·  {}",
                s.delay_secs,
                if s.auto_save { "ON" } else { "OFF" },
                APP_VERSION
            )
        } else {
            format!(
                "지연 {}초  ·  자동저장 {}  ·  {}",
                s.delay_secs,
                if s.auto_save { "ON" } else { "OFF" },
                APP_VERSION
            )
        };
        SetTextColor(mem_dc, COLORREF(0x009E9E9E));
        let mut rrc = RECT {
            left: BAR_WIDTH - 270,
            top: f_top,
            right: BAR_WIDTH - 14,
            bottom: f_bot,
        };
        let mut wr: Vec<u16> = right_status.encode_utf16().collect();
        DrawTextW(mem_dc, &mut wr, &mut rrc, DT_RIGHT | DT_VCENTER | DT_SINGLELINE);
        SelectObject(mem_dc, of);
    }

    let _ = DeleteObject(label_font);
    let _ = DeleteObject(compact_font);
    let _ = DeleteObject(footer_bold);
    let _ = DeleteObject(footer_reg);
    let _ = DeleteObject(keycap_font);

    let _ = BitBlt(hdc, 0, 0, BAR_WIDTH, BAR_HEIGHT, mem_dc, 0, 0, SRCCOPY);
    SelectObject(mem_dc, old_bmp);
    let _ = DeleteObject(dib);
    let _ = DeleteDC(mem_dc);
}

// ---------------------------------------------------------------------------
// Interactive Shortcuts & Quick-Start Guide Modal Window (`?` Button)
// ---------------------------------------------------------------------------

fn guide_link_rects(cw: i32, ch: i32) -> [RECT; 2] {
    let top = (ch - 38).max(0);
    let bot = (ch - 10).max(top + 1);
    let r0 = RECT {
        left: 24,
        top,
        right: 268.min((cw - 140).max(100)),
        bottom: bot,
    };
    let r1 = RECT {
        left: r0.right + 10,
        top,
        right: (r0.right + 148).min((cw - 76).max(r0.right + 60)),
        bottom: bot,
    };
    [r0, r1]
}

fn open_shortcuts_guide() {
    let win_w = 680;
    let win_h = 590;
    let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) }.max(800);
    let screen_h = unsafe { GetSystemMetrics(SM_CYSCREEN) }.max(600);
    let pos_x = ((screen_w - win_w) / 2).max(0);
    let pos_y = ((screen_h - win_h) / 2).max(0);

    GUIDE_HOVER.with(|h| *h.borrow_mut() = None);

    let big_icon = create_app_hicon(48).ok();
    let small_icon = create_app_hicon(16).ok();

    unsafe {
        let Ok(hinstance) = GetModuleHandleW(None) else {
            return;
        };
        let class_name = w!("PrismShotShortcutsGuide");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(guide_wnd_proc),
            hInstance: hinstance.into(),
            hIcon: big_icon.unwrap_or_default(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let title = tr("PrismShot — 단축키 및 도움말", "PrismShot — Shortcuts & Guide");
        let wide_t: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();

        let Ok(hwnd) = CreateWindowExW(
            WS_EX_APPWINDOW | WS_EX_TOPMOST,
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
        ) else {
            return;
        };

        let dark: u32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWINDOWATTRIBUTE(20), // DWMWA_USE_IMMERSIVE_DARK_MODE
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

        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = InvalidateRect(hwnd, None, false);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        if let Some(ico) = big_icon {
            let _ = DestroyIcon(ico);
        }
        if let Some(ico) = small_icon {
            let _ = DestroyIcon(ico);
        }
    }
}

unsafe extern "system" fn guide_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_MOUSEMOVE => {
            let (x, y) = lparam_xy(lparam);
            let mut cr = RECT::default();
            let _ = GetClientRect(hwnd, &mut cr);
            let links = guide_link_rects(cr.right - cr.left, cr.bottom - cr.top);
            let next_hover = links.iter().position(|r| {
                x >= r.left && x <= r.right && y >= r.top && y <= r.bottom
            });
            if next_hover.is_some() {
                if let Ok(hand) = LoadCursorW(None, IDC_HAND) {
                    let _ = SetCursor(hand);
                }
            }
            let changed = GUIDE_HOVER.with(|h| {
                let mut b = h.borrow_mut();
                if *b != next_hover {
                    *b = next_hover;
                    true
                } else {
                    false
                }
            });
            if changed {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = lparam_xy(lparam);
            let mut cr = RECT::default();
            let _ = GetClientRect(hwnd, &mut cr);
            let links = guide_link_rects(cr.right - cr.left, cr.bottom - cr.top);
            if links.iter().any(|r| x >= r.left && x <= r.right && y >= r.top && y <= r.bottom) {
                crate::qr::open_http_url(BLOG_URL);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if (wparam.0 & 0xFFFF) as u16 == VK_ESCAPE.0 {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut cr = RECT::default();
            let _ = GetClientRect(hwnd, &mut cr);
            let hover_idx = GUIDE_HOVER.with(|h| *h.borrow());
            paint_shortcuts_guide(hdc, cr.right - cr.left, cr.bottom - cr.top, hover_idx);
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

unsafe fn paint_shortcuts_guide(
    hdc: windows::Win32::Graphics::Gdi::HDC,
    cw: i32,
    ch: i32,
    hover_link: Option<usize>,
) {
    let cw = cw.max(1);
    let ch = ch.max(1);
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

    let header_f = CreateFontW(-17, 0, 0, 0, 600, 0, 0, 0, 1, 0, 0, 5, 0, PCWSTR(w!("Segoe UI").as_ptr()));
    let sec_f = CreateFontW(-13, 0, 0, 0, 600, 0, 0, 0, 1, 0, 0, 5, 0, PCWSTR(w!("Segoe UI").as_ptr()));
    let key_f = CreateFontW(-12, 0, 0, 0, 600, 0, 0, 0, 1, 0, 0, 5, 0, PCWSTR(w!("Segoe UI").as_ptr()));
    let body_f = CreateFontW(-13, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, PCWSTR(w!("Segoe UI").as_ptr()));
    SetBkMode(mem_dc, TRANSPARENT);

    let old_f = SelectObject(mem_dc, header_f);
    SetTextColor(mem_dc, COLORREF(0x00F3F3F3));
    let mut h_rc = RECT { left: 24, top: 16, right: cw - 24, bottom: 44 };
    let mut wh: Vec<u16> = tr("PrismShot 단축키", "PrismShot Shortcuts")
        .encode_utf16()
        .collect();
    DrawTextW(mem_dc, &mut wh, &mut h_rc, DT_LEFT | DT_VCENTER | DT_SINGLELINE);

    let draw_row = |y: i32, key: &str, desc: &str| {
        let pill = RECT { left: 24, top: y, right: 184, bottom: y + 23 };
        let pb = CreateSolidBrush(COLORREF(0x00343434));
        let pp = CreatePen(PS_SOLID, 1, COLORREF(0x00454545));
        let op = SelectObject(mem_dc, pp);
        let ob = SelectObject(mem_dc, pb);
        let _ = RoundRect(mem_dc, pill.left, pill.top, pill.right, pill.bottom, 5, 5);
        SelectObject(mem_dc, ob);
        SelectObject(mem_dc, op);
        let _ = DeleteObject(pb);
        let _ = DeleteObject(pp);

        SelectObject(mem_dc, key_f);
        SetTextColor(mem_dc, COLORREF(0x00E6E6E6));
        let mut krc = pill;
        let mut wk: Vec<u16> = key.encode_utf16().collect();
        DrawTextW(mem_dc, &mut wk, &mut krc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);

        SelectObject(mem_dc, body_f);
        SetTextColor(mem_dc, COLORREF(0x00C8C8C8));
        let mut drc = RECT { left: 200, top: y, right: cw - 20, bottom: y + 23 };
        let mut wd: Vec<u16> = desc.encode_utf16().collect();
        DrawTextW(mem_dc, &mut wd, &mut drc, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
    };

    let draw_sec = |y: i32, title: &str| {
        SelectObject(mem_dc, sec_f);
        SetTextColor(mem_dc, COLORREF(0x00F3F3F3));
        let mut src = RECT { left: 24, top: y, right: cw - 24, bottom: y + 22 };
        let mut ws: Vec<u16> = title.encode_utf16().collect();
        DrawTextW(mem_dc, &mut ws, &mut src, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
    };

    draw_sec(52, tr("캡쳐 및 화면 녹화", "Capture & Recording"));
    let capture_rows = [
        ("Ctrl + Shift + 2", tr("영역 캡쳐 (트레이에서 PrintScreen 연동 가능)", "Region capture (optional PrintScreen key)")),
        ("Ctrl + Shift + 5", tr("창 캡쳐 (그림자 제외 자동 감지)", "Window capture (borderless)")),
        ("Ctrl + Shift + 1", tr("전체 화면 캡쳐", "Full screen capture")),
        ("Ctrl + Shift + 3 / 4", tr("종스크롤 (3: 자동 · 4: 수동)", "Vertical scroll (3: Auto · 4: Manual)")),
        ("Ctrl + Shift + 7", tr("횡스크롤 (자동 가로 스크롤)", "Horizontal scroll (auto)")),
        ("Ctrl + Shift + 8 / 9", tr("녹화 (8: MP4 · 9: GIF · Esc/F9 중지 · 영역 선택 후 지연 적용)", "Record (8: MP4 · 9: GIF · Esc/F9 stop · delay runs after selection)")),
        ("Ctrl + Shift + 6", tr("색상 추출 (클릭 HEX · Shift+클릭 RGB)", "Color picker (HEX · Shift+Click RGB)")),
    ];
    let mut y = 78;
    for (k, d) in capture_rows {
        draw_row(y, k, d);
        y += 29;
    }

    y += 12;
    draw_sec(y, tr("주석 편집기", "Annotation Editor"));
    y += 26;
    let editor_rows = [
        ("V  /  더블클릭", tr("선택·이동·크기조절 · 텍스트 더블클릭 수정", "Select, move, resize · double-click text to edit")),
        ("R · E · L · A · P · H", tr("사각형 · 타원 · 직선 · 화살표 · 펜 · 형광펜", "Rect · Oval · Line · Arrow · Pen · Highlighter")),
        ("T · Q · N · M · B · S", tr("텍스트 · 말풍선 · 번호 · 모자이크 · 블러 · 강조", "Text · Callout · Step · Mosaic · Blur · Spotlight")),
        ("Ctrl+Z  /  Ctrl+Y", tr("실행취소 / 다시실행", "Undo / Redo")),
        ("O  /  Ctrl+Shift+O", tr("OCR 복사 / 표 OCR (TSV)", "Copy OCR / Table OCR (TSV)")),
        ("Ctrl+Q  /  Pin", tr("QR·바코드 인식 / 화면 고정", "Decode QR/Barcode / Pin to screen")),
    ];
    for (k, d) in editor_rows {
        draw_row(y, k, d);
        y += 29;
    }

    // Discreet native footer bar with blog / updates links
    let footer_rc = RECT {
        left: 0,
        top: (ch - 48).max(0),
        right: cw,
        bottom: ch,
    };
    let fbg = CreateSolidBrush(COLORREF(0x002B2B2B));
    FillRect(mem_dc, &footer_rc, fbg);
    let _ = DeleteObject(fbg);

    let sep = CreateSolidBrush(COLORREF(0x003E3E3E));
    let sep_rc = RECT { left: 0, top: footer_rc.top, right: cw, bottom: footer_rc.top + 1 };
    FillRect(mem_dc, &sep_rc, sep);
    let _ = DeleteObject(sep);

    let links = guide_link_rects(cw, ch);
    let link_labels = [
        tr("더 많은 무료 도구 · Daily Utility Box", "More Free Tools · Blog"),
        tr("업데이트 확인", "Check Updates"),
    ];
    for (i, (rc, lbl)) in links.iter().zip(link_labels.iter()).enumerate() {
        let hovered = hover_link == Some(i);
        let fill_col = if hovered { COLORREF(0x003B3B3B) } else { COLORREF(0x00343434) };
        let br = CreateSolidBrush(fill_col);
        let pen = CreatePen(PS_SOLID, 1, if hovered { COLORREF(0x00525252) } else { COLORREF(0x00454545) });
        let op = SelectObject(mem_dc, pen);
        let ob = SelectObject(mem_dc, br);
        let _ = RoundRect(mem_dc, rc.left, rc.top, rc.right, rc.bottom, 5, 5);
        SelectObject(mem_dc, ob);
        SelectObject(mem_dc, op);
        let _ = DeleteObject(br);
        let _ = DeleteObject(pen);

        SelectObject(mem_dc, key_f);
        SetTextColor(
            mem_dc,
            if i == 0 {
                COLORREF(0x00E6A95A) // subtle Fluent link blue #5AA9E6
            } else {
                COLORREF(0x00EAEAEA)
            },
        );
        let mut r = *rc;
        let mut wl: Vec<u16> = lbl.encode_utf16().collect();
        DrawTextW(mem_dc, &mut wl, &mut r, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
    }

    SelectObject(mem_dc, body_f);
    SetTextColor(mem_dc, COLORREF(0x008A8A8A));
    let mut vrc = RECT {
        left: cw - 72,
        top: footer_rc.top,
        right: cw - 20,
        bottom: ch,
    };
    let mut wv: Vec<u16> = APP_VERSION.encode_utf16().collect();
    DrawTextW(mem_dc, &mut wv, &mut vrc, DT_RIGHT | DT_VCENTER | DT_SINGLELINE);

    SelectObject(mem_dc, old_f);
    let _ = DeleteObject(header_f);
    let _ = DeleteObject(sec_f);
    let _ = DeleteObject(key_f);
    let _ = DeleteObject(body_f);

    let _ = BitBlt(hdc, 0, 0, cw, ch, mem_dc, 0, 0, SRCCOPY);
    SelectObject(mem_dc, old_bmp);
    let _ = DeleteObject(bmp);
    let _ = DeleteDC(mem_dc);
}

fn set_floating_bar_visible(visible: bool) {
    let hwnd = TRAY_STATE.with(|cell| {
        let mut borrow = cell.borrow_mut();
        if let Some(s) = borrow.as_mut() {
            s.floating_visible = visible;
            Some(s.floating_hwnd)
        } else {
            None
        }
    });
    if let Some(fh) = hwnd {
        unsafe {
            if visible {
                let _ = SetWindowDisplayAffinity(fh, WDA_EXCLUDEFROMCAPTURE);
                let _ = ShowWindow(fh, SW_SHOWNOACTIVATE);
                let _ = InvalidateRect(fh, None, false);
            } else {
                let _ = ShowWindow(fh, SW_HIDE);
            }
        }
    }
}

fn write_utf16_fixed(buf: &mut [u16], text: &str) {
    let encoded: Vec<u16> = text.encode_utf16().collect();
    let n = encoded.len().min(buf.len().saturating_sub(1));
    buf[..n].copy_from_slice(&encoded[..n]);
    buf[n] = 0;
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_HOTKEY => {
            match wparam.0 as i32 {
                HK_FULLSCREEN => execute_command(hwnd, CMD_FULLSCREEN),
                HK_REGION | HK_PRTSCN => execute_command(hwnd, CMD_REGION),
                HK_SCROLL_AUTO => execute_command(hwnd, CMD_SCROLL_AUTO),
                HK_SCROLL_MANUAL => execute_command(hwnd, CMD_SCROLL_MANUAL),
                HK_WINDOW => execute_command(hwnd, CMD_WINDOW),
                HK_COLOR_PICKER => execute_command(hwnd, CMD_COLOR_PICKER),
                HK_HSCROLL_AUTO => execute_command(hwnd, CMD_HSCROLL_AUTO),
                HK_RECORD_MP4 => execute_command(hwnd, CMD_RECORD_MP4),
                HK_RECORD_GIF => execute_command(hwnd, CMD_RECORD_GIF),
                _ => {}
            }
            LRESULT(0)
        }
        WM_TRAY_ICON => {
            let ev = (lparam.0 & 0xFFFF) as u32;
            if ev == WM_RBUTTONUP {
                show_context_menu(hwnd);
            } else if ev == WM_LBUTTONUP {
                execute_command(hwnd, CMD_TOGGLE_FLOATING);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let cmd = wparam.0 & 0xFFFF;
            execute_command(hwnd, cmd);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn append_menu_str(
    menu: windows::Win32::UI::WindowsAndMessaging::HMENU,
    flags: windows::Win32::UI::WindowsAndMessaging::MENU_ITEM_FLAGS,
    id: usize,
    text: &str,
) {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let _ = AppendMenuW(menu, flags, id, PCWSTR(wide.as_ptr()));
}

unsafe fn show_context_menu(hwnd: HWND) {
    let Ok(menu) = CreatePopupMenu() else {
        return;
    };
    let (is_visible, delay_secs, auto_save, prtscn_enabled, hist_len) = TRAY_STATE.with(|cell| {
        cell.borrow()
            .as_ref()
            .map(|s| {
                (
                    s.floating_visible,
                    s.delay_secs,
                    s.auto_save,
                    s.prtscn_enabled,
                    s.history.len(),
                )
            })
            .unwrap_or((false, 0, true, false, 0))
    });
    let startup_on = is_startup_enabled();

    let toggle_label = if is_visible {
        tr("플로팅 바 숨기기", "Hide Floating Bar")
    } else {
        tr("플로팅 바 표시", "Show Floating Bar")
    };
    append_menu_str(menu, MF_STRING, CMD_TOGGLE_FLOATING, toggle_label);
    append_menu_str(
        menu,
        MF_STRING,
        CMD_OPEN_GUIDE,
        tr("단축키 & 사용 가이드 (?)", "Shortcuts & Quick Guide (?)"),
    );
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    append_menu_str(menu, MF_STRING, CMD_REGION, tr("영역 캡쳐\tCtrl+Shift+2", "Region Capture\tCtrl+Shift+2"));
    append_menu_str(menu, MF_STRING, CMD_WINDOW, tr("창 캡쳐\tCtrl+Shift+5", "Window Capture\tCtrl+Shift+5"));
    append_menu_str(menu, MF_STRING, CMD_FREEFORM, tr("자유형 캡쳐 (올가미)", "Freeform Lasso Capture"));
    append_menu_str(menu, MF_STRING, CMD_FULLSCREEN, tr("전체 화면 캡쳐\tCtrl+Shift+1", "Full Screen Capture\tCtrl+Shift+1"));
    append_menu_str(menu, MF_STRING, CMD_SCROLL_AUTO, tr("종스크롤 캡쳐 (자동)\tCtrl+Shift+3", "Vertical Scroll (Auto)\tCtrl+Shift+3"));
    append_menu_str(menu, MF_STRING, CMD_SCROLL_MANUAL, tr("종스크롤 캡쳐 (수동)\tCtrl+Shift+4", "Vertical Scroll (Manual)\tCtrl+Shift+4"));
    append_menu_str(menu, MF_STRING, CMD_HSCROLL_AUTO, tr("횡스크롤 캡쳐 (자동)\tCtrl+Shift+7", "Horizontal Scroll (Auto)\tCtrl+Shift+7"));
    append_menu_str(menu, MF_STRING, CMD_HSCROLL_MANUAL, tr("횡스크롤 캡쳐 (수동)", "Horizontal Scroll (Manual)"));
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    append_menu_str(menu, MF_STRING, CMD_RECORD_MP4, tr("화면 녹화 (MP4 + 오디오)\tCtrl+Shift+8", "Record Screen (MP4 + Audio)\tCtrl+Shift+8"));
    append_menu_str(menu, MF_STRING, CMD_RECORD_GIF, tr("화면 녹화 (GIF)\tCtrl+Shift+9", "Record Screen (GIF)\tCtrl+Shift+9"));
    append_menu_str(menu, MF_STRING, CMD_COLOR_PICKER, tr("색상 추출기 (스포이드)\tCtrl+Shift+6", "Color Picker (Eyedropper)\tCtrl+Shift+6"));
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

    let delay_str = if is_en() {
        format!("Capture Delay: {}s (Click to cycle)", delay_secs)
    } else {
        format!("캡쳐 지연 타이머: {}초 (클릭 전환)", delay_secs)
    };
    append_menu_str(menu, MF_STRING, CMD_CYCLE_DELAY, &delay_str);
    append_menu_str(
        menu,
        MF_STRING | if auto_save { MF_CHECKED } else { MF_UNCHECKED },
        CMD_TOGGLE_AUTOSAVE,
        tr("자동 저장 (Pictures\\PrismShot)", "Auto-Save (Pictures\\PrismShot)"),
    );
    append_menu_str(
        menu,
        MF_STRING | if prtscn_enabled { MF_CHECKED } else { MF_UNCHECKED },
        CMD_TOGGLE_PRTSCN,
        tr("PrintScreen 키로 영역 캡쳐", "Use PrintScreen Key for Region Capture"),
    );
    append_menu_str(
        menu,
        MF_STRING | if startup_on { MF_CHECKED } else { MF_UNCHECKED },
        CMD_TOGGLE_STARTUP,
        tr("Windows 시작 시 자동 실행", "Launch Automatically on Windows Startup"),
    );
    append_menu_str(
        menu,
        MF_STRING,
        CMD_TOGGLE_LANG,
        tr("Language: English로 전환", "언어: 한국어(Korean)로 전환"),
    );

    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    let hist_str = if is_en() {
        format!("Recent Capture History ({})", hist_len)
    } else {
        format!("최근 캡쳐 히스토리 갤러리 ({}개)", hist_len)
    };
    append_menu_str(menu, MF_STRING, CMD_OPEN_HISTORY, &hist_str);
    append_menu_str(menu, MF_STRING, CMD_OPEN_LAST, tr("마지막 캡쳐 편집기 열기", "Open Last Capture in Editor"));
    append_menu_str(menu, MF_STRING, CMD_OPEN_FOLDER, tr("저장 폴더 열기", "Open Save Folder"));
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    append_menu_str(
        menu,
        MF_STRING,
        CMD_OPEN_BLOG,
        tr("더 많은 무료 도구 · Daily Utility Box", "More Free Tools · Blog"),
    );
    append_menu_str(
        menu,
        MF_STRING,
        CMD_CHECK_UPDATES,
        tr("업데이트 확인", "Check Updates"),
    );
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    append_menu_str(menu, MF_STRING, CMD_EXIT, tr("종료", "Exit"));

    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    let _ = SetForegroundWindow(hwnd);
    let _ = TrackPopupMenu(menu, TPM_LEFTALIGN | TPM_BOTTOMALIGN, pt.x, pt.y, 0, hwnd, None);
    let _ = DestroyMenu(menu);
}

fn capture_mode_label(cmd: usize) -> &'static str {
    match cmd {
        CMD_FULLSCREEN => tr("전체 화면", "Full Screen"),
        CMD_REGION => tr("영역 캡쳐", "Region"),
        CMD_WINDOW => tr("창 캡쳐", "Window"),
        CMD_FREEFORM => tr("자유형", "Freeform"),
        CMD_SCROLL_AUTO => tr("자동 종스크롤", "Auto V-Scroll"),
        CMD_SCROLL_MANUAL => tr("수동 종스크롤", "Manual V-Scroll"),
        CMD_HSCROLL_AUTO => tr("자동 횡스크롤", "Auto H-Scroll"),
        CMD_HSCROLL_MANUAL => tr("수동 횡스크롤", "Manual H-Scroll"),
        _ => tr("캡쳐", "Capture"),
    }
}

fn execute_command(hwnd: HWND, cmd: usize) {
    match cmd {
        CMD_EXIT => {
            let fh = TRAY_STATE.with(|cell| cell.borrow().as_ref().map(|s| s.floating_hwnd));
            unsafe {
                if let Some(f) = fh {
                    let _ = DestroyWindow(f);
                }
                let _ = DestroyWindow(hwnd);
            }
            return;
        }
        CMD_OPEN_FOLDER => {
            let dir = default_save_dir();
            let _ = Command::new("explorer.exe").arg(dir).spawn();
            return;
        }
        CMD_HIDE_FLOATING => {
            set_floating_bar_visible(false);
            return;
        }
        CMD_TOGGLE_FLOATING => {
            let cur = TRAY_STATE.with(|cell| {
                cell.borrow()
                    .as_ref()
                    .map(|s| s.floating_visible)
                    .unwrap_or(false)
            });
            set_floating_bar_visible(!cur);
            return;
        }
        CMD_TOGGLE_LANG => {
            let _ = toggle_lang();
            let fh = TRAY_STATE.with(|cell| cell.borrow().as_ref().map(|s| s.floating_hwnd));
            if let Some(f) = fh {
                unsafe {
                    let _ = InvalidateRect(f, None, false);
                }
            }
            return;
        }
        CMD_OPEN_GUIDE => {
            open_shortcuts_guide();
            return;
        }
        CMD_OPEN_BLOG | CMD_CHECK_UPDATES => {
            crate::qr::open_http_url(BLOG_URL);
            return;
        }
        CMD_CYCLE_DELAY => {
            let (new_delay, fh) = TRAY_STATE.with(|cell| {
                let mut b = cell.borrow_mut();
                if let Some(s) = b.as_mut() {
                    s.delay_secs = next_delay_secs(s.delay_secs);
                    (s.delay_secs, Some(s.floating_hwnd))
                } else {
                    (0, None)
                }
            });
            FLOATING_STATE.with(|cell| {
                if let Some(fs) = cell.borrow_mut().as_mut() {
                    fs.delay_secs = new_delay;
                }
            });
            if let Some(f) = fh {
                unsafe {
                    let _ = InvalidateRect(f, None, false);
                }
            }
            return;
        }
        CMD_TOGGLE_AUTOSAVE => {
            let (enabled, icon, fh) = TRAY_STATE.with(|cell| {
                let mut b = cell.borrow_mut();
                if let Some(s) = b.as_mut() {
                    s.auto_save = !s.auto_save;
                    (s.auto_save, s.tray_icon, Some(s.floating_hwnd))
                } else {
                    (false, HICON::default(), None)
                }
            });
            FLOATING_STATE.with(|cell| {
                if let Some(fs) = cell.borrow_mut().as_mut() {
                    fs.auto_save = enabled;
                }
            });
            if let Some(f) = fh {
                unsafe {
                    let _ = InvalidateRect(f, None, false);
                }
            }
            unsafe {
                show_tray_balloon(
                    hwnd,
                    icon,
                    tr("자동 저장 설정", "Auto-Save Setting"),
                    if enabled {
                        tr(
                            "캡쳐 시 Pictures\\PrismShot 폴더에 자동 저장됩니다.",
                            "Captures will auto-save to Pictures\\PrismShot.",
                        )
                    } else {
                        tr("자동 저장이 해제되었습니다.", "Auto-save has been disabled.")
                    },
                );
            }
            return;
        }
        CMD_TOGGLE_PRTSCN => {
            let (was_on, icon, fh) = TRAY_STATE.with(|cell| {
                cell.borrow()
                    .as_ref()
                    .map(|s| (s.prtscn_enabled, s.tray_icon, Some(s.floating_hwnd)))
                    .unwrap_or((false, HICON::default(), None))
            });
            unsafe {
                if was_on {
                    let _ = UnregisterHotKey(hwnd, HK_PRTSCN);
                    TRAY_STATE.with(|cell| {
                        if let Some(s) = cell.borrow_mut().as_mut() {
                            s.prtscn_enabled = false;
                        }
                    });
                    FLOATING_STATE.with(|cell| {
                        if let Some(fs) = cell.borrow_mut().as_mut() {
                            fs.prtscn_enabled = false;
                        }
                    });
                    show_tray_balloon(
                        hwnd,
                        icon,
                        tr("PrintScreen 연동 해제", "PrintScreen Disabled"),
                        tr(
                            "PrintScreen 단축키 등록을 해제했습니다.",
                            "PrintScreen shortcut has been unregistered.",
                        ),
                    );
                } else {
                    let ok = RegisterHotKey(
                        hwnd,
                        HK_PRTSCN,
                        HOT_KEY_MODIFIERS(MOD_NOREPEAT.0),
                        VK_SNAPSHOT.0 as u32,
                    )
                    .is_ok();
                    TRAY_STATE.with(|cell| {
                        if let Some(s) = cell.borrow_mut().as_mut() {
                            s.prtscn_enabled = ok;
                        }
                    });
                    FLOATING_STATE.with(|cell| {
                        if let Some(fs) = cell.borrow_mut().as_mut() {
                            fs.prtscn_enabled = ok;
                        }
                    });
                    if ok {
                        show_tray_balloon(
                            hwnd,
                            icon,
                            tr("PrintScreen 연동 완료", "PrintScreen Enabled"),
                            tr(
                                "이제 PrintScreen 키를 누르면 영역 캡쳐가 실행됩니다.",
                                "Press PrintScreen anytime to start Region Capture.",
                            ),
                        );
                    } else {
                        show_tray_balloon(
                            hwnd,
                            icon,
                            tr("PrintScreen 키 사용 중", "PrintScreen Key Reserved"),
                            tr(
                                "Windows 설정 > 접근성 > 키보드에서 'Print Screen 키를 사용하여 화면 캡처 열기'를 끄면 연동할 수 있습니다.",
                                "Turn off 'Use the Print Screen key to open screen capture' in Windows Settings > Accessibility > Keyboard.",
                            ),
                        );
                    }
                }
                if let Some(f) = fh {
                    let _ = InvalidateRect(f, None, false);
                }
            }
            return;
        }
        CMD_TOGGLE_STARTUP => {
            let icon = TRAY_STATE.with(|c| {
                c.borrow()
                    .as_ref()
                    .map(|s| s.tray_icon)
                    .unwrap_or_default()
            });
            let next = !is_startup_enabled();
            match set_startup_enabled(next) {
                Ok(()) => unsafe {
                    show_tray_balloon(
                        hwnd,
                        icon,
                        tr("Windows 시작 프로그램 설정", "Windows Startup"),
                        if next {
                            tr(
                                "Windows 로그인 시 PrismShot이 자동 실행됩니다.",
                                "PrismShot will start automatically on Windows login.",
                            )
                        } else {
                            tr(
                                "Windows 시작 시 자동 실행이 해제되었습니다.",
                                "Auto-start on Windows login has been disabled.",
                            )
                        },
                    );
                },
                Err(e) => show_error_box(&format!("{}: {}", tr("시작 프로그램 설정 실패", "Startup setting failed"), e)),
            }
            return;
        }
        _ => {}
    }

    struct EnterInfo {
        backend: Box<dyn CaptureBackend>,
        floating_hwnd: HWND,
        tray_icon: HICON,
        was_floating_visible: bool,
        delay_secs: u32,
        auto_save: bool,
        last_capture: Option<CapturedImage>,
        history_snapshot: Vec<crate::history::HistoryEntry>,
    }

    let enter_info: Option<EnterInfo> = TRAY_STATE.with(|cell| {
        let mut borrow = cell.borrow_mut();
        let s = borrow.as_mut()?;
        if s.busy {
            return None;
        }
        let backend = s.backend.take()?;
        s.busy = true;
        Some(EnterInfo {
            backend,
            floating_hwnd: s.floating_hwnd,
            tray_icon: s.tray_icon,
            was_floating_visible: s.floating_visible,
            delay_secs: s.delay_secs,
            auto_save: s.auto_save,
            last_capture: s.history.latest(),
            history_snapshot: s.history.snapshot(),
        })
    });

    let Some(info) = enter_info else {
        return;
    };

    let is_capture_cmd = matches!(
        cmd,
        CMD_FULLSCREEN
            | CMD_REGION
            | CMD_WINDOW
            | CMD_FREEFORM
            | CMD_SCROLL_AUTO
            | CMD_SCROLL_MANUAL
            | CMD_HSCROLL_AUTO
            | CMD_HSCROLL_MANUAL
            | CMD_COLOR_PICKER
            | CMD_RECORD_MP4
            | CMD_RECORD_GIF
    );

    if is_capture_cmd && info.was_floating_visible {
        unsafe {
            let _ = ShowWindow(info.floating_hwnd, SW_HIDE);
        }
        thread::sleep(Duration::from_millis(70));
    }

    let mut cancelled_by_delay = false;
    if is_capture_cmd && should_delay_before_selection(cmd) && info.delay_secs > 0 {
        if !run_delay_countdown(info.delay_secs) {
            cancelled_by_delay = true;
        }
    }

    let mut picked_color: Option<String> = None;
    let mut record_done_msg: Option<String> = None;

    let captured_result: Result<Option<CapturedImage>> = if cancelled_by_delay {
        Ok(None)
    } else {
        match cmd {
            CMD_FULLSCREEN => info.backend.capture_virtual_desktop().map(Some),
            CMD_REGION => (|| {
                let frozen = info.backend.capture_virtual_desktop()?;
                if let Some(region) = select_region_overlay(
                    &frozen,
                    tr(
                        "영역 캡쳐: 드래그하여 영역을 선택하세요 (Enter 전체 · Esc 취소)",
                        "Region Capture: Drag to select area (Enter: Full · Esc: Cancel)",
                    ),
                )? {
                    let lx = (region.left - frozen.origin_x).max(0) as u32;
                    let ly = (region.top - frozen.origin_y).max(0) as u32;
                    Ok(Some(frozen.crop_local(
                        lx,
                        ly,
                        region.width() as u32,
                        region.height() as u32,
                    )))
                } else {
                    Ok(None)
                }
            })(),
            CMD_WINDOW => (|| {
                let windows = enumerate_visible_windows(&[info.floating_hwnd, hwnd]);
                let frozen = info.backend.capture_virtual_desktop()?;
                if let Some(region) = select_window_overlay(
                    &frozen,
                    windows,
                    tr(
                        "창 캡쳐: 창 위에 마우스를 올리고 클릭하세요 (Esc 취소)",
                        "Window Capture: Hover over a window and click (Esc: Cancel)",
                    ),
                )? {
                    let lx = (region.left - frozen.origin_x).max(0) as u32;
                    let ly = (region.top - frozen.origin_y).max(0) as u32;
                    Ok(Some(frozen.crop_local(
                        lx,
                        ly,
                        region.width() as u32,
                        region.height() as u32,
                    )))
                } else {
                    Ok(None)
                }
            })(),
            CMD_FREEFORM => (|| {
                let frozen = info.backend.capture_virtual_desktop()?;
                select_freeform_overlay(
                    &frozen,
                    tr(
                        "자유형 캡쳐: 드래그하여 원하는 모양으로 감싸세요 (Esc 취소)",
                        "Freeform Capture: Drag freely around any shape (Esc: Cancel)",
                    ),
                )
            })(),
            CMD_COLOR_PICKER => (|| {
                let frozen = info.backend.capture_virtual_desktop()?;
                if let Some(color) = pick_color_overlay(&frozen)? {
                    let _ = copy_text_to_clipboard(&color);
                    picked_color = Some(color);
                }
                Ok(None)
            })(),
            CMD_SCROLL_AUTO => (|| {
                let frozen = info.backend.capture_virtual_desktop()?;
                if let Some(region) = select_region_overlay(
                    &frozen,
                    tr(
                        "자동 종스크롤: 스크롤할 창/영역을 드래그하세요 (Esc 취소)",
                        "Auto Vertical Scroll: Drag the scrollable pane (Esc: Cancel)",
                    ),
                )? {
                    let cfg = ScrollCaptureConfig {
                        direction: ScrollDirection::Vertical,
                        mode: ScrollMode::Auto,
                        ..Default::default()
                    };
                    run_scroll_capture(info.backend.as_ref(), region, cfg).map(Some)
                } else {
                    Ok(None)
                }
            })(),
            CMD_SCROLL_MANUAL => (|| {
                let frozen = info.backend.capture_virtual_desktop()?;
                if let Some(region) = select_region_overlay(
                    &frozen,
                    tr(
                        "수동 종스크롤: 영역을 드래그한 뒤 직접 스크롤하세요 (Esc 취소)",
                        "Manual Vertical Scroll: Drag area then scroll manually (Esc: Cancel)",
                    ),
                )? {
                    let cfg = ScrollCaptureConfig {
                        direction: ScrollDirection::Vertical,
                        mode: ScrollMode::Manual,
                        ..Default::default()
                    };
                    run_scroll_capture(info.backend.as_ref(), region, cfg).map(Some)
                } else {
                    Ok(None)
                }
            })(),
            CMD_HSCROLL_AUTO => (|| {
                let frozen = info.backend.capture_virtual_desktop()?;
                if let Some(region) = select_region_overlay(
                    &frozen,
                    tr(
                        "자동 횡스크롤: 가로로 스크롤할 표/창 영역을 드래그하세요 (Esc 취소)",
                        "Auto Horizontal Scroll: Drag the wide scrollable pane (Esc: Cancel)",
                    ),
                )? {
                    let cfg = ScrollCaptureConfig {
                        direction: ScrollDirection::Horizontal,
                        mode: ScrollMode::Auto,
                        ..Default::default()
                    };
                    run_scroll_capture(info.backend.as_ref(), region, cfg).map(Some)
                } else {
                    Ok(None)
                }
            })(),
            CMD_HSCROLL_MANUAL => (|| {
                let frozen = info.backend.capture_virtual_desktop()?;
                if let Some(region) = select_region_overlay(
                    &frozen,
                    tr(
                        "수동 횡스크롤: 영역을 드래그한 뒤 가로로 천천히 스크롤하세요 (Esc 취소)",
                        "Manual Horizontal Scroll: Drag area then scroll right slowly (Esc: Cancel)",
                    ),
                )? {
                    let cfg = ScrollCaptureConfig {
                        direction: ScrollDirection::Horizontal,
                        mode: ScrollMode::Manual,
                        ..Default::default()
                    };
                    run_scroll_capture(info.backend.as_ref(), region, cfg).map(Some)
                } else {
                    Ok(None)
                }
            })(),
            CMD_RECORD_MP4 => (|| {
                let frozen = info.backend.capture_virtual_desktop()?;
                if let Some(region) = select_region_overlay(
                    &frozen,
                    tr(
                        "MP4 녹화: 영역을 드래그하세요 (Enter 전체 · Esc 취소)",
                        "Record MP4: Drag area (Enter: Full · Esc: Cancel)",
                    ),
                )? {
                    if let Some(res) = run_screen_recording(
                        info.backend.as_ref(),
                        region,
                        RecordConfig::mp4_default().with_delay(info.delay_secs),
                    )? {
                        record_done_msg = Some(if is_en() {
                            format!(
                                "Saved MP4 ({:.1}s{}): {}",
                                res.duration_secs,
                                if res.has_audio { ", audio" } else { "" },
                                res.path.display()
                            )
                        } else {
                            format!(
                                "MP4 저장 완료 ({:.1}초{}): {}",
                                res.duration_secs,
                                if res.has_audio { ", 오디오" } else { "" },
                                res.path.display()
                            )
                        });
                    }
                }
                Ok(None)
            })(),
            CMD_RECORD_GIF => (|| {
                let frozen = info.backend.capture_virtual_desktop()?;
                if let Some(region) = select_region_overlay(
                    &frozen,
                    tr(
                        "GIF 녹화: 영역을 드래그하세요 (Enter 전체 · Esc 취소)",
                        "Record GIF: Drag area (Enter: Full · Esc: Cancel)",
                    ),
                )? {
                    if let Some(res) = run_screen_recording(
                        info.backend.as_ref(),
                        region,
                        RecordConfig::gif_default().with_delay(info.delay_secs),
                    )? {
                        record_done_msg = Some(if is_en() {
                            format!(
                                "Saved GIF ({:.1}s · {} frames): {}",
                                res.duration_secs,
                                res.frame_count,
                                res.path.display()
                            )
                        } else {
                            format!(
                                "GIF 저장 완료 ({:.1}초 · {}프레임): {}",
                                res.duration_secs,
                                res.frame_count,
                                res.path.display()
                            )
                        });
                    }
                }
                Ok(None)
            })(),
            CMD_OPEN_HISTORY => open_history_gallery(info.history_snapshot),
            CMD_OPEN_LAST => Ok(info.last_capture),
            _ => Ok(None),
        }
    };

    TRAY_STATE.with(|cell| {
        if let Some(s) = cell.borrow_mut().as_mut() {
            s.backend = Some(info.backend);
        }
    });

    if let Some(col) = picked_color {
        unsafe {
            show_tray_balloon(
                hwnd,
                info.tray_icon,
                tr("색상 추출 완료 (클립보드 복사)", "Color Copied to Clipboard"),
                &format!("{}: {}", tr("선택된 색상", "Picked color"), col),
            );
        }
    }

    if let Some(rec_msg) = record_done_msg {
        unsafe {
            show_tray_balloon(
                hwnd,
                info.tray_icon,
                tr("화면 녹화 완료", "Recording Saved"),
                &rec_msg,
            );
        }
    }

    match captured_result {
        Ok(Some(img)) => {
            let is_new_image = is_capture_cmd
                && !matches!(cmd, CMD_COLOR_PICKER | CMD_RECORD_MP4 | CMD_RECORD_GIF);
            if is_new_image {
                if info.auto_save {
                    let _ = auto_save_image(&img);
                }
                TRAY_STATE.with(|cell| {
                    if let Some(s) = cell.borrow_mut().as_mut() {
                        s.history.push(capture_mode_label(cmd), img.clone());
                    }
                });
            }
            if let Err(e) = open_annotation_editor(img) {
                show_error_box(&format!("{}: {}", tr("편집기 오류", "Editor error"), e));
            }
        }
        Ok(None) => {}
        Err(e) => {
            show_error_box(&format!("{}: {:#}", tr("작업 실패", "Action failed"), e));
        }
    }

    if is_capture_cmd && info.was_floating_visible {
        let still_wants_visible = TRAY_STATE.with(|cell| {
            cell.borrow()
                .as_ref()
                .map(|s| s.floating_visible)
                .unwrap_or(false)
        });
        if still_wants_visible {
            unsafe {
                let _ = SetWindowDisplayAffinity(info.floating_hwnd, WDA_EXCLUDEFROMCAPTURE);
                let _ = ShowWindow(info.floating_hwnd, SW_SHOWNOACTIVATE);
                let _ = InvalidateRect(info.floating_hwnd, None, false);
            }
        }
    }

    TRAY_STATE.with(|cell| {
        if let Some(s) = cell.borrow_mut().as_mut() {
            s.busy = false;
        }
    });
}

fn show_error_box(msg: &str) {
    let text: Vec<u16> = msg.encode_utf16().chain(std::iter::once(0)).collect();
    let title: Vec<u16> = "PrismShot"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(text.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{set_lang, Lang};
    use windows::Win32::Graphics::Gdi::{GetDC, GetDIBits, ReleaseDC};

    fn render_full_bar_to_png(state: &FloatingBarState, out_path: &str) {
        unsafe {
            let sdc = GetDC(None);
            let mdc = CreateCompatibleDC(sdc);
            let bmp = CreateCompatibleBitmap(sdc, BAR_WIDTH, BAR_HEIGHT);
            let old = SelectObject(mdc, bmp);
            paint_floating_bar(mdc, state);
            let mut bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: BAR_WIDTH,
                    biHeight: -BAR_HEIGHT,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bgra = vec![0u8; (BAR_WIDTH as usize) * (BAR_HEIGHT as usize) * 4];
            let _ = GetDIBits(
                mdc,
                bmp,
                0,
                BAR_HEIGHT as u32,
                Some(bgra.as_mut_ptr() as *mut _),
                &mut bmi,
                DIB_RGB_COLORS,
            );
            SelectObject(mdc, old);
            let _ = DeleteObject(bmp);
            let _ = DeleteDC(mdc);
            let _ = ReleaseDC(None, sdc);

            let mut rgba = vec![0u8; bgra.len()];
            for (s, d) in bgra.chunks_exact(4).zip(rgba.chunks_exact_mut(4)) {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = 255;
            }
            let img = image::RgbaImage::from_raw(BAR_WIDTH as u32, BAR_HEIGHT as u32, rgba).unwrap();
            let _ = img.save(out_path);
        }
    }

    #[test]
    fn app_icon_and_floating_bar_render_without_overflow() {
        let icon64 = art::render_icon_rgba(64);
        assert_eq!(icon64.len(), 64 * 64 * 4);
        assert_eq!(icon64[(32 * 64 + 32) * 4 + 3], 255);
        assert_eq!(icon64[3], 0);

        let mut state = FloatingBarState {
            tray_hwnd: HWND::default(),
            buttons: build_floating_buttons(),
            logo_rgba: art::render_icon_rgba(LOGO_DIM),
            delay_secs: 3,
            auto_save: true,
            prtscn_enabled: false,
            hover_idx: Some(4), // Hover V-Scroll to preview keycap + Korean tooltip
            pressed_idx: None,
            tracking_mouse: false,
            dragging: false,
            drag_cursor_start: POINT::default(),
            drag_win_start: POINT::default(),
        };
        let mut bgra = vec![0u8; (BAR_WIDTH as usize) * (BAR_HEIGHT as usize) * 4];
        render_floating_bar_bgra(&state, &mut bgra);
        for (i, b) in state.buttons.iter().enumerate() {
            assert!(
                b.rect.left >= 0 && b.rect.right < BAR_WIDTH,
                "button {} out of X bounds: {:?}",
                i,
                b.rect
            );
            assert!(
                b.rect.top >= 0 && b.rect.bottom < FOOTER_TOP,
                "button {} out of Y bounds: {:?}",
                i,
                b.rect
            );
        }
        // Check no pair of buttons overlaps
        for i in 0..state.buttons.len() {
            for j in (i + 1)..state.buttons.len() {
                let a = state.buttons[i].rect;
                let b = state.buttons[j].rect;
                let overlap = a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top;
                assert!(!overlap, "buttons {} and {} overlap: {:?} vs {:?}", i, j, a, b);
            }
        }

        // Export visual inspection previews (KO hovered, KO idle, EN hovered, and Guide window) when artifact folder exists
        let art_dir = std::path::Path::new(
            r"C:\Users\admin\.gemini\antigravity\brain\5ae30287-e4e8-41a8-9611-948c27992f7f",
        );
        if art_dir.exists() {
            set_lang(Lang::Ko, false);
            render_full_bar_to_png(&state, &art_dir.join("ui_preview_bar_ko.png").to_string_lossy());
            state.hover_idx = None;
            state.delay_secs = 0;
            render_full_bar_to_png(&state, &art_dir.join("ui_preview_bar_idle_ko.png").to_string_lossy());
            set_lang(Lang::En, false);
            state.delay_secs = 3;
            state.hover_idx = Some(0); // Hover Region in English
            render_full_bar_to_png(&state, &art_dir.join("ui_preview_bar_en.png").to_string_lossy());
            set_lang(Lang::Ko, false);

            // Render Guide window preview as well
            unsafe {
                let gw = 664;
                let gh = 551;
                let sdc = GetDC(None);
                let mdc = CreateCompatibleDC(sdc);
                let bmp = CreateCompatibleBitmap(sdc, gw, gh);
                let old = SelectObject(mdc, bmp);
                paint_shortcuts_guide(mdc, gw, gh, Some(0));
                let mut bmi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: gw,
                        biHeight: -gh,
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB.0,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut bgra = vec![0u8; (gw as usize) * (gh as usize) * 4];
                let _ = GetDIBits(mdc, bmp, 0, gh as u32, Some(bgra.as_mut_ptr() as *mut _), &mut bmi, DIB_RGB_COLORS);
                SelectObject(mdc, old);
                let _ = DeleteObject(bmp);
                let _ = DeleteDC(mdc);
                let _ = ReleaseDC(None, sdc);
                let mut rgba = vec![0u8; bgra.len()];
                for (s, d) in bgra.chunks_exact(4).zip(rgba.chunks_exact_mut(4)) {
                    d[0] = s[2];
                    d[1] = s[1];
                    d[2] = s[0];
                    d[3] = 255;
                }
                let img = image::RgbaImage::from_raw(gw as u32, gh as u32, rgba).unwrap();
                let _ = img.save(art_dir.join("ui_preview_guide_ko.png"));
            }
        }
    }

    #[test]
    fn recording_commands_defer_delay_until_after_region_selection() {
        assert!(!should_delay_before_selection(CMD_RECORD_MP4));
        assert!(!should_delay_before_selection(CMD_RECORD_GIF));
        assert!(should_delay_before_selection(CMD_REGION));
        assert!(should_delay_before_selection(CMD_WINDOW));
        assert!(should_delay_before_selection(CMD_FULLSCREEN));
        assert!(should_delay_before_selection(CMD_SCROLL_AUTO));
        assert!(should_delay_before_selection(CMD_HSCROLL_AUTO));
    }
}
