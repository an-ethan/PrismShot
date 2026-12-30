#![cfg_attr(not(test), windows_subsystem = "windows")]

mod capture;
mod editor;
mod export;
mod history;
mod i18n;
mod icon;
mod ocr;
mod overlay;
mod pin;
mod qr;
mod recorder;
mod scroll;
mod tray;
mod types;

use std::env;
use std::path::PathBuf;

use anyhow::Result;
use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};

use crate::capture::create_default_backend;
use crate::editor::open_annotation_editor;
use crate::export::{copy_image_to_clipboard, copy_text_to_clipboard, save_image_to_path};
use crate::i18n::{init_lang_from_system_or_pref, set_lang, Lang};
use crate::ocr::{recognize_table_tsv, recognize_text_from_image};
use crate::overlay::{
    enumerate_visible_windows, pick_color_overlay, run_delay_countdown, select_freeform_overlay,
    select_region_overlay, select_window_overlay,
};
use crate::qr::decode_codes_from_image;
use crate::recorder::{run_screen_recording, RecordConfig};
use crate::scroll::{run_scroll_capture, ScrollCaptureConfig, ScrollDirection, ScrollMode};
use crate::types::CapturedImage;

fn enable_per_monitor_dpi_v2() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

fn print_help() {
    println!(
        "\
PrismShot — Windows 11 GPU 화면 캡쳐 · 스크롤 스티칭 · 녹화 · 주석 스튜디오
사용법:
  PrismShot                         플로팅 메뉴 + 시스템 트레이 + 글로벌 단축키 모드 실행
  PrismShot --list-displays         GPU 스캔아웃 디스플레이 및 HDR 상태 조회
  PrismShot --fullscreen [옵션]     전체 가상 데스크톱 캡쳐
  PrismShot --region [옵션]         영역 선택 캡쳐 (Freeze-Frame 오버레이)
  PrismShot --window [옵션]         창 자동 감지 캡쳐 (DWM 그림자 제외)
  PrismShot --freeform [옵션]       자유형 올가미 캡쳐 (투명 배경 PNG)
  PrismShot --scroll [옵션]         자동 종스크롤 캡쳐
  PrismShot --scroll-manual [옵션]  수동 종스크롤 캡쳐
  PrismShot --hscroll [옵션]        자동 횡스크롤 캡쳐 (좌→우)
  PrismShot --hscroll-manual [옵션] 수동 횡스크롤 캡쳐
  PrismShot --record-mp4 [옵션]     영역 화면 녹화 (MP4 H.264 + 시스템 오디오)
  PrismShot --record-gif [옵션]     영역 화면 녹화 (애니메이션 GIF)
  PrismShot --color-picker          화면 색상 추출기 (HEX/RGB 클립보드 복사)

공통 옵션:
  --delay <초>     캡쳐 전 카운트다운 지연 (녹화는 영역 선택 직후 적용, 예: --delay 3)
  --ocr            캡쳐 이미지에서 Windows 오프라인 OCR 텍스트 추출 후 클립보드 복사
  --table-ocr      표 형태 텍스트를 엑셀용 TSV(탭 구분)로 추출 후 클립보드 복사
  --qr             QR 코드 / EAN-13 바코드 디코딩 후 클립보드 복사
  --out <경로>     캡쳐/녹화 결과를 지정 경로로 즉시 저장
  --copy           캡쳐 이미지를 클립보드에 복사
  --no-editor      주석 편집기 창을 열지 않고 종료

트레이 모드 글로벌 단축키:
  Ctrl+Shift+1     전체 화면 캡쳐
  Ctrl+Shift+2     영역 캡쳐 (또는 트레이 메뉴에서 PrintScreen 키 연동 가능)
  Ctrl+Shift+3     종스크롤 캡쳐 (자동)
  Ctrl+Shift+4     종스크롤 캡쳐 (수동)
  Ctrl+Shift+5     창 캡쳐
  Ctrl+Shift+6     색상 추출기 (스포이드)
  Ctrl+Shift+7     횡스크롤 캡쳐 (자동)
  Ctrl+Shift+8     화면 녹화 (MP4 + 오디오)
  Ctrl+Shift+9     화면 녹화 (애니메이션 GIF)"
    );
}

fn finish_capture(
    img: CapturedImage,
    out_path: Option<PathBuf>,
    do_copy: bool,
    do_ocr: bool,
    do_table_ocr: bool,
    do_qr: bool,
    no_editor: bool,
) -> Result<()> {
    if let Some(path) = out_path {
        save_image_to_path(&img, &path)?;
        println!(
            "저장 완료: {} ({}x{}{})",
            path.display(),
            img.width,
            img.height,
            if img.hdr_tonemapped {
                ", HDR->SDR 톤매핑"
            } else {
                ""
            }
        );
    }
    if do_qr {
        let codes = decode_codes_from_image(&img);
        if codes.is_empty() {
            println!("QR/바코드 결과: 감지된 코드가 없습니다.");
        } else {
            let joined = codes
                .iter()
                .map(|c| c.payload.as_str())
                .collect::<Vec<_>>()
                .join("\r\n");
            let _ = copy_text_to_clipboard(&joined);
            for c in &codes {
                println!("[{}] {}", c.kind, c.payload);
            }
        }
    }
    if do_table_ocr {
        match recognize_table_tsv(&img) {
            Ok(tsv) if !tsv.trim().is_empty() => {
                let _ = copy_text_to_clipboard(&tsv);
                println!("--- 표 OCR (TSV, 클립보드 복사됨) ---\n{}", tsv);
            }
            Ok(_) => println!("표 OCR 결과: 인식된 텍스트가 없습니다."),
            Err(e) => eprintln!("표 OCR 오류: {:#}", e),
        }
    } else if do_ocr {
        match recognize_text_from_image(&img) {
            Ok(text) if !text.trim().is_empty() => {
                let _ = copy_text_to_clipboard(&text);
                println!("--- OCR 추출 결과 (클립보드 복사됨) ---\n{}", text);
            }
            Ok(_) => println!("OCR 결과: 인식된 텍스트가 없습니다."),
            Err(e) => eprintln!("OCR 오류: {:#}", e),
        }
    }
    if do_copy && !do_ocr && !do_table_ocr && !do_qr {
        copy_image_to_clipboard(&img)?;
        println!("클립보드에 복사 완료 ({}x{})", img.width, img.height);
    }
    if !no_editor {
        open_annotation_editor(img)?;
    }
    Ok(())
}

/// Static captures apply `--delay` before capture; MP4/GIF recordings apply delay right after region selection.
fn should_delay_before_selection(mode: &str) -> bool {
    !matches!(mode, "list" | "tray" | "record-mp4" | "record-gif")
}

fn main() -> Result<()> {
    enable_per_monitor_dpi_v2();
    init_lang_from_system_or_pref();

    let args: Vec<String> = env::args().skip(1).collect();
    if !args.is_empty() {
        unsafe {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
    if args.iter().any(|a| a == "-h" || a == "--help") {
        print_help();
        return Ok(());
    }

    let mut out_path: Option<PathBuf> = None;
    let mut do_copy = false;
    let mut do_ocr = false;
    let mut do_table_ocr = false;
    let mut do_qr = false;
    let mut no_editor = false;
    let mut delay_secs: u32 = 0;
    let mut mode: Option<&str> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--out" | "-o" => {
                if let Some(p) = args.get(i + 1) {
                    out_path = Some(PathBuf::from(p));
                    i += 1;
                }
            }
            "--delay" | "-d" => {
                if let Some(v) = args.get(i + 1) {
                    delay_secs = v.parse::<u32>().unwrap_or(0).min(60);
                    i += 1;
                }
            }
            "--lang" => {
                if let Some(v) = args.get(i + 1) {
                    if v.eq_ignore_ascii_case("en") {
                        set_lang(Lang::En, false);
                    } else if v.eq_ignore_ascii_case("ko") {
                        set_lang(Lang::Ko, false);
                    }
                    i += 1;
                }
            }
            "--copy" => do_copy = true,
            "--ocr" => do_ocr = true,
            "--table-ocr" => do_table_ocr = true,
            "--qr" => do_qr = true,
            "--no-editor" => no_editor = true,
            "--list-displays" => mode = Some("list"),
            "--fullscreen" => mode = Some("fullscreen"),
            "--region" => mode = Some("region"),
            "--window" => mode = Some("window"),
            "--freeform" => mode = Some("freeform"),
            "--color-picker" => mode = Some("color-picker"),
            "--scroll" => mode = Some("scroll"),
            "--scroll-manual" => mode = Some("scroll-manual"),
            "--hscroll" => mode = Some("hscroll"),
            "--hscroll-manual" => mode = Some("hscroll-manual"),
            "--record-mp4" => mode = Some("record-mp4"),
            "--record-gif" => mode = Some("record-gif"),
            "--tray" => mode = Some("tray"),
            _ => {}
        }
        i += 1;
    }

    let backend = create_default_backend()?;
    let active_mode = mode.unwrap_or("tray");

    if delay_secs > 0 && should_delay_before_selection(active_mode) {
        if !run_delay_countdown(delay_secs) {
            return Ok(());
        }
    }

    match active_mode {
        "list" => {
            let displays = backend.displays()?;
            println!("감지된 GPU 스캔아웃 디스플레이 ({}개):", displays.len());
            for d in &displays {
                println!(
                    "  [{}] {} | {}x{} @ ({}, {}) | Primary={} | HDR={} | SDR White={:.0} nits | Rot={}°",
                    d.index,
                    d.name,
                    d.rect.width(),
                    d.rect.height(),
                    d.rect.left,
                    d.rect.top,
                    d.is_primary,
                    d.is_hdr,
                    d.sdr_white_level_nits,
                    d.rotation_degrees,
                );
            }
        }
        "fullscreen" => {
            let img = backend.capture_virtual_desktop()?;
            finish_capture(img, out_path, do_copy, do_ocr, do_table_ocr, do_qr, no_editor)?;
        }
        "region" => {
            let frozen = backend.capture_virtual_desktop()?;
            if let Some(region) = select_region_overlay(
                &frozen,
                "영역 캡쳐: 드래그하여 영역 선택 (Enter 전체 · Esc 취소)",
            )? {
                let lx = (region.left - frozen.origin_x).max(0) as u32;
                let ly = (region.top - frozen.origin_y).max(0) as u32;
                let cropped =
                    frozen.crop_local(lx, ly, region.width() as u32, region.height() as u32);
                finish_capture(cropped, out_path, do_copy, do_ocr, do_table_ocr, do_qr, no_editor)?;
            }
        }
        "window" => {
            let windows = enumerate_visible_windows(&[]);
            let frozen = backend.capture_virtual_desktop()?;
            if let Some(region) = select_window_overlay(
                &frozen,
                windows,
                "창 캡쳐: 캡쳐할 창 위에 마우스를 올리고 클릭하세요 (Esc 취소)",
            )? {
                let lx = (region.left - frozen.origin_x).max(0) as u32;
                let ly = (region.top - frozen.origin_y).max(0) as u32;
                let cropped =
                    frozen.crop_local(lx, ly, region.width() as u32, region.height() as u32);
                finish_capture(cropped, out_path, do_copy, do_ocr, do_table_ocr, do_qr, no_editor)?;
            }
        }
        "freeform" => {
            let frozen = backend.capture_virtual_desktop()?;
            if let Some(img) = select_freeform_overlay(
                &frozen,
                "자유형 캡쳐: 마우스를 드래그하여 자유롭게 영역을 그리세요 (Esc 취소)",
            )? {
                finish_capture(img, out_path, do_copy, do_ocr, do_table_ocr, do_qr, no_editor)?;
            }
        }
        "color-picker" => {
            let frozen = backend.capture_virtual_desktop()?;
            if let Some(color) = pick_color_overlay(&frozen)? {
                copy_text_to_clipboard(&color)?;
                println!("색상 복사 완료: {}", color);
            }
        }
        "scroll" => {
            let frozen = backend.capture_virtual_desktop()?;
            if let Some(region) = select_region_overlay(
                &frozen,
                "자동 종스크롤: 스크롤할 영역을 드래그하세요 (Esc 취소)",
            )? {
                let img = run_scroll_capture(
                    backend.as_ref(),
                    region,
                    ScrollCaptureConfig {
                        direction: ScrollDirection::Vertical,
                        mode: ScrollMode::Auto,
                        ..Default::default()
                    },
                )?;
                finish_capture(img, out_path, do_copy, do_ocr, do_table_ocr, do_qr, no_editor)?;
            }
        }
        "scroll-manual" => {
            let frozen = backend.capture_virtual_desktop()?;
            if let Some(region) = select_region_overlay(
                &frozen,
                "수동 종스크롤: 캡쳐할 영역을 드래그한 뒤 직접 스크롤하세요 (Esc 취소)",
            )? {
                let img = run_scroll_capture(
                    backend.as_ref(),
                    region,
                    ScrollCaptureConfig {
                        direction: ScrollDirection::Vertical,
                        mode: ScrollMode::Manual,
                        ..Default::default()
                    },
                )?;
                finish_capture(img, out_path, do_copy, do_ocr, do_table_ocr, do_qr, no_editor)?;
            }
        }
        "hscroll" => {
            let frozen = backend.capture_virtual_desktop()?;
            if let Some(region) = select_region_overlay(
                &frozen,
                "자동 횡스크롤: 가로로 스크롤할 영역을 드래그하세요 (Esc 취소)",
            )? {
                let img = run_scroll_capture(
                    backend.as_ref(),
                    region,
                    ScrollCaptureConfig {
                        direction: ScrollDirection::Horizontal,
                        mode: ScrollMode::Auto,
                        ..Default::default()
                    },
                )?;
                finish_capture(img, out_path, do_copy, do_ocr, do_table_ocr, do_qr, no_editor)?;
            }
        }
        "hscroll-manual" => {
            let frozen = backend.capture_virtual_desktop()?;
            if let Some(region) = select_region_overlay(
                &frozen,
                "수동 횡스크롤: 캡쳐할 영역을 드래그한 뒤 가로로 스크롤하세요 (Esc 취소)",
            )? {
                let img = run_scroll_capture(
                    backend.as_ref(),
                    region,
                    ScrollCaptureConfig {
                        direction: ScrollDirection::Horizontal,
                        mode: ScrollMode::Manual,
                        ..Default::default()
                    },
                )?;
                finish_capture(img, out_path, do_copy, do_ocr, do_table_ocr, do_qr, no_editor)?;
            }
        }
        "record-mp4" => {
            let frozen = backend.capture_virtual_desktop()?;
            if let Some(region) = select_region_overlay(
                &frozen,
                "MP4 녹화: 영역을 드래그하세요 (Enter 전체 · Esc 취소)",
            )? {
                let mut cfg = RecordConfig::mp4_default().with_delay(delay_secs);
                cfg.output_path = out_path;
                if let Some(res) = run_screen_recording(backend.as_ref(), region, cfg)? {
                    println!(
                        "MP4 녹화 완료: {} ({:.1}초 · {}프레임 · 오디오={})",
                        res.path.display(),
                        res.duration_secs,
                        res.frame_count,
                        res.has_audio
                    );
                } else {
                    println!("MP4 녹화가 취소되었습니다.");
                }
            }
        }
        "record-gif" => {
            let frozen = backend.capture_virtual_desktop()?;
            if let Some(region) = select_region_overlay(
                &frozen,
                "GIF 녹화: 영역을 드래그하세요 (Enter 전체 · Esc 취소)",
            )? {
                let mut cfg = RecordConfig::gif_default().with_delay(delay_secs);
                cfg.output_path = out_path;
                if let Some(res) = run_screen_recording(backend.as_ref(), region, cfg)? {
                    println!(
                        "GIF 녹화 완료: {} ({:.1}초 · {}프레임)",
                        res.path.display(),
                        res.duration_secs,
                        res.frame_count
                    );
                } else {
                    println!("GIF 녹화가 취소되었습니다.");
                }
            }
        }
        _ => {
            tray::run_tray_app(backend)?;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::should_delay_before_selection;

    #[test]
    fn recording_modes_defer_delay_until_after_region_selection() {
        assert!(!should_delay_before_selection("record-mp4"));
        assert!(!should_delay_before_selection("record-gif"));
        assert!(!should_delay_before_selection("list"));
        assert!(!should_delay_before_selection("tray"));
        assert!(should_delay_before_selection("region"));
        assert!(should_delay_before_selection("fullscreen"));
        assert!(should_delay_before_selection("window"));
        assert!(should_delay_before_selection("scroll"));
    }
}
