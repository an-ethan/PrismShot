use std::mem::size_of;

use anyhow::Result;
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS, HBITMAP,
};
use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, HICON, ICONINFO};

#[path = "icon_art.rs"]
pub mod art;

/// Creates a crisp, anti-aliased Win32 `HICON` at the requested pixel dimension (e.g. 16, 32, 48).
pub fn create_app_hicon(dim: u32) -> Result<HICON> {
    let rgba = art::render_icon_rgba(dim);
    let dim_i = dim as i32;

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: dim_i,
            biHeight: -dim_i, // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    unsafe {
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let color_bmp: HBITMAP = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)?;
        let dst =
            std::slice::from_raw_parts_mut(bits as *mut u8, (dim as usize) * (dim as usize) * 4);

        for (src_px, dst_px) in rgba.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
            dst_px[0] = src_px[2]; // B
            dst_px[1] = src_px[1]; // G
            dst_px[2] = src_px[0]; // R
            dst_px[3] = src_px[3]; // A
        }

        // All-zero monochrome mask lets Windows use the 32-bit alpha channel cleanly.
        let mask_bmp = CreateBitmap(dim_i, dim_i, 1, 1, None);
        let icon_info = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask_bmp,
            hbmColor: color_bmp,
        };
        let icon = CreateIconIndirect(&icon_info)?;
        let _ = DeleteObject(color_bmp);
        let _ = DeleteObject(mask_bmp);
        Ok(icon)
    }
}
