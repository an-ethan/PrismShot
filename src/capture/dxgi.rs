use std::collections::HashMap;
use std::mem::size_of;
use std::slice;

use anyhow::{anyhow, Context, Result};
use rayon::prelude::*;
use windows::core::Interface;
use windows::Win32::Devices::Display::{
    DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QueryDisplayConfig,
    DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL, DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
    DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO,
    DISPLAYCONFIG_SDR_WHITE_LEVEL, DISPLAYCONFIG_SOURCE_DEVICE_NAME, QDC_ONLY_ACTIVE_PATHS,
};
use windows::Win32::Foundation::{ERROR_SUCCESS, RECT};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_BOX,
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE,
    D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020, DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM,
    DXGI_FORMAT_R10G10B10A2_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_MODE_ROTATION_ROTATE180,
    DXGI_MODE_ROTATION_ROTATE270, DXGI_MODE_ROTATION_ROTATE90, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC,
    SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, SRCCOPY,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput1, IDXGIOutput5, IDXGIOutput6,
    IDXGIOutputDuplication, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_NOT_FOUND,
    DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
};

use super::hdr::{convert_f16_scrgb_to_rgba8, convert_r10g10b10a2_to_rgba8};
use super::{CaptureBackend, CaptureStream, StreamFrame};
use crate::types::{diag_log, CapturedImage, DisplayInfo, RectI32};

/// Windows GPU Scanout capture backend powered by DXGI Desktop Duplication (`IDXGIOutputDuplication`).
pub struct DxgiScanoutBackend;

impl DxgiScanoutBackend {
    pub fn new() -> Result<Self> {
        Ok(Self)
    }

    /// Query Windows per-monitor SDR white level (in nits) keyed by GDI device name (`\\.\DISPLAY1`).
    fn query_sdr_white_levels() -> HashMap<String, f32> {
        let mut map = HashMap::new();
        unsafe {
            let mut path_count = 0u32;
            let mut mode_count = 0u32;
            if GetDisplayConfigBufferSizes(
                QDC_ONLY_ACTIVE_PATHS,
                &mut path_count,
                &mut mode_count,
            ) != ERROR_SUCCESS
            {
                return map;
            }
            let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
            let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
            if QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut path_count,
                paths.as_mut_ptr(),
                &mut mode_count,
                modes.as_mut_ptr(),
                None,
            ) != ERROR_SUCCESS
            {
                return map;
            }
            paths.truncate(path_count as usize);

            for path in &paths {
                let mut src_name = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                    header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                        r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                        size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                        adapterId: path.sourceInfo.adapterId,
                        id: path.sourceInfo.id,
                    },
                    ..Default::default()
                };
                if DisplayConfigGetDeviceInfo(&mut src_name.header) != 0 {
                    continue;
                }
                let nul = src_name
                    .viewGdiDeviceName
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(src_name.viewGdiDeviceName.len());
                let gdi_name = String::from_utf16_lossy(&src_name.viewGdiDeviceName[..nul]);

                let mut sdr_white = DISPLAYCONFIG_SDR_WHITE_LEVEL {
                    header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                        r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
                        size: size_of::<DISPLAYCONFIG_SDR_WHITE_LEVEL>() as u32,
                        adapterId: path.targetInfo.adapterId,
                        id: path.targetInfo.id,
                    },
                    SDRWhiteLevel: 1000,
                };
                if DisplayConfigGetDeviceInfo(&mut sdr_white.header) == 0
                    && sdr_white.SDRWhiteLevel > 0
                {
                    // Windows reports SDRWhiteLevel in 1/1000ths of 80 nits (1000 => 80 nits, 3000 => 240 nits).
                    let nits = (sdr_white.SDRWhiteLevel as f32) * 80.0 / 1000.0;
                    map.insert(gdi_name, nits);
                }
            }
        }
        map
    }

    fn enumerate_displays_internal() -> Result<Vec<DisplayInfo>> {
        let sdr_levels = Self::query_sdr_white_levels();
        let mut results = Vec::new();

        unsafe {
            let factory: IDXGIFactory1 =
                CreateDXGIFactory1().context("CreateDXGIFactory1 failed")?;

            let mut adapter_idx = 0u32;
            loop {
                let adapter: IDXGIAdapter1 = match factory.EnumAdapters1(adapter_idx) {
                    Ok(a) => a,
                    Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                    Err(e) => return Err(e.into()),
                };

                let mut output_idx = 0u32;
                loop {
                    let output = match adapter.EnumOutputs(output_idx) {
                        Ok(o) => o,
                        Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                        Err(e) => return Err(e.into()),
                    };

                    if let Ok(output6) = output.cast::<IDXGIOutput6>() {
                        if let Ok(desc1) = output6.GetDesc1() {
                            if desc1.AttachedToDesktop.as_bool() {
                                let nul = desc1
                                    .DeviceName
                                    .iter()
                                    .position(|&c| c == 0)
                                    .unwrap_or(desc1.DeviceName.len());
                                let name = String::from_utf16_lossy(&desc1.DeviceName[..nul]);
                                let r = desc1.DesktopCoordinates;
                                let rect = RectI32::new(r.left, r.top, r.right, r.bottom);
                                let is_hdr =
                                    desc1.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020;
                                let sdr_white_level_nits =
                                    sdr_levels.get(&name).copied().unwrap_or(80.0);
                                let rotation_degrees = match desc1.Rotation {
                                    DXGI_MODE_ROTATION_ROTATE90 => 90,
                                    DXGI_MODE_ROTATION_ROTATE180 => 180,
                                    DXGI_MODE_ROTATION_ROTATE270 => 270,
                                    _ => 0,
                                };
                                results.push(DisplayInfo {
                                    index: results.len(),
                                    adapter_index: adapter_idx,
                                    output_index: output_idx,
                                    name,
                                    rect,
                                    is_primary: rect.left == 0 && rect.top == 0,
                                    is_hdr,
                                    sdr_white_level_nits,
                                    rotation_degrees,
                                });
                            }
                        }
                    } else if let Ok(desc) = output.GetDesc() {
                        if desc.AttachedToDesktop.as_bool() {
                            let nul = desc
                                .DeviceName
                                .iter()
                                .position(|&c| c == 0)
                                .unwrap_or(desc.DeviceName.len());
                            let name = String::from_utf16_lossy(&desc.DeviceName[..nul]);
                            let r = desc.DesktopCoordinates;
                            let rect = RectI32::new(r.left, r.top, r.right, r.bottom);
                            let sdr_white_level_nits =
                                sdr_levels.get(&name).copied().unwrap_or(80.0);
                            let rotation_degrees = match desc.Rotation {
                                DXGI_MODE_ROTATION_ROTATE90 => 90,
                                DXGI_MODE_ROTATION_ROTATE180 => 180,
                                DXGI_MODE_ROTATION_ROTATE270 => 270,
                                _ => 0,
                            };
                            results.push(DisplayInfo {
                                index: results.len(),
                                adapter_index: adapter_idx,
                                output_index: output_idx,
                                name,
                                rect,
                                is_primary: rect.left == 0 && rect.top == 0,
                                is_hdr: false,
                                sdr_white_level_nits,
                                rotation_degrees,
                            });
                        }
                    }

                    output_idx += 1;
                }

                adapter_idx += 1;
            }
        }

        if results.is_empty() {
            return Err(anyhow!("No active desktop displays found via DXGI"));
        }
        Ok(results)
    }
}

/// Returns `true` if every RGB byte in `img` is literally 0 (typical of an unpopulated
/// initial DXGI Desktop Duplication surface before DWM's first present).
fn is_all_zero_rgb(img: &CapturedImage) -> bool {
    // Fast-path: check every 4-byte pixel; breaks immediately on the first non-black pixel.
    for px in img.rgba.chunks_exact(4) {
        if (px[0] | px[1] | px[2]) != 0 {
            return false;
        }
    }
    true
}

/// Capture a single display (or sub-crop of it) via DXGI Desktop Duplication, falling back
/// cleanly to GDI `BitBlt` for that specific display if DXGI is unavailable, times out on a
/// completely static monitor, or returns an unpopulated all-zero initial surface.
fn capture_display_with_fallback(
    info: &DisplayInfo,
    local_crop: Option<RectI32>,
) -> Result<CapturedImage> {
    let world_rect = if let Some(c) = local_crop {
        let c = c.normalized();
        RectI32::new(
            info.rect.left + c.left,
            info.rect.top + c.top,
            info.rect.left + c.right,
            info.rect.top + c.bottom,
        )
    } else {
        info.rect
    };

    match OutputDuplicator::new(info.clone()).and_then(|mut d| d.capture_single_shot(local_crop)) {
        Ok(img) if !is_all_zero_rgb(&img) => {
            diag_log(&format!(
                "[capture] {} DXGI OK {}x{} @ ({},{})",
                info.name, img.width, img.height, img.origin_x, img.origin_y
            ));
            Ok(img)
        }
        Ok(black_img) => {
            diag_log(&format!(
                "[capture] {} DXGI returned all-zero RGB {}x{}, checking GDI fallback",
                info.name, black_img.width, black_img.height
            ));
            // Double-check against GDI in case DXGI returned an uninitialized zero surface
            // (common on Intel Arc / multi-monitor setups right after DuplicateOutput1).
            if let Ok(gdi) = capture_gdi_region(world_rect) {
                if !is_all_zero_rgb(&gdi) {
                    diag_log(&format!("[capture] {} GDI fallback had visible pixels", info.name));
                    return Ok(gdi);
                }
            }
            Ok(black_img)
        }
        Err(dxgi_err) => {
            diag_log(&format!(
                "[capture] {} DXGI err ({:#}) -> GDI fallback",
                info.name, dxgi_err
            ));
            eprintln!(
                "[ScanoutCapture] {} DXGI 캡쳐 불가/대기초과 ({:#}) -> GDI 폴백 사용",
                info.name, dxgi_err
            );
            capture_gdi_region(world_rect)
        }
    }
}

impl CaptureBackend for DxgiScanoutBackend {
    fn displays(&self) -> Result<Vec<DisplayInfo>> {
        Self::enumerate_displays_internal()
    }

    fn capture_display(&self, display_index: usize) -> Result<CapturedImage> {
        let displays = self.displays()?;
        let info = displays
            .get(display_index)
            .ok_or_else(|| anyhow!("Display index {} out of range", display_index))?;
        capture_display_with_fallback(info, None)
    }

    fn capture_virtual_desktop(&self) -> Result<CapturedImage> {
        let displays = self.displays()?;
        let mut bounds = RectI32::default();
        for d in &displays {
            bounds = bounds.union(d.rect);
        }
        let mut canvas = CapturedImage::new_blank(
            bounds.width() as u32,
            bounds.height() as u32,
            bounds.left,
            bounds.top,
        );

        for info in &displays {
            let img = capture_display_with_fallback(info, None)?;
            canvas.blit_at(&img, info.rect.left - bounds.left, info.rect.top - bounds.top);
        }
        Ok(canvas)
    }

    fn capture_region(&self, region: RectI32) -> Result<CapturedImage> {
        let region = region.normalized();
        if region.is_empty() {
            return Err(anyhow!("Capture region is empty"));
        }
        let displays = self.displays()?;
        let mut canvas = CapturedImage::new_blank(
            region.width() as u32,
            region.height() as u32,
            region.left,
            region.top,
        );

        for info in &displays {
            if let Some(overlap) = region.intersect(info.rect) {
                let local_crop = RectI32::new(
                    overlap.left - info.rect.left,
                    overlap.top - info.rect.top,
                    overlap.right - info.rect.left,
                    overlap.bottom - info.rect.top,
                );
                let piece = capture_display_with_fallback(info, Some(local_crop))?;
                canvas.blit_at(&piece, overlap.left - region.left, overlap.top - region.top);
            }
        }
        Ok(canvas)
    }

    fn open_region_stream(&self, region: RectI32) -> Result<Box<dyn CaptureStream>> {
        let region = region.normalized();
        if region.is_empty() {
            return Err(anyhow!("Stream capture region is empty"));
        }
        let displays = self.displays()?;

        // Find intersecting displays and attach DXGI OutputDuplicator sessions.
        let mut entries = Vec::new();
        for info in displays {
            if let Some(overlap) = region.intersect(info.rect) {
                let local_crop = RectI32::new(
                    overlap.left - info.rect.left,
                    overlap.top - info.rect.top,
                    overlap.right - info.rect.left,
                    overlap.bottom - info.rect.top,
                );
                match OutputDuplicator::new(info.clone()) {
                    Ok(dup) => entries.push(RegionStreamEntry {
                        duplicator: dup,
                        local_crop,
                        world_crop: overlap,
                        dst_offset_x: overlap.left - region.left,
                        dst_offset_y: overlap.top - region.top,
                        last_piece: None,
                    }),
                    Err(err) => {
                        eprintln!(
                            "[ScanoutCapture] DXGI 스트림 초기화 불가 ({:#}) -> GDI 스트림 폴백 사용",
                            err
                        );
                        return Ok(Box::new(GdiRegionStream::new(region)));
                    }
                }
            }
        }

        if entries.is_empty() {
            return Err(anyhow!(
                "Selected region {:?} does not intersect any active display",
                region
            ));
        }

        Ok(Box::new(DxgiRegionStream { region, entries }))
    }
}

/// Manages a persistent `ID3D11Device` + `IDXGIOutputDuplication` for a single display output.
struct OutputDuplicator {
    info: DisplayInfo,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    duplication: IDXGIOutputDuplication,
    staging: Option<ID3D11Texture2D>,
    staging_key: (u32, u32, DXGI_FORMAT),
    dirty_buf: Vec<u8>,
}

impl OutputDuplicator {
    fn new(info: DisplayInfo) -> Result<Self> {
        let (device, context, duplication) = Self::create_session(&info)?;
        Ok(Self {
            info,
            device,
            context,
            duplication,
            staging: None,
            staging_key: (0, 0, DXGI_FORMAT(0)),
            dirty_buf: Vec::new(),
        })
    }

    fn recreate(&mut self) -> Result<()> {
        let (device, context, duplication) = Self::create_session(&self.info)?;
        self.device = device;
        self.context = context;
        self.duplication = duplication;
        self.staging = None;
        self.staging_key = (0, 0, DXGI_FORMAT(0));
        Ok(())
    }

    fn create_session(
        info: &DisplayInfo,
    ) -> Result<(ID3D11Device, ID3D11DeviceContext, IDXGIOutputDuplication)> {
        unsafe {
            let factory: IDXGIFactory1 =
                CreateDXGIFactory1().context("CreateDXGIFactory1 failed")?;
            let adapter: IDXGIAdapter1 = factory
                .EnumAdapters1(info.adapter_index)
                .with_context(|| format!("Failed to get DXGI adapter {}", info.adapter_index))?;
            let output = adapter
                .EnumOutputs(info.output_index)
                .with_context(|| format!("Failed to get DXGI output {}", info.output_index))?;

            let feature_levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
            let mut device: Option<ID3D11Device> = None;
            let mut context: Option<ID3D11DeviceContext> = None;
            let mut actual_level = D3D_FEATURE_LEVEL::default();

            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                None,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&feature_levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                Some(&mut actual_level),
                Some(&mut context),
            )
            .context("D3D11CreateDevice failed")?;

            let device = device.ok_or_else(|| anyhow!("D3D11CreateDevice returned null device"))?;
            let context =
                context.ok_or_else(|| anyhow!("D3D11CreateDevice returned null context"))?;

            // Prefer IDXGIOutput5::DuplicateOutput1 so HDR displays yield native FP16 scRGB
            // instead of DWM-clamped 8-bit SDR.
            let duplication = if let Ok(output5) = output.cast::<IDXGIOutput5>() {
                let formats: &[DXGI_FORMAT] = if info.is_hdr {
                    &[
                        DXGI_FORMAT_R16G16B16A16_FLOAT,
                        DXGI_FORMAT_R10G10B10A2_UNORM,
                        DXGI_FORMAT_B8G8R8A8_UNORM,
                    ]
                } else {
                    &[DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT]
                };
                match output5.DuplicateOutput1(&device, 0, formats) {
                    Ok(d) => d,
                    Err(_) => {
                        let output1: IDXGIOutput1 = output.cast()?;
                        output1
                            .DuplicateOutput(&device)
                            .context("IDXGIOutput1::DuplicateOutput failed")?
                    }
                }
            } else {
                let output1: IDXGIOutput1 = output.cast()?;
                output1
                    .DuplicateOutput(&device)
                    .context("IDXGIOutput1::DuplicateOutput failed")?
            };

            Ok((device, context, duplication))
        }
    }

    fn ensure_staging(&mut self, width: u32, height: u32, format: DXGI_FORMAT) -> Result<&ID3D11Texture2D> {
        let key = (width, height, format);
        if self.staging.is_none() || self.staging_key != key {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut tex: Option<ID3D11Texture2D> = None;
            unsafe {
                self.device
                    .CreateTexture2D(&desc, None, Some(&mut tex))
                    .context("CreateTexture2D staging failed")?;
            }
            self.staging = tex;
            self.staging_key = key;
        }
        Ok(self.staging.as_ref().unwrap())
    }

    /// Acquire a single up-to-date frame from DXGI Desktop Duplication.
    ///
    /// Ignores cursor-only / unpopulated initial frames (`LastPresentTime == 0 && AccumulatedFrames == 0`)
    /// so idle multi-monitor outputs never yield all-black textures.
    fn capture_single_shot(&mut self, local_crop: Option<RectI32>) -> Result<CapturedImage> {
        let mut zero_present_img: Option<CapturedImage> = None;
        for attempt in 0..6 {
            let timeout = if attempt == 0 { 80 } else { 40 };
            match self.acquire_frame(timeout, local_crop) {
                Ok(Some((img, _dirty, has_present))) => {
                    if has_present {
                        if !is_all_zero_rgb(&img) {
                            return Ok(img);
                        }
                        // Even with has_present=true, retry once if the surface is completely zero.
                        zero_present_img = Some(img);
                    }
                    // When !has_present (pointer-only / empty initial frame), do NOT cache or return it!
                }
                Ok(None) => {
                    // Timeout with no GPU present yet; keep waiting briefly, then let caller fall back.
                }
                Err(e) => {
                    if attempt < 2 {
                        let _ = self.recreate();
                        continue;
                    }
                    return Err(e);
                }
            }
        }
        zero_present_img.ok_or_else(|| {
            anyhow!(
                "Timed out waiting for populated DXGI scanout frame on {}",
                self.info.name
            )
        })
    }

    /// Acquire the next GPU scanout frame with optional GPU-side sub-rect crop.
    /// Returns `Ok(None)` on `DXGI_ERROR_WAIT_TIMEOUT`.
    fn acquire_frame(
        &mut self,
        timeout_ms: u32,
        local_crop: Option<RectI32>,
    ) -> Result<Option<(CapturedImage, Vec<RectI32>, bool)>> {
        unsafe {
            let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource = None;

            match self
                .duplication
                .AcquireNextFrame(timeout_ms, &mut frame_info, &mut resource)
            {
                Ok(()) => {}
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(None),
                Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => {
                    self.recreate()?;
                    return Ok(None);
                }
                Err(e) => return Err(e.into()),
            }

            // Ensure ReleaseFrame is always called even if readback fails.
            let read_result = (|| -> Result<(CapturedImage, Vec<RectI32>, bool)> {
                let res = resource.ok_or_else(|| anyhow!("DXGI returned null resource"))?;
                let tex: ID3D11Texture2D = res.cast()?;
                let mut desc = D3D11_TEXTURE2D_DESC::default();
                tex.GetDesc(&mut desc);

                // Collect dirty rects (in output-local coordinates) for scroll stabilization.
                let mut dirty_rects = Vec::new();
                if frame_info.TotalMetadataBufferSize > 0 {
                    let needed = frame_info.TotalMetadataBufferSize as usize;
                    if self.dirty_buf.len() < needed {
                        self.dirty_buf.resize(needed, 0);
                    }
                    let mut dirty_bytes = 0u32;
                    if self
                        .duplication
                        .GetFrameDirtyRects(
                            self.dirty_buf.len() as u32,
                            self.dirty_buf.as_mut_ptr() as *mut RECT,
                            &mut dirty_bytes,
                        )
                        .is_ok()
                    {
                        let count = (dirty_bytes as usize) / size_of::<RECT>();
                        let rects =
                            slice::from_raw_parts(self.dirty_buf.as_ptr() as *const RECT, count);
                        for r in rects {
                            dirty_rects.push(RectI32::new(r.left, r.top, r.right, r.bottom));
                        }
                    }
                }

                // Determine GPU subresource crop box (clamped to texture dimensions).
                let (copy_x, copy_y, copy_w, copy_h) = if let Some(crop) = local_crop {
                    let c = crop.normalized();
                    let x0 = (c.left.max(0) as u32).min(desc.Width);
                    let y0 = (c.top.max(0) as u32).min(desc.Height);
                    let x1 = (c.right.max(0) as u32).min(desc.Width);
                    let y1 = (c.bottom.max(0) as u32).min(desc.Height);
                    (x0, y0, x1.saturating_sub(x0).max(1), y1.saturating_sub(y0).max(1))
                } else {
                    (0, 0, desc.Width, desc.Height)
                };

                let staging = self.ensure_staging(copy_w, copy_h, desc.Format)?.clone();

                let src_box = D3D11_BOX {
                    left: copy_x,
                    top: copy_y,
                    front: 0,
                    right: copy_x + copy_w,
                    bottom: copy_y + copy_h,
                    back: 1,
                };
                self.context
                    .CopySubresourceRegion(&staging, 0, 0, 0, 0, &tex, 0, Some(&src_box));

                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                self.context
                    .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                    .context("ID3D11DeviceContext::Map staging texture failed")?;

                let row_pitch = mapped.RowPitch as usize;
                let total_bytes = row_pitch * (copy_h as usize);
                let src_bytes = slice::from_raw_parts(mapped.pData as *const u8, total_bytes);

                let (rgba, hdr_tonemapped) = match desc.Format {
                    DXGI_FORMAT_B8G8R8A8_UNORM => {
                        let rgba = convert_bgra8_to_rgba8(src_bytes, row_pitch, copy_w, copy_h);
                        (rgba, false)
                    }
                    DXGI_FORMAT_R16G16B16A16_FLOAT => {
                        let rgba = convert_f16_scrgb_to_rgba8(
                            src_bytes,
                            row_pitch,
                            copy_w,
                            copy_h,
                            self.info.sdr_white_level_nits,
                        );
                        (rgba, true)
                    }
                    DXGI_FORMAT_R10G10B10A2_UNORM => {
                        let rgba = convert_r10g10b10a2_to_rgba8(
                            src_bytes,
                            row_pitch,
                            copy_w,
                            copy_h,
                            self.info.is_hdr,
                            self.info.sdr_white_level_nits,
                        );
                        (rgba, self.info.is_hdr)
                    }
                    other => {
                        self.context.Unmap(&staging, 0);
                        return Err(anyhow!("Unsupported DXGI scanout format: {:?}", other));
                    }
                };

                self.context.Unmap(&staging, 0);

                let img = CapturedImage {
                    width: copy_w,
                    height: copy_h,
                    rgba,
                    origin_x: self.info.rect.left + copy_x as i32,
                    origin_y: self.info.rect.top + copy_y as i32,
                    hdr_tonemapped,
                };
                let has_present =
                    frame_info.LastPresentTime != 0 || frame_info.AccumulatedFrames > 0;

                Ok((img, dirty_rects, has_present))
            })();

            let _ = self.duplication.ReleaseFrame();
            read_result.map(Some)
        }
    }
}

fn convert_bgra8_to_rgba8(src: &[u8], src_pitch: usize, width: u32, height: u32) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    let mut dst = vec![0u8; w * h * 4];
    dst.par_chunks_mut(w * 4)
        .enumerate()
        .for_each(|(y, dst_row)| {
            let src_row = &src[y * src_pitch..];
            for x in 0..w {
                let s = x * 4;
                dst_row[s] = src_row[s + 2];
                dst_row[s + 1] = src_row[s + 1];
                dst_row[s + 2] = src_row[s];
                dst_row[s + 3] = 255;
            }
        });
    dst
}

struct RegionStreamEntry {
    duplicator: OutputDuplicator,
    local_crop: RectI32,
    world_crop: RectI32,
    dst_offset_x: i32,
    dst_offset_y: i32,
    last_piece: Option<CapturedImage>,
}

struct DxgiRegionStream {
    region: RectI32,
    entries: Vec<RegionStreamEntry>,
}

impl DxgiRegionStream {
    fn compose_current(&self) -> Result<CapturedImage> {
        let mut canvas = CapturedImage::new_blank(
            self.region.width() as u32,
            self.region.height() as u32,
            self.region.left,
            self.region.top,
        );
        for e in &self.entries {
            if let Some(piece) = &e.last_piece {
                canvas.blit_at(piece, e.dst_offset_x, e.dst_offset_y);
            }
        }
        Ok(canvas)
    }
}

impl CaptureStream for DxgiRegionStream {
    fn next_frame(&mut self, timeout_ms: u32) -> Result<StreamFrame> {
        let mut any_updated = false;
        let mut all_dirty = Vec::new();
        let per_entry_timeout = (timeout_ms / (self.entries.len() as u32).max(1)).max(1);

        for entry in &mut self.entries {
            if let Some((piece, dirty, has_present)) = entry
                .duplicator
                .acquire_frame(per_entry_timeout, Some(entry.local_crop))?
            {
                if !has_present {
                    continue;
                }
                // Keep only dirty rects intersecting our cropped region, translated to region-local coords.
                for d in dirty {
                    if let Some(hit) = d.intersect(entry.local_crop) {
                        all_dirty.push(RectI32::new(
                            hit.left - entry.local_crop.left + entry.dst_offset_x,
                            hit.top - entry.local_crop.top + entry.dst_offset_y,
                            hit.right - entry.local_crop.left + entry.dst_offset_x,
                            hit.bottom - entry.local_crop.top + entry.dst_offset_y,
                        ));
                    }
                }
                entry.last_piece = Some(piece);
                any_updated = true;
            }
        }

        if any_updated {
            // Ensure every entry has at least an initial frame on multi-monitor spans.
            for entry in &mut self.entries {
                if entry.last_piece.is_none() {
                    let piece = entry
                        .duplicator
                        .capture_single_shot(Some(entry.local_crop))
                        .ok()
                        .filter(|p| !is_all_zero_rgb(p))
                        .or_else(|| capture_gdi_region(entry.world_crop).ok());
                    if let Some(p) = piece {
                        entry.last_piece = Some(p);
                    }
                }
            }
            Ok(StreamFrame::Frame {
                image: self.compose_current()?,
                dirty_rects: all_dirty,
            })
        } else {
            Ok(StreamFrame::Timeout)
        }
    }

    fn snapshot_now(&mut self) -> Result<CapturedImage> {
        for entry in &mut self.entries {
            if let Some((piece, _, has_present)) =
                entry.duplicator.acquire_frame(16, Some(entry.local_crop))?
            {
                if has_present && !is_all_zero_rgb(&piece) {
                    entry.last_piece = Some(piece);
                    continue;
                }
            }
            if entry.last_piece.is_none() {
                let piece = match entry.duplicator.capture_single_shot(Some(entry.local_crop)) {
                    Ok(p) if !is_all_zero_rgb(&p) => p,
                    _ => capture_gdi_region(entry.world_crop)?,
                };
                entry.last_piece = Some(piece);
            }
        }
        self.compose_current()
    }
}

/// Fallback desktop region capture using Win32 GDI `BitBlt` (used automatically if DXGI Desktop
/// Duplication returns `E_ACCESSDENIED` / `DXGI_ERROR_UNSUPPORTED`, e.g., legacy mirror drivers or RDP).
fn capture_gdi_region(region: RectI32) -> Result<CapturedImage> {
    let region = region.normalized();
    let w = region.width();
    let h = region.height();
    if w <= 0 || h <= 0 {
        return Err(anyhow!("GDI capture region is empty"));
    }

    unsafe {
        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            return Err(anyhow!("GetDC(NULL) failed"));
        }
        let mem_dc = CreateCompatibleDC(screen_dc);
        if mem_dc.is_invalid() {
            let _ = ReleaseDC(None, screen_dc);
            return Err(anyhow!("CreateCompatibleDC failed"));
        }

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top-down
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
            Err(e) => {
                let _ = DeleteDC(mem_dc);
                let _ = ReleaseDC(None, screen_dc);
                return Err(e.into());
            }
        };

        let old_bmp = SelectObject(mem_dc, dib);
        let blt_res = BitBlt(mem_dc, 0, 0, w, h, screen_dc, region.left, region.top, SRCCOPY);

        let rgba = if blt_res.is_ok() && !bits.is_null() {
            let byte_len = (w as usize) * (h as usize) * 4;
            let src = slice::from_raw_parts(bits as *const u8, byte_len);
            convert_bgra8_to_rgba8(src, (w as usize) * 4, w as u32, h as u32)
        } else {
            SelectObject(mem_dc, old_bmp);
            let _ = DeleteObject(dib);
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(None, screen_dc);
            return Err(anyhow!("GDI BitBlt capture failed"));
        };

        SelectObject(mem_dc, old_bmp);
        let _ = DeleteObject(dib);
        let _ = DeleteDC(mem_dc);
        let _ = ReleaseDC(None, screen_dc);

        Ok(CapturedImage {
            width: w as u32,
            height: h as u32,
            rgba,
            origin_x: region.left,
            origin_y: region.top,
            hdr_tonemapped: false,
        })
    }
}

struct GdiRegionStream {
    region: RectI32,
    last_frame: Option<CapturedImage>,
}

impl GdiRegionStream {
    fn new(region: RectI32) -> Self {
        Self {
            region,
            last_frame: None,
        }
    }
}

impl CaptureStream for GdiRegionStream {
    fn next_frame(&mut self, timeout_ms: u32) -> Result<StreamFrame> {
        let start = std::time::Instant::now();
        let deadline = std::time::Duration::from_millis(timeout_ms as u64);
        loop {
            let cur = capture_gdi_region(self.region)?;
            let changed = match &self.last_frame {
                None => true,
                Some(prev) => prev.rgba != cur.rgba,
            };
            if changed {
                let dirty = vec![RectI32::from_xywh(
                    0,
                    0,
                    cur.width as i32,
                    cur.height as i32,
                )];
                self.last_frame = Some(cur.clone());
                return Ok(StreamFrame::Frame {
                    image: cur,
                    dirty_rects: dirty,
                });
            }
            if start.elapsed() >= deadline {
                return Ok(StreamFrame::Timeout);
            }
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
    }

    fn snapshot_now(&mut self) -> Result<CapturedImage> {
        let cur = capture_gdi_region(self.region)?;
        self.last_frame = Some(cur.clone());
        Ok(cur)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_zero_rgb_detector_distinguishes_blank_and_populated_frames() {
        let mut blank = CapturedImage::new_blank(16, 16, 0, 0);
        // Alpha=255 with RGB=(0,0,0) is still all-zero RGB (unpopulated DXGI texture).
        for px in blank.rgba.chunks_exact_mut(4) {
            px[3] = 255;
        }
        assert!(is_all_zero_rgb(&blank));

        blank.set_pixel(10, 10, [0, 1, 0, 255]);
        assert!(!is_all_zero_rgb(&blank));
    }
}
