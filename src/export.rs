use std::fs;
use std::io::Cursor;
use std::mem::size_of;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};
use image::{ImageFormat, RgbaImage};
use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{HANDLE, HWND};
use windows::Win32::Graphics::Gdi::{BITMAPINFOHEADER, BI_RGB};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::Controls::Dialogs::{
    GetSaveFileNameW, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
};

use crate::types::CapturedImage;

/// Default capture output directory: `%USERPROFILE%\Pictures\PrismShot`.
pub fn default_save_dir() -> PathBuf {
    let base = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let dir = base.join("Pictures").join("PrismShot");
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn default_timestamp_filename(ext: &str) -> String {
    let st = unsafe { GetLocalTime() };
    format!(
        "PrismShot_{:04}{:02}{:02}_{:02}{:02}{:02}.{}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond, ext
    )
}

/// Save a [`CapturedImage`] to disk (PNG, JPEG, or WebP inferred from extension).
pub fn save_image_to_path(img: &CapturedImage, path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let rgba = RgbaImage::from_raw(img.width, img.height, img.rgba.clone())
        .ok_or_else(|| anyhow!("Invalid RGBA buffer dimensions"))?;

    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("png")
        .to_ascii_lowercase();

    let format = match ext.as_str() {
        "jpg" | "jpeg" => ImageFormat::Jpeg,
        "webp" => ImageFormat::WebP,
        _ => ImageFormat::Png,
    };

    if format == ImageFormat::Jpeg {
        let rgb = image::DynamicImage::ImageRgba8(rgba).to_rgb8();
        rgb.save_with_format(path, ImageFormat::Jpeg)
            .with_context(|| format!("Failed to save JPEG to {}", path.display()))?;
    } else if format == ImageFormat::WebP && (img.width > 16383 || img.height > 16383) {
        // WebP format specification caps width/height at 16,383 px; fall back to PNG for ultra-tall scroll captures.
        let png_path = path.with_extension("png");
        rgba.save_with_format(&png_path, ImageFormat::Png)
            .with_context(|| {
                format!(
                    "WebP max dimension (16,383px) exceeded; failed saving PNG to {}",
                    png_path.display()
                )
            })?;
    } else {
        rgba.save_with_format(path, format)
            .with_context(|| format!("Failed to save image to {}", path.display()))?;
    }
    Ok(())
}

/// Automatically save a capture into `Pictures\PrismShot` with a timestamped PNG filename.
pub fn auto_save_image(img: &CapturedImage) -> Result<PathBuf> {
    let path = default_save_dir().join(default_timestamp_filename("png"));
    save_image_to_path(img, &path)?;
    Ok(path)
}

/// Copy UTF-16 text (`CF_UNICODETEXT`) to the Windows clipboard (used by OCR and Color Picker).
pub fn copy_text_to_clipboard(text: &str) -> Result<()> {
    const CF_UNICODETEXT: u32 = 13;
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = unsafe {
        std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * size_of::<u16>())
    };

    unsafe {
        OpenClipboard(None).context("OpenClipboard failed")?;
        let res = (|| -> Result<()> {
            EmptyClipboard().context("EmptyClipboard failed")?;
            set_clipboard_bytes(CF_UNICODETEXT, bytes)?;
            Ok(())
        })();
        let _ = CloseClipboard();
        res
    }
}

/// Encode [`CapturedImage`] to PNG bytes in memory.
pub fn encode_png_bytes(img: &CapturedImage) -> Result<Vec<u8>> {
    let rgba = RgbaImage::from_raw(img.width, img.height, img.rgba.clone())
        .ok_or_else(|| anyhow!("Invalid RGBA buffer dimensions"))?;
    let mut buf = Cursor::new(Vec::new());
    rgba.write_to(&mut buf, ImageFormat::Png)
        .context("Failed to encode PNG")?;
    Ok(buf.into_inner())
}

/// Show native Windows Save File dialog and return the chosen path.
pub fn show_save_dialog(owner: Option<HWND>) -> Option<PathBuf> {
    let dir = default_save_dir();
    let default_path = dir.join(default_timestamp_filename("png"));
    let mut file_buf = vec![0u16; 1024];
    let initial: Vec<u16> = default_path.to_string_lossy().encode_utf16().collect();
    let copy_len = initial.len().min(file_buf.len() - 1);
    file_buf[..copy_len].copy_from_slice(&initial[..copy_len]);

    // Filter string: double-NUL terminated pairs.
    let filter: Vec<u16> = "PNG Image (*.png)\0*.png\0JPEG Image (*.jpg)\0*.jpg\0WebP Image (*.webp)\0*.webp\0All Files (*.*)\0*.*\0\0"
        .encode_utf16()
        .collect();
    let def_ext: Vec<u16> = "png\0".encode_utf16().collect();

    let mut ofn = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner.unwrap_or_default(),
        lpstrFilter: PCWSTR(filter.as_ptr()),
        nFilterIndex: 1,
        lpstrFile: PWSTR(file_buf.as_mut_ptr()),
        nMaxFile: file_buf.len() as u32,
        lpstrDefExt: PCWSTR(def_ext.as_ptr()),
        Flags: OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST,
        ..Default::default()
    };

    unsafe {
        if GetSaveFileNameW(&mut ofn).as_bool() {
            let nul = file_buf
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(file_buf.len());
            let s = String::from_utf16_lossy(&file_buf[..nul]);
            if !s.is_empty() {
                return Some(PathBuf::from(s));
            }
        }
    }
    None
}

/// Copy [`CapturedImage`] to the Windows clipboard in both `CF_DIB` and `PNG` formats.
pub fn copy_image_to_clipboard(img: &CapturedImage) -> Result<()> {
    let png_bytes = encode_png_bytes(img)?;

    // Build standard bottom-up 32-bit BGRA CF_DIB payload for universal app compatibility.
    let w = img.width as usize;
    let h = img.height as usize;
    let header_size = size_of::<BITMAPINFOHEADER>();
    let pixel_bytes = w * h * 4;
    let mut dib = vec![0u8; header_size + pixel_bytes];

    let header = BITMAPINFOHEADER {
        biSize: header_size as u32,
        biWidth: img.width as i32,
        biHeight: img.height as i32, // positive => bottom-up DIB
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        biSizeImage: pixel_bytes as u32,
        ..Default::default()
    };
    unsafe {
        std::ptr::copy_nonoverlapping(
            &header as *const BITMAPINFOHEADER as *const u8,
            dib.as_mut_ptr(),
            header_size,
        );
    }

    let stride = w * 4;
    for y in 0..h {
        let src_row = (h - 1 - y) * stride;
        let dst_row = header_size + y * stride;
        for x in 0..w {
            let s = src_row + x * 4;
            let d = dst_row + x * 4;
            dib[d] = img.rgba[s + 2];
            dib[d + 1] = img.rgba[s + 1];
            dib[d + 2] = img.rgba[s];
            dib[d + 3] = img.rgba[s + 3];
        }
    }

    const CF_DIB: u32 = 8;

    unsafe {
        OpenClipboard(None).context("OpenClipboard failed")?;
        let res = (|| -> Result<()> {
            EmptyClipboard().context("EmptyClipboard failed")?;

            set_clipboard_bytes(CF_DIB, &dib)?;

            let png_fmt = RegisterClipboardFormatW(w!("PNG"));
            if png_fmt != 0 {
                let _ = set_clipboard_bytes(png_fmt, &png_bytes);
            }
            Ok(())
        })();
        let _ = CloseClipboard();
        res
    }
}

unsafe fn set_clipboard_bytes(format: u32, data: &[u8]) -> Result<()> {
    let hmem = GlobalAlloc(GMEM_MOVEABLE, data.len()).context("GlobalAlloc failed")?;
    let ptr = GlobalLock(hmem) as *mut u8;
    if ptr.is_null() {
        return Err(anyhow!("GlobalLock returned null"));
    }
    std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
    let _ = GlobalUnlock(hmem);
    SetClipboardData(format, HANDLE(hmem.0)).context("SetClipboardData failed")?;
    Ok(())
}
