use std::mem::size_of;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect,
    InvalidateRect, SelectObject, SetBkMode, SetTextColor, DT_CENTER, DT_SINGLELINE, DT_VCENTER,
    PAINTSTRUCT, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT,
    KEYEVENTF_KEYUP, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_WHEEL, MOUSEINPUT, VK_ESCAPE, VK_RETURN,
    VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetSystemMetrics,
    PeekMessageW, PostMessageW, RegisterClassW, SetCursorPos, SetWindowDisplayAffinity,
    TranslateMessage, CS_HREDRAW, CS_VREDRAW, MSG, PM_REMOVE, SM_CXVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, WDA_EXCLUDEFROMCAPTURE, WM_CLOSE, WM_DESTROY,
    WM_LBUTTONDOWN, WM_PAINT, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_POPUP, WS_VISIBLE,
};

use super::stitcher::{
    mean_region_diff, HorizontalStitcher, StitchConfig, StitchOutcome, VerticalStitcher,
};
use crate::capture::{CaptureBackend, CaptureStream, StreamFrame};
use crate::i18n::{is_en, tr};
use crate::types::{CapturedImage, RectI32};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollDirection {
    /// Vertical scrolling (top to bottom).
    Vertical,
    /// Horizontal scrolling (left to right).
    Horizontal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollMode {
    /// Automatically inject mouse wheel events and detect end-of-scroll.
    Auto,
    /// User scrolls manually while the engine captures and stitches frames live.
    Manual,
}

#[derive(Debug, Clone)]
pub struct ScrollCaptureConfig {
    pub direction: ScrollDirection,
    pub mode: ScrollMode,
    /// Number of standard wheel detents (120 units each) per auto-scroll pulse.
    pub wheel_notches: i32,
    /// Max time (ms) to wait for smooth-scroll animation / repaint stabilization after a scroll pulse.
    pub stabilize_timeout_ms: u64,
    /// Quiet period (ms) with no GPU dirty-rect updates to consider a frame settled.
    pub quiet_settle_ms: u64,
    /// Stop auto-scrolling after this many consecutive pulses produce no movement.
    pub max_idle_pulses: u32,
    pub stitch: StitchConfig,
}

impl Default for ScrollCaptureConfig {
    fn default() -> Self {
        Self {
            direction: ScrollDirection::Vertical,
            mode: ScrollMode::Auto,
            wheel_notches: 3,
            stabilize_timeout_ms: 480,
            quiet_settle_ms: 110,
            max_idle_pulses: 3,
            stitch: StitchConfig::default(),
        }
    }
}

enum ActiveStitcher {
    Vertical(VerticalStitcher),
    Horizontal(HorizontalStitcher),
}

impl ActiveStitcher {
    fn new(direction: ScrollDirection, cfg: StitchConfig) -> Self {
        match direction {
            ScrollDirection::Vertical => Self::Vertical(VerticalStitcher::new(cfg)),
            ScrollDirection::Horizontal => Self::Horizontal(HorizontalStitcher::new(cfg)),
        }
    }
    fn push_frame(&mut self, frame: CapturedImage) -> Result<StitchOutcome> {
        match self {
            Self::Vertical(s) => s.push_frame(frame),
            Self::Horizontal(s) => s.push_frame(frame),
        }
    }
    fn current_extent(&self) -> u32 {
        match self {
            Self::Vertical(s) => s.current_height(),
            Self::Horizontal(s) => s.current_width(),
        }
    }
    fn frame_count(&self) -> usize {
        match self {
            Self::Vertical(s) => s.frame_count(),
            Self::Horizontal(s) => s.frame_count(),
        }
    }
    fn finalize(self) -> Result<CapturedImage> {
        match self {
            Self::Vertical(s) => s.finalize(),
            Self::Horizontal(s) => s.finalize(),
        }
    }
}

struct HudState {
    text: String,
}

static HUD_SHARED: Mutex<Option<(Arc<AtomicBool>, Arc<Mutex<HudState>>)>> = Mutex::new(None);

/// Execute a full vertical scrolling capture over `region` (in virtual desktop pixel coordinates).
pub fn run_scroll_capture(
    backend: &dyn CaptureBackend,
    region: RectI32,
    config: ScrollCaptureConfig,
) -> Result<CapturedImage> {
    let region = region.normalized();
    let stop_flag = Arc::new(AtomicBool::new(false));
    let hud_state = Arc::new(Mutex::new(HudState {
        text: match (config.direction, config.mode) {
            (ScrollDirection::Vertical, ScrollMode::Auto) => tr(
                "자동 종스크롤 캡쳐 시작 중... (ESC / 클릭: 완료)",
                "Auto Vertical Scroll starting... (ESC / Click: Finish)",
            )
            .to_string(),
            (ScrollDirection::Vertical, ScrollMode::Manual) => tr(
                "수동 종스크롤: 휠로 천천히 스크롤하세요 (ESC / Enter / 클릭: 완료)",
                "Manual Vertical Scroll: Scroll slowly (ESC / Enter / Click: Finish)",
            )
            .to_string(),
            (ScrollDirection::Horizontal, ScrollMode::Auto) => tr(
                "자동 횡스크롤 캡쳐 시작 중... (ESC / 클릭: 완료)",
                "Auto Horizontal Scroll starting... (ESC / Click: Finish)",
            )
            .to_string(),
            (ScrollDirection::Horizontal, ScrollMode::Manual) => tr(
                "수동 횡스크롤: Shift+휠 / 가로 스크롤바를 움직이세요 (ESC / 클릭: 완료)",
                "Manual Horizontal Scroll: Use Shift+Wheel / scrollbar (ESC / Click: Finish)",
            )
            .to_string(),
        },
    }));

    // Launch non-intrusive floating HUD excluded from DXGI capture.
    let hud_handle = spawn_hud_thread(stop_flag.clone(), hud_state.clone(), region);

    // Give the overlay time to vanish completely before grabbing frame 0.
    thread::sleep(Duration::from_millis(120));

    let result = run_scroll_loop(backend, region, config, &stop_flag, &hud_state);

    // Close HUD cleanly.
    stop_flag.store(true, Ordering::SeqCst);
    if let Some((hwnd_raw, join_handle)) = hud_handle {
        unsafe {
            let _ = PostMessageW(HWND(hwnd_raw as *mut _), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        let _ = join_handle.join();
    }

    result
}

fn run_scroll_loop(
    backend: &dyn CaptureBackend,
    region: RectI32,
    config: ScrollCaptureConfig,
    stop_flag: &AtomicBool,
    hud_state: &Arc<Mutex<HudState>>,
) -> Result<CapturedImage> {
    let mut stream = backend.open_region_stream(region)?;
    let mut stitcher = ActiveStitcher::new(config.direction, config.stitch.clone());

    let initial = stream.snapshot_now()?;
    stitcher.push_frame(initial)?;
    update_hud(
        hud_state,
        config.direction,
        config.mode,
        stitcher.frame_count(),
        stitcher.current_extent(),
        None,
    );

    // Adaptive wheel notches based on viewport extent so short viewports never skip >80%.
    let vp_extent = match config.direction {
        ScrollDirection::Vertical => region.height(),
        ScrollDirection::Horizontal => region.width(),
    };
    let max_notches = (config.wheel_notches + 2).max(5);
    let mut wheel_notches = if vp_extent < 360 {
        1
    } else if vp_extent < 650 {
        2.min(config.wheel_notches.max(1))
    } else {
        config.wheel_notches.max(1)
    };
    let mut use_shift_hwheel_fallback = false;

    let (cx, cy) = region.center();
    if config.mode == ScrollMode::Auto {
        unsafe {
            let _ = SetCursorPos(cx, cy);
        }
        thread::sleep(Duration::from_millis(60));
    }

    let mut idle_pulses = 0u32;
    let mut no_overlap_streak = 0u32;

    // Clear stale Escape/Enter key state before entering loop.
    let _ = key_pressed(VK_ESCAPE.0 as i32);
    let _ = key_pressed(VK_RETURN.0 as i32);

    while !stop_flag.load(Ordering::Relaxed) {
        if key_pressed(VK_ESCAPE.0 as i32) || key_pressed(VK_RETURN.0 as i32) {
            break;
        }

        match config.mode {
            ScrollMode::Auto => {
                // Keep cursor inside target scrollable pane.
                unsafe {
                    let _ = SetCursorPos(cx, cy);
                }
                match config.direction {
                    ScrollDirection::Vertical => send_wheel_down(wheel_notches),
                    ScrollDirection::Horizontal => {
                        if use_shift_hwheel_fallback {
                            send_shift_wheel(wheel_notches, true);
                        } else {
                            send_hwheel_right(wheel_notches);
                        }
                    }
                }

                // Wait for smooth scroll / GPU repaint to settle.
                let settled = wait_for_stabilized_frame(
                    stream.as_mut(),
                    config.stabilize_timeout_ms,
                    config.quiet_settle_ms,
                    stop_flag,
                )?;

                let Some(frame) = settled else {
                    // For Horizontal auto-scroll: if native HWHEEL produced zero movement on frame 1,
                    // automatically fall back to Shift+Wheel (supported by browsers/tables/viewers).
                    if config.direction == ScrollDirection::Horizontal
                        && stitcher.frame_count() == 1
                        && !use_shift_hwheel_fallback
                    {
                        use_shift_hwheel_fallback = true;
                        continue;
                    }
                    idle_pulses += 1;
                    update_hud(
                        hud_state,
                        config.direction,
                        config.mode,
                        stitcher.frame_count(),
                        stitcher.current_extent(),
                        Some("끝 감지 확인 중..."),
                    );
                    if idle_pulses >= config.max_idle_pulses {
                        break;
                    }
                    continue;
                };

                match stitcher.push_frame(frame)? {
                    StitchOutcome::Appended {
                        delta_y,
                        total_height,
                        confidence,
                    } => {
                        idle_pulses = 0;
                        no_overlap_streak = 0;

                        // Adaptive scroll step sizing: maintain ideal 35%-65% overlap.
                        let vp_span = vp_extent.max(1) as u32;
                        if confidence >= 0.65 && delta_y < (vp_span * 30 / 100).max(20) {
                            wheel_notches = (wheel_notches + 1).min(max_notches);
                        } else if delta_y > (vp_span * 68 / 100) && wheel_notches > 1 {
                            wheel_notches = (wheel_notches - 1).max(1);
                        }

                        update_hud(
                            hud_state,
                            config.direction,
                            config.mode,
                            stitcher.frame_count(),
                            total_height,
                            None,
                        );
                    }
                    StitchOutcome::NoMovement => {
                        if config.direction == ScrollDirection::Horizontal
                            && stitcher.frame_count() == 1
                            && !use_shift_hwheel_fallback
                        {
                            use_shift_hwheel_fallback = true;
                            continue;
                        }
                        idle_pulses += 1;
                        update_hud(
                            hud_state,
                            config.direction,
                            config.mode,
                            stitcher.frame_count(),
                            stitcher.current_extent(),
                            Some("끝 감지 확인 중..."),
                        );
                        if idle_pulses >= config.max_idle_pulses {
                            break;
                        }
                    }
                    StitchOutcome::NoOverlap => {
                        // Overshoot bounce-back recovery: scroll back halfway and halve step size.
                        no_overlap_streak += 1;
                        update_hud(
                            hud_state,
                            config.direction,
                            config.mode,
                            stitcher.frame_count(),
                            stitcher.current_extent(),
                            Some("오버슈트 복구 중..."),
                        );
                        let back_notches = (wheel_notches / 2).max(1);
                        wheel_notches = (wheel_notches / 2).max(1);
                        if no_overlap_streak <= 2 {
                            unsafe {
                                let _ = SetCursorPos(cx, cy);
                            }
                            match config.direction {
                                ScrollDirection::Vertical => send_wheel_up(back_notches),
                                ScrollDirection::Horizontal => {
                                    if use_shift_hwheel_fallback {
                                        send_shift_wheel(back_notches, false);
                                    } else {
                                        send_hwheel_left(back_notches);
                                    }
                                }
                            }
                            if let Some(recovered) = wait_for_stabilized_frame(
                                stream.as_mut(),
                                config.stabilize_timeout_ms,
                                config.quiet_settle_ms,
                                stop_flag,
                            )? {
                                if let StitchOutcome::Appended { total_height, .. } =
                                    stitcher.push_frame(recovered)?
                                {
                                    no_overlap_streak = 0;
                                    idle_pulses = 0;
                                    update_hud(
                                        hud_state,
                                        config.direction,
                                        config.mode,
                                        stitcher.frame_count(),
                                        total_height,
                                        None,
                                    );
                                }
                            }
                        } else {
                            break;
                        }
                    }
                    StitchOutcome::MaxHeightReached => break,
                    StitchOutcome::InitialFrame => {}
                }
            }
            ScrollMode::Manual => {
                // In manual mode, continuously watch GPU frames and stitch whenever scrolling pauses briefly.
                match stream.next_frame(60)? {
                    StreamFrame::Frame { image, .. } => {
                        // Wait briefly for rapid wheel burst to settle so we stitch clean frames.
                        let settled = wait_for_stabilized_frame(
                            stream.as_mut(),
                            180,
                            70,
                            stop_flag,
                        )?
                        .unwrap_or(image);

                        if let StitchOutcome::Appended { total_height, .. } =
                            stitcher.push_frame(settled)?
                        {
                            update_hud(
                                hud_state,
                                config.direction,
                                config.mode,
                                stitcher.frame_count(),
                                total_height,
                                None,
                            );
                        }
                    }
                    StreamFrame::Timeout => {}
                }
            }
        }
    }

    stitcher.finalize()
}

/// Polls DXGI scanout until GPU updates settle after a scroll event.
fn wait_for_stabilized_frame(
    stream: &mut dyn CaptureStream,
    max_wait_ms: u64,
    quiet_settle_ms: u64,
    stop_flag: &AtomicBool,
) -> Result<Option<CapturedImage>> {
    let start = Instant::now();
    let mut last_change = Instant::now();
    let mut latest: Option<CapturedImage> = None;

    while start.elapsed() < Duration::from_millis(max_wait_ms) {
        if stop_flag.load(Ordering::Relaxed)
            || key_pressed(VK_ESCAPE.0 as i32)
            || key_pressed(VK_RETURN.0 as i32)
        {
            stop_flag.store(true, Ordering::Relaxed);
            break;
        }

        match stream.next_frame(35)? {
            StreamFrame::Frame { image, dirty_rects } => {
                let meaningfully_changed = if let Some(prev) = &latest {
                    !dirty_rects.is_empty()
                        && mean_region_diff(prev, &image, 0, image.height, 0, image.width) >= 0.8
                } else {
                    true
                };
                latest = Some(image);
                if meaningfully_changed {
                    last_change = Instant::now();
                } else if last_change.elapsed() >= Duration::from_millis(quiet_settle_ms) {
                    return Ok(latest);
                }
            }
            StreamFrame::Timeout => {
                if latest.is_some()
                    && last_change.elapsed() >= Duration::from_millis(quiet_settle_ms)
                {
                    return Ok(latest);
                }
                // Even if no frame arrived at all yet, allow a little time for the target app to process the wheel input.
                if latest.is_none() && start.elapsed() >= Duration::from_millis(220) {
                    return Ok(None);
                }
            }
        }
    }

    Ok(latest)
}

fn send_wheel_down(notches: i32) {
    let delta = (-120 * notches.max(1)) as u32;
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: delta,
                dwFlags: MOUSEEVENTF_WHEEL,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    unsafe {
        SendInput(&[input], size_of::<INPUT>() as i32);
    }
}

fn send_wheel_up(notches: i32) {
    let delta = (120 * notches.max(1)) as u32;
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: delta,
                dwFlags: MOUSEEVENTF_WHEEL,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    unsafe {
        SendInput(&[input], size_of::<INPUT>() as i32);
    }
}

fn send_hwheel_right(notches: i32) {
    let delta = (120 * notches.max(1)) as u32;
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: delta,
                dwFlags: MOUSEEVENTF_HWHEEL,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    unsafe {
        SendInput(&[input], size_of::<INPUT>() as i32);
    }
}

fn send_hwheel_left(notches: i32) {
    let delta = (-120 * notches.max(1)) as u32;
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: delta,
                dwFlags: MOUSEEVENTF_HWHEEL,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    unsafe {
        SendInput(&[input], size_of::<INPUT>() as i32);
    }
}

fn send_shift_wheel(notches: i32, right: bool) {
    let delta = if right {
        (-120 * notches.max(1)) as u32
    } else {
        (120 * notches.max(1)) as u32
    };
    let inputs = [
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VK_SHIFT,
                    ..Default::default()
                },
            },
        },
        INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    mouseData: delta,
                    dwFlags: MOUSEEVENTF_WHEEL,
                    ..Default::default()
                },
            },
        },
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VK_SHIFT,
                    dwFlags: KEYEVENTF_KEYUP,
                    ..Default::default()
                },
            },
        },
    ];
    unsafe {
        SendInput(&inputs, size_of::<INPUT>() as i32);
    }
}

fn key_pressed(vk: i32) -> bool {
    unsafe { (GetAsyncKeyState(vk) as u16 & 0x8001) != 0 }
}

fn update_hud(
    state: &Arc<Mutex<HudState>>,
    direction: ScrollDirection,
    mode: ScrollMode,
    frames: usize,
    extent: u32,
    status: Option<&str>,
) {
    let en = is_en();
    let (prefix, unit) = match (direction, mode) {
        (ScrollDirection::Vertical, ScrollMode::Auto) => {
            (tr("자동 종스크롤", "Auto V-Scroll"), tr("높이", "H"))
        }
        (ScrollDirection::Vertical, ScrollMode::Manual) => {
            (tr("수동 종스크롤", "Manual V-Scroll"), tr("높이", "H"))
        }
        (ScrollDirection::Horizontal, ScrollMode::Auto) => {
            (tr("자동 횡스크롤", "Auto H-Scroll"), tr("너비", "W"))
        }
        (ScrollDirection::Horizontal, ScrollMode::Manual) => {
            (tr("수동 횡스크롤", "Manual H-Scroll"), tr("너비", "W"))
        }
    };
    if let Ok(mut guard) = state.lock() {
        guard.text = if en {
            if let Some(st) = status {
                format!("{} · {}f · {} {}px · {} [ESC: Done]", prefix, frames, unit, extent, st)
            } else {
                format!("{} · {} frames · {} {} px  [ESC / Click: Done]", prefix, frames, unit, extent)
            }
        } else if let Some(st) = status {
            format!(
                "{} · {}프레임 · {} {} px · {} [ESC: 완료]",
                prefix, frames, unit, extent, st
            )
        } else {
            format!(
                "{} 중 · {}프레임 · {} {} px  [ESC / 클릭: 완료]",
                prefix, frames, unit, extent
            )
        };
    }
}

/// Spawns a floating status pill excluded from GPU capture (`WDA_EXCLUDEFROMCAPTURE`).
fn spawn_hud_thread(
    stop_flag: Arc<AtomicBool>,
    hud_state: Arc<Mutex<HudState>>,
    region: RectI32,
) -> Option<(isize, thread::JoinHandle<()>)> {
    if let Ok(mut g) = HUD_SHARED.lock() {
        *g = Some((stop_flag.clone(), hud_state));
    }
    let (tx, rx) = std::sync::mpsc::channel::<isize>();

    let handle = thread::spawn(move || unsafe {
        let hinstance = GetModuleHandleW(None).unwrap_or_default();
        let class_name = w!("ScanoutCaptureScrollHud");

        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(hud_wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let hud_w = 460;
        let hud_h = 40;
        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(800);
        let x = ((region.left + region.right) / 2 - hud_w / 2)
            .clamp(vx + 16, (vx + vw - hud_w - 16).max(vx + 16));
        let y = if region.top >= vy + hud_h + 18 {
            region.top - hud_h - 10
        } else {
            vy + 14
        };

        let hwnd = match CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class_name,
            w!("Scroll Capture"),
            WS_POPUP | WS_VISIBLE,
            x,
            y,
            hud_w,
            hud_h,
            None,
            None,
            hinstance,
            None,
        ) {
            Ok(h) => h,
            Err(_) => {
                let _ = tx.send(0);
                return;
            }
        };

        // Exclude this HUD from DXGI Desktop Duplication so it never contaminates captured frames!
        let round_pref = windows::Win32::Graphics::Dwm::DWMWCP_ROUND;
        let _ = windows::Win32::Graphics::Dwm::DwmSetWindowAttribute(
            hwnd,
            windows::Win32::Graphics::Dwm::DWMWA_WINDOW_CORNER_PREFERENCE,
            &round_pref as *const _ as *const _,
            size_of::<u32>() as u32,
        );
        let border_col: u32 = 0x003E3E3E;
        let _ = windows::Win32::Graphics::Dwm::DwmSetWindowAttribute(
            hwnd,
            windows::Win32::Graphics::Dwm::DWMWA_BORDER_COLOR,
            &border_col as *const _ as *const _,
            size_of::<u32>() as u32,
        );
        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        let _ = tx.send(hwnd.0 as isize);

        let mut msg = MSG::default();
        let mut last_paint = Instant::now();
        while !stop_flag.load(Ordering::Relaxed) {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_CLOSE || msg.message == WM_DESTROY {
                    stop_flag.store(true, Ordering::Relaxed);
                    break;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if last_paint.elapsed() >= Duration::from_millis(80) {
                let _ = InvalidateRect(hwnd, None, false);
                last_paint = Instant::now();
            }
            thread::sleep(Duration::from_millis(16));
        }

        let _ = DestroyWindow(hwnd);
    });

    match rx.recv_timeout(Duration::from_millis(500)) {
        Ok(hwnd_raw) if hwnd_raw != 0 => Some((hwnd_raw, handle)),
        _ => None,
    }
}

unsafe extern "system" fn hud_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_LBUTTONDOWN => {
            if let Ok(guard) = HUD_SHARED.lock() {
                if let Some((stop, _)) = guard.as_ref() {
                    stop.store(true, Ordering::SeqCst);
                }
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let rect = ps.rcPaint;

            let bg = CreateSolidBrush(COLORREF(0x002B2B2B)); // Native Win11 #2B2B2B
            FillRect(hdc, &rect, bg);
            let _ = DeleteObject(bg);

            let text = HUD_SHARED
                .lock()
                .ok()
                .and_then(|g| g.as_ref().and_then(|(_, s)| s.lock().ok().map(|h| h.text.clone())))
                .unwrap_or_else(|| "종스크롤 캡쳐 중...".to_string());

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
            let old_font = SelectObject(hdc, font);
            SetBkMode(hdc, TRANSPARENT);
            SetTextColor(hdc, COLORREF(0x00F3F3F3));

            let mut wide: Vec<u16> = text.encode_utf16().collect();
            let mut text_rect = rect;
            DrawTextW(
                hdc,
                &mut wide,
                &mut text_rect,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );

            SelectObject(hdc, old_font);
            let _ = DeleteObject(font);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
