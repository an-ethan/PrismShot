//! Native offline Windows 10/11 OCR (`Windows.Media.Ocr.OcrEngine`).
//!
//! Uses the user's installed Windows language packs (Korean + English out of the box)
//! with zero external DLLs or network access. Automatically tiles ultra-tall scrolling
//! captures exceeding `OcrEngine::MaxImageDimension()`.

use anyhow::{anyhow, Context, Result};
use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Security::Cryptography::CryptographicBuffer;
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};

use crate::types::CapturedImage;

fn ensure_winrt_init() {
    unsafe {
        // Ignore RPC_E_CHANGED_MODE if the calling thread is already STA (GUI thread).
        let _ = RoInitialize(RO_INIT_MULTITHREADED);
    }
}

/// Run offline Windows OCR over `img` and return extracted lines joined with `\r\n`.
pub fn recognize_text_from_image(img: &CapturedImage) -> Result<String> {
    if img.width == 0 || img.height == 0 {
        return Err(anyhow!("빈 이미지는 OCR을 수행할 수 없습니다."));
    }

    ensure_winrt_init();

    let engine = OcrEngine::TryCreateFromUserProfileLanguages()
        .context("Windows OCR 엔진 초기화 실패 (Windows 언어팩 확인 필요)")?;

    let max_dim = OcrEngine::MaxImageDimension().unwrap_or(2600).min(2400).max(512);

    // If image width exceeds max_dim, downscale cleanly to fit width within max_dim.
    let working = if img.width > max_dim {
        downscale_to_max_width(img, max_dim)
    } else {
        img.clone()
    };

    if working.height <= max_dim {
        return recognize_single_tile(&engine, &working);
    }

    // For tall scrolling captures, OCR in overlapping vertical tiles and deduplicate boundary lines.
    let tile_h = max_dim;
    let overlap = 120u32.min(tile_h / 4);
    let step = tile_h - overlap;

    let mut all_lines: Vec<String> = Vec::new();
    let mut y = 0u32;
    while y < working.height {
        let h = (working.height - y).min(tile_h);
        let tile = working.crop_local(0, y, working.width, h);
        if let Ok(text) = recognize_single_tile(&engine, &tile) {
            for line in text.lines() {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                // Avoid duplicating boundary lines caught by the tile overlap zone.
                let duplicate = all_lines
                    .iter()
                    .rev()
                    .take(4)
                    .any(|prev| prev == trimmed);
                if !duplicate {
                    all_lines.push(trimmed.to_string());
                }
            }
        }
        if y + h >= working.height {
            break;
        }
        y += step;
    }

    Ok(all_lines.join("\r\n"))
}

fn recognize_single_tile(engine: &OcrEngine, tile: &CapturedImage) -> Result<String> {
    // Convert straight RGBA to premultiplied RGBA8 buffer expected by SoftwareBitmap.
    let mut premul = tile.rgba.clone();
    for px in premul.chunks_exact_mut(4) {
        let a = px[3] as u16;
        if a < 255 {
            px[0] = ((px[0] as u16 * a) / 255) as u8;
            px[1] = ((px[1] as u16 * a) / 255) as u8;
            px[2] = ((px[2] as u16 * a) / 255) as u8;
        }
    }

    let ibuf = CryptographicBuffer::CreateFromByteArray(&premul)
        .context("CryptographicBuffer creation failed")?;
    let bitmap = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
        &ibuf,
        BitmapPixelFormat::Rgba8,
        tile.width as i32,
        tile.height as i32,
        BitmapAlphaMode::Premultiplied,
    )
    .context("SoftwareBitmap creation failed")?;

    let async_op = engine
        .RecognizeAsync(&bitmap)
        .context("OcrEngine::RecognizeAsync failed")?;
    let ocr_result = async_op.get().context("OCR recognition failed")?;

    let mut lines_out = Vec::new();
    if let Ok(lines) = ocr_result.Lines() {
        let count = lines.Size().unwrap_or(0);
        for i in 0..count {
            if let Ok(line) = lines.GetAt(i) {
                if let Ok(t) = line.Text() {
                    let s = t.to_string();
                    if !s.trim().is_empty() {
                        lines_out.push(s);
                    }
                }
            }
        }
    }
    if lines_out.is_empty() {
        if let Ok(full) = ocr_result.Text() {
            return Ok(full.to_string());
        }
    }
    Ok(lines_out.join("\r\n"))
}

#[derive(Debug, Clone)]
struct OcrWordBox {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    text: String,
}

/// Extract tabular text as Excel-ready Tab-Separated Values (`\t` between columns, `\r\n` between rows)
/// using exact word bounding boxes from `Windows.Media.Ocr`.
pub fn recognize_table_tsv(img: &CapturedImage) -> Result<String> {
    if img.width == 0 || img.height == 0 {
        return Err(anyhow!("빈 이미지는 표 OCR을 수행할 수 없습니다."));
    }
    ensure_winrt_init();

    let engine = OcrEngine::TryCreateFromUserProfileLanguages()
        .context("Windows OCR 엔진 초기화 실패")?;
    let max_dim = OcrEngine::MaxImageDimension().unwrap_or(2600).min(2400).max(512);
    let working = if img.width > max_dim {
        downscale_to_max_width(img, max_dim)
    } else {
        img.clone()
    };

    let mut all_words: Vec<OcrWordBox> = Vec::new();
    let tile_h = max_dim;
    let overlap = 120u32.min(tile_h / 4);
    let step = tile_h - overlap;
    let mut y_off = 0u32;

    while y_off < working.height {
        let h = (working.height - y_off).min(tile_h);
        let tile = working.crop_local(0, y_off, working.width, h);
        if let Ok(mut words) = recognize_tile_words(&engine, &tile, y_off as f32) {
            for wbox in words.drain(..) {
                let dup = all_words.iter().any(|p| {
                    (p.y - wbox.y).abs() < p.h.max(8.0) * 0.5
                        && (p.x - wbox.x).abs() < 20.0
                        && p.text == wbox.text
                });
                if !dup {
                    all_words.push(wbox);
                }
            }
        }
        if y_off + h >= working.height {
            break;
        }
        y_off += step;
    }

    if all_words.is_empty() {
        return Ok(String::new());
    }

    Ok(format_words_as_tsv(&mut all_words))
}

fn recognize_tile_words(
    engine: &OcrEngine,
    tile: &CapturedImage,
    y_offset: f32,
) -> Result<Vec<OcrWordBox>> {
    let mut premul = tile.rgba.clone();
    for px in premul.chunks_exact_mut(4) {
        let a = px[3] as u16;
        if a < 255 {
            px[0] = ((px[0] as u16 * a) / 255) as u8;
            px[1] = ((px[1] as u16 * a) / 255) as u8;
            px[2] = ((px[2] as u16 * a) / 255) as u8;
        }
    }
    let ibuf = CryptographicBuffer::CreateFromByteArray(&premul)?;
    let bitmap = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
        &ibuf,
        BitmapPixelFormat::Rgba8,
        tile.width as i32,
        tile.height as i32,
        BitmapAlphaMode::Premultiplied,
    )?;
    let ocr_result = engine.RecognizeAsync(&bitmap)?.get()?;

    let mut out = Vec::new();
    if let Ok(lines) = ocr_result.Lines() {
        let lcount = lines.Size().unwrap_or(0);
        for li in 0..lcount {
            if let Ok(line) = lines.GetAt(li) {
                if let Ok(words) = line.Words() {
                    let wcount = words.Size().unwrap_or(0);
                    for wi in 0..wcount {
                        if let Ok(word) = words.GetAt(wi) {
                            let text = word.Text().map(|t| t.to_string()).unwrap_or_default();
                            if text.trim().is_empty() {
                                continue;
                            }
                            if let Ok(rc) = word.BoundingRect() {
                                out.push(OcrWordBox {
                                    x: rc.X,
                                    y: rc.Y + y_offset,
                                    w: rc.Width.max(1.0),
                                    h: rc.Height.max(1.0),
                                    text,
                                });
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(out)
}

fn format_words_as_tsv(words: &mut [OcrWordBox]) -> String {
    // 1. Sort top-to-bottom, then left-to-right.
    words.sort_by(|a, b| {
        a.y.partial_cmp(&b.y)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal))
    });

    // 2. Group words into horizontal rows based on vertical center proximity.
    let mut rows: Vec<(f32, f32, Vec<OcrWordBox>)> = Vec::new();
    for w in words.iter().cloned() {
        let cy = w.y + w.h * 0.5;
        if let Some(row) = rows
            .iter_mut()
            .find(|(ry, rh, _)| (cy - *ry).abs() <= (*rh * 0.6).max(w.h * 0.55))
        {
            let n = row.2.len() as f32;
            row.0 = (row.0 * n + cy) / (n + 1.0);
            row.1 = (row.1 * n + w.h) / (n + 1.0);
            row.2.push(w);
        } else {
            rows.push((cy, w.h, vec![w]));
        }
    }

    // 3. Merge adjacent words inside each row into cell spans when horizontal gap is small.
    let mut row_cells: Vec<Vec<(f32, String)>> = Vec::with_capacity(rows.len());
    for (_, avg_h, mut rwords) in rows {
        rwords.sort_by(|a, b| a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal));
        let gap_thresh = (avg_h * 1.15).max(18.0);
        let mut cells: Vec<(f32, f32, String)> = Vec::new(); // (start_x, end_x, text)
        for w in rwords {
            if let Some(last) = cells.last_mut() {
                if w.x - last.1 <= gap_thresh {
                    last.2.push(' ');
                    last.2.push_str(&w.text);
                    last.1 = last.1.max(w.x + w.w);
                    continue;
                }
            }
            cells.push((w.x, w.x + w.w, w.text));
        }
        row_cells.push(cells.into_iter().map(|(x, _, t)| (x, t)).collect());
    }

    // 4. Discover global column anchor X positions across all rows so empty cells align properly.
    let mut anchors: Vec<f32> = Vec::new();
    let mut all_starts: Vec<f32> = row_cells
        .iter()
        .flat_map(|r| r.iter().map(|(x, _)| *x))
        .collect();
    all_starts.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    for sx in all_starts {
        if let Some(last) = anchors.last_mut() {
            if (sx - *last).abs() <= 36.0 {
                *last = (*last + sx) * 0.5;
                continue;
            }
        }
        anchors.push(sx);
    }

    let mut tsv_lines = Vec::with_capacity(row_cells.len());
    for cells in row_cells {
        if anchors.len() <= 1 {
            tsv_lines.push(
                cells
                    .into_iter()
                    .map(|(_, t)| t)
                    .collect::<Vec<_>>()
                    .join("\t"),
            );
            continue;
        }
        let mut grid = vec![String::new(); anchors.len()];
        for (cx, text) in cells {
            let col_idx = anchors
                .iter()
                .enumerate()
                .min_by(|(_, a), (_, b)| {
                    (cx - **a)
                        .abs()
                        .partial_cmp(&(cx - **b).abs())
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .map(|(idx, _)| idx)
                .unwrap_or(0);
            if !grid[col_idx].is_empty() {
                grid[col_idx].push(' ');
            }
            grid[col_idx].push_str(&text);
        }
        while grid.last().is_some_and(|s| s.is_empty()) {
            grid.pop();
        }
        tsv_lines.push(grid.join("\t"));
    }

    tsv_lines.join("\r\n")
}

fn downscale_to_max_width(img: &CapturedImage, max_w: u32) -> CapturedImage {
    let scale = max_w as f32 / img.width as f32;
    let new_w = max_w.max(1);
    let new_h = ((img.height as f32 * scale).round() as u32).max(1);
    let mut out = CapturedImage::new_blank(new_w, new_h, img.origin_x, img.origin_y);
    for y in 0..new_h {
        let sy = ((y as f32 / scale) as u32).min(img.height - 1);
        for x in 0..new_w {
            let sx = ((x as f32 / scale) as u32).min(img.width - 1);
            out.set_pixel(x, y, img.pixel(sx, sy));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::size_of;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{COLORREF, RECT};
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, CreateFontW, CreateSolidBrush, DeleteDC,
        DeleteObject, DrawTextW, FillRect, SelectObject, SetBkMode, SetTextColor, BITMAPINFO,
        BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, DT_CENTER, DT_SINGLELINE, DT_VCENTER,
        TRANSPARENT,
    };

    #[test]
    fn windows_ocr_recognizes_rendered_text() {
        // Render clear high-contrast text into a CapturedImage and run real Windows OCR!
        let w = 480i32;
        let h = 120i32;
        let mut rgba = vec![255u8; (w as usize) * (h as usize) * 4];
        unsafe {
            let mem_dc = CreateCompatibleDC(None);
            let bmi = BITMAPINFO {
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
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let dib = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
            let old = SelectObject(mem_dc, dib);
            let mut rc = RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            };
            let bg = CreateSolidBrush(COLORREF(0x00FFFFFF));
            FillRect(mem_dc, &rc, bg);
            let _ = DeleteObject(bg);

            let font = CreateFontW(
                -42,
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
            SetBkMode(mem_dc, TRANSPARENT);
            SetTextColor(mem_dc, COLORREF(0x00000000));
            let mut text: Vec<u16> = "SCANOUT 2026".encode_utf16().collect();
            DrawTextW(mem_dc, &mut text, &mut rc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);

            let src = std::slice::from_raw_parts(bits as *const u8, (w * h * 4) as usize);
            for (s, d) in src.chunks_exact(4).zip(rgba.chunks_exact_mut(4)) {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = 255;
            }

            SelectObject(mem_dc, old_f);
            let _ = DeleteObject(font);
            SelectObject(mem_dc, old);
            let _ = DeleteObject(dib);
            let _ = DeleteDC(mem_dc);
        }

        let img = CapturedImage {
            width: w as u32,
            height: h as u32,
            rgba,
            origin_x: 0,
            origin_y: 0,
            hdr_tonemapped: false,
        };
        let res = recognize_text_from_image(&img).expect("Windows OCR should succeed");
        println!("OCR TEST RESULT: {:?}", res);
        assert!(
            res.to_uppercase().contains("SCANOUT") || res.contains("2026"),
            "Unexpected OCR result: {:?}",
            res
        );
    }

    #[test]
    fn table_tsv_formats_multi_column_words_with_tabs() {
        let mut words = vec![
            OcrWordBox { x: 20.0, y: 10.0, w: 40.0, h: 18.0, text: "Item".into() },
            OcrWordBox { x: 180.0, y: 11.0, w: 45.0, h: 18.0, text: "Price".into() },
            OcrWordBox { x: 340.0, y: 10.0, w: 30.0, h: 18.0, text: "Qty".into() },
            OcrWordBox { x: 22.0, y: 46.0, w: 48.0, h: 18.0, text: "Apple".into() },
            OcrWordBox { x: 342.0, y: 47.0, w: 20.0, h: 18.0, text: "5".into() },
        ];
        let tsv = format_words_as_tsv(&mut words);
        assert_eq!(tsv, "Item\tPrice\tQty\r\nApple\t\t5");
    }
}
