//! High-resolution PrismShot app icon loader & ICO/DIB encoder.
//! Shared between `build.rs` (PE `.rsrc` multi-resolution exe icon) and `src/icon.rs` (Tray/UI).

use image::imageops::FilterType;

const ICON_MASTER_PNG: &[u8] = include_bytes!("../assets/prismshot_icon.png");

/// Renders the studio-grade PrismShot app icon at `dim × dim` RGBA8 using Lanczos3 resampling.
pub fn render_icon_rgba(dim: u32) -> Vec<u8> {
    let dim = dim.max(1);
    let img = image::load_from_memory(ICON_MASTER_PNG)
        .expect("embedded prismshot_icon.png must be valid PNG")
        .to_rgba8();
    if img.width() == dim && img.height() == dim {
        img.into_raw()
    } else {
        image::imageops::resize(&img, dim, dim, FilterType::Lanczos3).into_raw()
    }
}

/// Encodes a `dim × dim` RGBA8 icon into the classic Win32 `RT_ICON` DIB format
/// (`BITMAPINFOHEADER` with `biHeight = 2*dim`, bottom-up BGRA XOR bitmap + 1-bpp AND mask).
#[allow(dead_code)]
pub fn encode_icon_dib(dim: u32, rgba: &[u8]) -> Vec<u8> {
    let w = dim as usize;
    let h = dim as usize;
    let and_stride = ((w + 31) / 32) * 4;
    let xor_bytes = w * h * 4;
    let and_bytes = and_stride * h;

    let mut out = Vec::with_capacity(40 + xor_bytes + and_bytes);
    out.extend_from_slice(&40u32.to_le_bytes()); // biSize
    out.extend_from_slice(&(dim as i32).to_le_bytes()); // biWidth
    out.extend_from_slice(&((dim * 2) as i32).to_le_bytes()); // biHeight (XOR + AND)
    out.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    out.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
    out.extend_from_slice(&0u32.to_le_bytes()); // biCompression = BI_RGB
    out.extend_from_slice(&((xor_bytes + and_bytes) as u32).to_le_bytes()); // biSizeImage
    out.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
    out.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
    out.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    out.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant

    // Bottom-up BGRA XOR image
    for y in (0..h).rev() {
        let row = y * w * 4;
        for x in 0..w {
            let i = row + x * 4;
            out.push(rgba[i + 2]); // B
            out.push(rgba[i + 1]); // G
            out.push(rgba[i]); // R
            out.push(rgba[i + 3]); // A
        }
    }

    // Bottom-up 1-bpp AND mask (1 = fully transparent pixel, 0 = opaque/blended)
    for y in (0..h).rev() {
        let row = y * w * 4;
        let mut mask_row = vec![0u8; and_stride];
        for x in 0..w {
            if rgba[row + x * 4 + 3] < 8 {
                mask_row[x / 8] |= 0x80 >> (x % 8);
            }
        }
        out.extend_from_slice(&mask_row);
    }

    out
}
