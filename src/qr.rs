//! Offline QR Code (`rqrr`) + 1D EAN-13/UPC-A Barcode Decoder.
//! Supports automatic URL opening via native Windows `ShellExecuteW`.

use windows::core::{w, PCWSTR};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use crate::types::CapturedImage;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedCode {
    pub kind: &'static str,
    pub payload: String,
}

impl DecodedCode {
    pub fn is_http_url(&self) -> bool {
        let lower = self.payload.trim().to_ascii_lowercase();
        lower.starts_with("http://") || lower.starts_with("https://")
    }
}

/// Detect and decode all QR codes and 1D EAN-13 barcodes present in `img`.
pub fn decode_codes_from_image(img: &CapturedImage) -> Vec<DecodedCode> {
    let mut results = Vec::new();
    if img.width < 16 || img.height < 16 {
        return results;
    }

    // 1. Decode QR codes using `rqrr` over grayscale luma.
    let mut gray = vec![0u8; (img.width as usize) * (img.height as usize)];
    for (dst, px) in gray.iter_mut().zip(img.rgba.chunks_exact(4)) {
        *dst = ((px[0] as u32 * 30 + px[1] as u32 * 59 + px[2] as u32 * 11) / 100) as u8;
    }

    let w = img.width as usize;
    let h = img.height as usize;
    let mut prepared = rqrr::PreparedImage::prepare_from_greyscale(w, h, |x, y| gray[y * w + x]);
    for grid in prepared.detect_grids() {
        if let Ok((_meta, content)) = grid.decode() {
            let trimmed = content.trim().to_string();
            if !trimmed.is_empty() && !results.iter().any(|r: &DecodedCode| r.payload == trimmed) {
                results.push(DecodedCode {
                    kind: "QR",
                    payload: trimmed,
                });
            }
        }
    }

    // 2. Scan horizontal slices for 1D EAN-13 / UPC-A barcodes.
    for code in decode_ean13_from_gray(&gray, w, h) {
        if !results.iter().any(|r| r.payload == code) {
            results.push(DecodedCode {
                kind: "EAN-13",
                payload: code,
            });
        }
    }

    results
}

/// Safely open an `http://` or `https://` URL in the default browser.
pub fn open_http_url(url: &str) {
    let trimmed = url.trim();
    let lower = trimmed.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return;
    }
    let wide: Vec<u16> = trimmed.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(wide.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

// ---------------------------------------------------------------------------
// Pure-Rust EAN-13 1D Barcode Scanline Decoder
// ---------------------------------------------------------------------------

const L_PATTERNS: [[u8; 4]; 10] = [
    [3, 2, 1, 1],
    [2, 2, 2, 1],
    [2, 1, 2, 2],
    [1, 4, 1, 1],
    [1, 1, 3, 2],
    [1, 2, 3, 1],
    [1, 1, 1, 4],
    [1, 3, 1, 2],
    [1, 2, 1, 3],
    [3, 1, 1, 2],
];

const G_PATTERNS: [[u8; 4]; 10] = [
    [1, 1, 2, 3],
    [1, 2, 2, 2],
    [2, 2, 1, 2],
    [1, 1, 4, 1],
    [2, 3, 1, 1],
    [1, 3, 2, 1],
    [4, 1, 1, 1],
    [2, 1, 3, 1],
    [3, 1, 2, 1],
    [2, 1, 1, 3],
];

// First-digit parity table (0 = L, 1 = G) for digits 1..=6.
const FIRST_DIGIT_PARITY: [[u8; 6]; 10] = [
    [0, 0, 0, 0, 0, 0],
    [0, 0, 1, 0, 1, 1],
    [0, 0, 1, 1, 0, 1],
    [0, 0, 1, 1, 1, 0],
    [0, 1, 0, 0, 1, 1],
    [0, 1, 1, 0, 0, 1],
    [0, 1, 1, 1, 0, 0],
    [0, 1, 0, 1, 0, 1],
    [0, 1, 0, 1, 1, 0],
    [0, 1, 1, 0, 1, 0],
];

fn decode_ean13_from_gray(gray: &[u8], w: usize, h: usize) -> Vec<String> {
    let mut found = Vec::new();
    if w < 100 || h < 12 {
        return found;
    }
    let step_y = (h / 24).max(1);
    let mut y = step_y / 2;
    while y < h {
        let row = &gray[y * w..(y + 1) * w];
        if let Some(code) = decode_ean13_row(row) {
            if !found.contains(&code) {
                found.push(code);
            }
        }
        y += step_y;
    }
    found
}

fn decode_ean13_row(row: &[u8]) -> Option<String> {
    // Adaptive row threshold using min/max contrast
    let mut min_v = 255u8;
    let mut max_v = 0u8;
    for &p in row {
        min_v = min_v.min(p);
        max_v = max_v.max(p);
    }
    if max_v.saturating_sub(min_v) < 40 {
        return None;
    }
    let thresh = ((min_v as u16 + max_v as u16) / 2) as u8;

    // Run-length encode alternating dark/light runs: (is_dark, length)
    let mut runs: Vec<(bool, u32)> = Vec::new();
    let mut cur_dark = row[0] < thresh;
    let mut cur_len = 1u32;
    for &p in &row[1..] {
        let d = p < thresh;
        if d == cur_dark {
            cur_len += 1;
        } else {
            runs.push((cur_dark, cur_len));
            cur_dark = d;
            cur_len = 1;
        }
    }
    runs.push((cur_dark, cur_len));

    // EAN-13 has 59 runs: 3 start + 24 left + 5 middle + 24 right + 3 end = 59
    if runs.len() < 59 {
        return None;
    }

    for start in 0..=(runs.len() - 59) {
        // Start guard must be dark-light-dark (1-1-1)
        if !runs[start].0 || runs[start + 1].0 || !runs[start + 2].0 {
            continue;
        }
        let unit = (runs[start].1 + runs[start + 1].1 + runs[start + 2].1) as f32 / 3.0;
        if unit < 1.0 {
            continue;
        }
        if (runs[start].1 as f32 - unit).abs() > unit * 0.6
            || (runs[start + 1].1 as f32 - unit).abs() > unit * 0.6
            || (runs[start + 2].1 as f32 - unit).abs() > unit * 0.6
        {
            continue;
        }

        // Check middle guard (light-dark-light-dark-light = 1-1-1-1-1) at offset 27..32
        let mid = start + 27;
        let mid_ok = (0..5).all(|k| {
            let expected_dark = (k % 2) == 1;
            runs[mid + k].0 == expected_dark
                && (runs[mid + k].1 as f32 - unit).abs() <= unit * 0.65
        });
        if !mid_ok {
            continue;
        }

        // Decode 6 left digits (each 4 runs, sum = 7 modules)
        let mut digits = [0u8; 13];
        let mut parity = [0u8; 6];
        let mut ok = true;
        for d in 0..6 {
            let base = start + 3 + d * 4;
            let lens = [
                runs[base].1,
                runs[base + 1].1,
                runs[base + 2].1,
                runs[base + 3].1,
            ];
            if let Some((val, is_g)) = match_ean_digit(lens, true) {
                digits[d + 1] = val;
                parity[d] = if is_g { 1 } else { 0 };
            } else {
                ok = false;
                break;
            }
        }
        if !ok {
            continue;
        }

        // Determine first digit from L/G parity pattern
        let Some(first) = FIRST_DIGIT_PARITY.iter().position(|p| p == &parity) else {
            continue;
        };
        digits[0] = first as u8;

        // Decode 6 right digits (R patterns share identical run lengths with L patterns)
        for d in 0..6 {
            let base = start + 32 + d * 4;
            let lens = [
                runs[base].1,
                runs[base + 1].1,
                runs[base + 2].1,
                runs[base + 3].1,
            ];
            if let Some((val, is_g)) = match_ean_digit(lens, false) {
                if is_g {
                    ok = false;
                    break;
                }
                digits[7 + d] = val;
            } else {
                ok = false;
                break;
            }
        }
        if !ok {
            continue;
        }

        // Verify EAN-13 checksum
        let mut sum = 0u32;
        for i in 0..12 {
            let weight = if i % 2 == 0 { 1 } else { 3 };
            sum += (digits[i] as u32) * weight;
        }
        let check = ((10 - (sum % 10)) % 10) as u8;
        if check == digits[12] {
            let s: String = digits.iter().map(|d| (b'0' + *d) as char).collect();
            return Some(s);
        }
    }
    None
}

fn match_ean_digit(lens: [u32; 4], allow_g: bool) -> Option<(u8, bool)> {
    let total = (lens[0] + lens[1] + lens[2] + lens[3]) as f32;
    if total < 4.0 {
        return None;
    }
    let norm = [
        lens[0] as f32 * 7.0 / total,
        lens[1] as f32 * 7.0 / total,
        lens[2] as f32 * 7.0 / total,
        lens[3] as f32 * 7.0 / total,
    ];

    let mut best_err = f32::MAX;
    let mut best: Option<(u8, bool)> = None;

    for (d, pat) in L_PATTERNS.iter().enumerate() {
        let err: f32 = (0..4).map(|i| (norm[i] - pat[i] as f32).abs()).sum();
        if err < best_err {
            best_err = err;
            best = Some((d as u8, false));
        }
    }
    if allow_g {
        for (d, pat) in G_PATTERNS.iter().enumerate() {
            let err: f32 = (0..4).map(|i| (norm[i] - pat[i] as f32).abs()).sum();
            if err < best_err {
                best_err = err;
                best = Some((d as u8, true));
            }
        }
    }
    if best_err <= 1.25 {
        best
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_ean13_image(digits: [u8; 13], scale: u32) -> CapturedImage {
        let mut bits: Vec<bool> = Vec::new();
        // Quiet zone
        bits.extend(std::iter::repeat(false).take(12));
        // Start guard 101
        bits.extend([true, false, true]);
        let parity = FIRST_DIGIT_PARITY[digits[0] as usize];
        for i in 0..6 {
            let pat = if parity[i] == 1 {
                G_PATTERNS[digits[i + 1] as usize]
            } else {
                L_PATTERNS[digits[i + 1] as usize]
            };
            // Left digits start with light (0), dark (1), light (0), dark (1)
            for (k, &len) in pat.iter().enumerate() {
                bits.extend(std::iter::repeat(k % 2 == 1).take(len as usize));
            }
        }
        // Middle guard 01010
        bits.extend([false, true, false, true, false]);
        for i in 0..6 {
            let pat = L_PATTERNS[digits[7 + i] as usize];
            // Right digits start with dark (1), light (0), dark (1), light (0)
            for (k, &len) in pat.iter().enumerate() {
                bits.extend(std::iter::repeat(k % 2 == 0).take(len as usize));
            }
        }
        // End guard 101
        bits.extend([true, false, true]);
        bits.extend(std::iter::repeat(false).take(12));

        let w = (bits.len() as u32) * scale;
        let h = 80u32;
        let mut img = CapturedImage::new_blank(w, h, 0, 0);
        for y in 0..h {
            for (bi, &is_dark) in bits.iter().enumerate() {
                let col = if is_dark && y >= 10 && y < h - 10 {
                    [10, 10, 10, 255]
                } else {
                    [250, 250, 250, 255]
                };
                for s in 0..scale {
                    img.set_pixel((bi as u32) * scale + s, y, col);
                }
            }
        }
        img
    }

    #[test]
    fn decodes_ean13_barcode_accurately() {
        // Valid EAN-13: 8801043015653 (sum = 8+24+0+3+0+12+3+0+1+15+6+15 = 87 -> check = 3)
        let digits = [8, 8, 0, 1, 0, 4, 3, 0, 1, 5, 6, 5, 3];
        let img = encode_ean13_image(digits, 3);
        let decoded = decode_codes_from_image(&img);
        assert_eq!(
            decoded,
            vec![DecodedCode {
                kind: "EAN-13",
                payload: "8801043015653".to_string(),
            }]
        );
    }
}
