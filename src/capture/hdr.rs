use half::f16;
use rayon::prelude::*;

/// Encode linear [0.0, 1.0] channel to sRGB [0..255].
#[inline]
pub fn linear_to_srgb_u8(v: f32) -> u8 {
    let c = v.clamp(0.0, 1.0);
    let srgb = if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (srgb * 255.0 + 0.5).clamp(0.0, 255.0) as u8
}

/// Highlight-preserving Reinhard shoulder tone mapper.
///
/// For SDR content (linear luminance in 0..=1 after dividing by the Windows SDR white level),
/// standard UI colors stay faithful; HDR highlights above the shoulder (`> 0.85`) smoothly
/// compress toward `1.0` instead of hard-clipping, while keeping `#FFFFFF` white accurate
/// when the frame is purely SDR.
#[inline]
pub fn tonemap_hdr_rgb(r: f32, g: f32, b: f32, has_hdr_highlights: bool) -> (f32, f32, f32) {
    let r = r.max(0.0);
    let g = g.max(0.0);
    let b = b.max(0.0);

    if !has_hdr_highlights {
        return (r.min(1.0), g.min(1.0), b.min(1.0));
    }

    // Preserve chromaticity by tone-mapping luminance with a smooth shoulder starting at `k`.
    let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    if luma <= 1e-6 {
        return (0.0, 0.0, 0.0);
    }

    let k = 0.85_f32;
    let mapped_luma = if luma <= k {
        luma
    } else {
        let excess = luma - k;
        let head = 1.0 - k; // 0.15
        k + (head * excess) / (head + excess)
    };

    let scale = mapped_luma / luma;
    (
        (r * scale).clamp(0.0, 1.0),
        (g * scale).clamp(0.0, 1.0),
        (b * scale).clamp(0.0, 1.0),
    )
}

/// ST.2084 PQ EOTF: converts normalized PQ signal `[0, 1]` to linear light in nits `[0, 10000]`.
#[inline]
pub fn pq_eotf_nits(v: f32) -> f32 {
    const M1: f32 = 2610.0 / 16384.0;
    const M2: f32 = (2523.0 / 4096.0) * 128.0;
    const C1: f32 = 3424.0 / 4096.0;
    const C2: f32 = (2413.0 / 4096.0) * 32.0;
    const C3: f32 = (2392.0 / 4096.0) * 32.0;

    let v = v.clamp(0.0, 1.0);
    if v <= 0.0 {
        return 0.0;
    }
    let vp = v.powf(1.0 / M2);
    let num = (vp - C1).max(0.0);
    let den = (C2 - C3 * vp).max(1e-6);
    (num / den).powf(1.0 / M1) * 10_000.0
}

/// Convert linear BT.2020 RGB to linear BT.709 (sRGB primaries).
#[inline]
pub fn bt2020_to_bt709(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let r709 = 1.660_491 * r - 0.587_641 * g - 0.072_850 * b;
    let g709 = -0.124_550 * r + 1.132_900 * g - 0.008_349 * b;
    let b709 = -0.018_151 * r - 0.100_579 * g + 1.118_730 * b;
    (r709.max(0.0), g709.max(0.0), b709.max(0.0))
}

/// Convert `DXGI_FORMAT_R16G16B16A16_FLOAT` (scRGB linear, 8 bytes/pixel) to RGBA8 sRGB.
///
/// In Windows DWM HDR composition, `1.0` equals 80 nits, and SDR content is scaled by
/// `sdr_white_level_nits / 80.0`.
pub fn convert_f16_scrgb_to_rgba8(
    src: &[u8],
    src_pitch: usize,
    width: u32,
    height: u32,
    sdr_white_level_nits: f32,
) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    let sdr_scale = (sdr_white_level_nits / 80.0).max(1.0);
    let inv_scale = 1.0 / sdr_scale;

    // Quick strided scan to see if the frame actually contains HDR highlights above SDR white.
    let mut peak = 0.0_f32;
    let step_y = (h / 64).max(1);
    let step_x = (w / 64).max(1);
    for y in (0..h).step_by(step_y) {
        let row = &src[y * src_pitch..];
        for x in (0..w).step_by(step_x) {
            let off = x * 8;
            let r = f16::from_le_bytes([row[off], row[off + 1]]).to_f32() * inv_scale;
            let g = f16::from_le_bytes([row[off + 2], row[off + 3]]).to_f32() * inv_scale;
            let b = f16::from_le_bytes([row[off + 4], row[off + 5]]).to_f32() * inv_scale;
            peak = peak.max(r).max(g).max(b);
        }
    }
    let has_hdr_highlights = peak > 1.05;

    let mut dst = vec![0u8; w * h * 4];
    dst.par_chunks_mut(w * 4)
        .enumerate()
        .for_each(|(y, dst_row)| {
            let src_row = &src[y * src_pitch..];
            for x in 0..w {
                let s = x * 8;
                let r = f16::from_le_bytes([src_row[s], src_row[s + 1]]).to_f32() * inv_scale;
                let g = f16::from_le_bytes([src_row[s + 2], src_row[s + 3]]).to_f32() * inv_scale;
                let b = f16::from_le_bytes([src_row[s + 4], src_row[s + 5]]).to_f32() * inv_scale;

                let (tr, tg, tb) = tonemap_hdr_rgb(r, g, b, has_hdr_highlights);
                let d = x * 4;
                dst_row[d] = linear_to_srgb_u8(tr);
                dst_row[d + 1] = linear_to_srgb_u8(tg);
                dst_row[d + 2] = linear_to_srgb_u8(tb);
                dst_row[d + 3] = 255;
            }
        });

    dst
}

/// Convert `DXGI_FORMAT_R10G10B10A2_UNORM` (HDR10 PQ BT.2020 or 10-bit SDR) to RGBA8 sRGB.
pub fn convert_r10g10b10a2_to_rgba8(
    src: &[u8],
    src_pitch: usize,
    width: u32,
    height: u32,
    is_hdr10_pq: bool,
    sdr_white_level_nits: f32,
) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    let white_nits = sdr_white_level_nits.max(80.0);

    let mut dst = vec![0u8; w * h * 4];
    dst.par_chunks_mut(w * 4)
        .enumerate()
        .for_each(|(y, dst_row)| {
            let src_row = &src[y * src_pitch..];
            for x in 0..w {
                let s = x * 4;
                let word = u32::from_le_bytes([
                    src_row[s],
                    src_row[s + 1],
                    src_row[s + 2],
                    src_row[s + 3],
                ]);
                let r10 = (word & 0x3FF) as f32 / 1023.0;
                let g10 = ((word >> 10) & 0x3FF) as f32 / 1023.0;
                let b10 = ((word >> 20) & 0x3FF) as f32 / 1023.0;

                let d = x * 4;
                if is_hdr10_pq {
                    let rn = pq_eotf_nits(r10) / white_nits;
                    let gn = pq_eotf_nits(g10) / white_nits;
                    let bn = pq_eotf_nits(b10) / white_nits;
                    let (r709, g709, b709) = bt2020_to_bt709(rn, gn, bn);
                    let (tr, tg, tb) = tonemap_hdr_rgb(r709, g709, b709, true);
                    dst_row[d] = linear_to_srgb_u8(tr);
                    dst_row[d + 1] = linear_to_srgb_u8(tg);
                    dst_row[d + 2] = linear_to_srgb_u8(tb);
                } else {
                    dst_row[d] = (r10 * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                    dst_row[d + 1] = (g10 * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                    dst_row[d + 2] = (b10 * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                }
                dst_row[d + 3] = 255;
            }
        });

    dst
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sdr_white_in_scrgb_maps_to_pure_white() {
        // Suppose Windows SDR slider is 240 nits => SDR white in scRGB is 3.0.
        let val = f16::from_f32(3.0).to_le_bytes();
        let one = f16::from_f32(1.0).to_le_bytes();
        let px = [
            val[0], val[1], val[0], val[1], val[0], val[1], one[0], one[1],
        ];
        let rgba = convert_f16_scrgb_to_rgba8(&px, 8, 1, 1, 240.0);
        assert_eq!(rgba, vec![255, 255, 255, 255]);
    }

    #[test]
    fn hdr_highlights_compress_monotonically_without_clipping() {
        let (r1, _, _) = tonemap_hdr_rgb(1.0, 1.0, 1.0, true);
        let (r2, _, _) = tonemap_hdr_rgb(4.0, 4.0, 4.0, true);
        let (r3, _, _) = tonemap_hdr_rgb(12.0, 12.0, 12.0, true);
        assert!(r1 < r2 && r2 < r3 && r3 < 1.0);
    }

    #[test]
    fn pq_eotf_boundaries() {
        assert!((pq_eotf_nits(0.0) - 0.0).abs() < 1e-4);
        assert!((pq_eotf_nits(1.0) - 10_000.0).abs() < 1.0);
    }
}
