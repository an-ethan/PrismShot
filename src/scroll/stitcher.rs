use anyhow::{anyhow, Result};

use crate::types::CapturedImage;

/// Configuration for the vertical scrolling stitcher.
#[derive(Debug, Clone)]
pub struct StitchConfig {
    /// Maximum stitched output height in pixels (memory safety guard).
    pub max_height: u32,
    /// Right-edge margin (px) ignored during matching so scrollbars don't confuse alignment.
    pub scrollbar_margin_px: u32,
    /// Maximum acceptable trimmed mean absolute difference (0..255) to accept an overlap match.
    pub max_match_mad: f32,
}

impl Default for StitchConfig {
    fn default() -> Self {
        Self {
            max_height: 50_000,
            scrollbar_margin_px: 26,
            max_match_mad: 16.0,
        }
    }
}

/// Outcome of feeding a new frame into [`VerticalStitcher`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum StitchOutcome {
    /// First frame recorded; waiting for scrolled frames.
    InitialFrame,
    /// Successfully aligned and appended `delta_y` new rows.
    Appended {
        delta_y: u32,
        total_height: u32,
        confidence: f32,
    },
    /// Frame was virtually identical to the previous frame (no scroll movement).
    NoMovement,
    /// Could not find a reliable vertical overlap (e.g., scrolled past 100% of viewport height).
    NoOverlap,
    /// Reached `max_height` limit.
    MaxHeightReached,
}

/// Result of estimating vertical scroll offset between two consecutive frames.
#[derive(Debug, Clone, Copy)]
pub struct ShiftEstimate {
    pub delta_y: u32,
    pub mad: f32,
    pub confidence: f32,
    pub is_duplicate: bool,
}

/// Pure-pixel vertical scrolling image stitcher with automatic sticky header/footer detection.
pub struct VerticalStitcher {
    config: StitchConfig,
    width: u32,
    frame_height: u32,
    origin_x: i32,
    origin_y: i32,
    hdr_tonemapped: bool,

    first_frame: Option<CapturedImage>,
    last_frame: Option<CapturedImage>,

    /// Committed body RGBA pixels (includes top sticky header from frame 0, excludes bottom sticky footer until finalize).
    body_rgba: Vec<u8>,
    body_height: u32,

    /// Detected sticky header/footer heights (pixels).
    top_static: u32,
    bottom_static: u32,
    /// Detected static left/right sidebar widths (pixels) excluded from matching only.
    left_static: u32,
    right_static: u32,
    static_locked: bool,
    frame_count: usize,
}

impl VerticalStitcher {
    pub fn new(config: StitchConfig) -> Self {
        Self {
            config,
            width: 0,
            frame_height: 0,
            origin_x: 0,
            origin_y: 0,
            hdr_tonemapped: false,
            first_frame: None,
            last_frame: None,
            body_rgba: Vec::new(),
            body_height: 0,
            top_static: 0,
            bottom_static: 0,
            left_static: 0,
            right_static: 0,
            static_locked: false,
            frame_count: 0,
        }
    }

    pub fn current_height(&self) -> u32 {
        if self.body_height == 0 {
            self.frame_height
        } else {
            self.body_height + self.bottom_static
        }
    }

    pub fn frame_count(&self) -> usize {
        self.frame_count
    }

    #[allow(dead_code)]
    pub fn sticky_bands(&self) -> (u32, u32) {
        (self.top_static, self.bottom_static)
    }

    #[allow(dead_code)]
    pub fn static_sidebars(&self) -> (u32, u32) {
        (self.left_static, self.right_static)
    }

    pub fn push_frame_result_extent(&self) -> u32 {
        self.current_height()
    }

    /// Feed a newly captured viewport frame into the stitcher.
    pub fn push_frame(&mut self, frame: CapturedImage) -> Result<StitchOutcome> {
        if frame.width == 0 || frame.height == 0 {
            return Err(anyhow!("Cannot stitch empty frame"));
        }

        if self.first_frame.is_none() {
            self.width = frame.width;
            self.frame_height = frame.height;
            self.origin_x = frame.origin_x;
            self.origin_y = frame.origin_y;
            self.hdr_tonemapped = frame.hdr_tonemapped;
            self.first_frame = Some(frame.clone());
            self.last_frame = Some(frame);
            self.frame_count = 1;
            return Ok(StitchOutcome::InitialFrame);
        }

        if frame.width != self.width || frame.height != self.frame_height {
            return Err(anyhow!(
                "Frame dimensions changed during scroll ({}x{} -> {}x{})",
                self.width,
                self.frame_height,
                frame.width,
                frame.height
            ));
        }

        self.hdr_tonemapped |= frame.hdr_tonemapped;

        let prev = self.last_frame.as_ref().unwrap();
        let (base_x0, base_x1) = self.base_x_range();

        // Check quick whole-viewport duplicate first.
        if mean_region_diff(prev, &frame, 0, self.frame_height, base_x0, base_x1) < 1.2 {
            return Ok(StitchOutcome::NoMovement);
        }

        // Detect or refine static left/right sidebars (e.g. Slack/Notion/VS Code nav panels)
        // so they don't skew vertical shift matching while remaining visually intact in output.
        let (pair_left, pair_right) = detect_static_sidebars(prev, &frame, base_x0, base_x1);
        if !self.static_locked {
            self.left_static = pair_left;
            self.right_static = pair_right;
        } else {
            self.left_static = self.left_static.min(pair_left);
            self.right_static = self.right_static.min(pair_right);
        }
        let (x_start, x_end) = self.active_x_range();

        // Detect or refine sticky header / footer bands on real scroll transitions.
        let (pair_top, pair_bottom) = detect_sticky_bands(prev, &frame, x_start, x_end);
        if !self.static_locked {
            self.top_static = pair_top;
            self.bottom_static = pair_bottom;
        } else {
            // If a previously suspected sticky band actually changed on a later scroll, shrink it.
            self.top_static = self.top_static.min(pair_top);
            if pair_bottom < self.bottom_static {
                // Commit the newly non-sticky rows from previous frame so nothing is lost.
                let diff_b = self.bottom_static - pair_bottom;
                let prev_start = self.frame_height - self.bottom_static;
                append_rows(&mut self.body_rgba, prev, prev_start, prev_start + diff_b);
                self.body_height += diff_b;
                self.bottom_static = pair_bottom;
            }
        }

        let estimate = find_vertical_shift(
            prev,
            &frame,
            self.top_static,
            self.bottom_static,
            x_start,
            x_end,
            self.config.max_match_mad,
        );

        if estimate.is_duplicate {
            return Ok(StitchOutcome::NoMovement);
        }

        if estimate.delta_y == 0 || estimate.mad > self.config.max_match_mad {
            return Ok(StitchOutcome::NoOverlap);
        }

        // Commit Frame 0's body on the first accepted scroll (excluding sticky footer).
        if !self.static_locked {
            let f0 = self.first_frame.as_ref().unwrap();
            let init_rows = self.frame_height.saturating_sub(self.bottom_static);
            self.body_rgba.clear();
            append_rows(&mut self.body_rgba, f0, 0, init_rows);
            self.body_height = init_rows;
            self.static_locked = true;
        }

        let remaining_cap = self
            .config
            .max_height
            .saturating_sub(self.body_height + self.bottom_static);
        if remaining_cap == 0 {
            return Ok(StitchOutcome::MaxHeightReached);
        }

        let delta_y = estimate.delta_y.min(remaining_cap);
        let active_bottom = self.frame_height - self.bottom_static;
        let active_h = active_bottom.saturating_sub(self.top_static);

        // Use mid-overlap optimal seam cut + subtle 3px feathering when we have sufficient overlap
        // and delta_y was not truncated by max_height, eliminating edge shadow/gradient seams.
        if delta_y == estimate.delta_y && active_h > delta_y + 16 && self.body_height >= active_h - delta_y {
            let ov = active_h - delta_y;
            stitch_with_optimal_seam(
                &mut self.body_rgba,
                &mut self.body_height,
                self.width,
                &frame,
                self.top_static,
                active_bottom,
                ov,
                x_start,
                x_end,
            );
        } else {
            let strip_start = active_bottom.saturating_sub(delta_y);
            append_rows(&mut self.body_rgba, &frame, strip_start, active_bottom);
            self.body_height += active_bottom - strip_start;
        }
        self.frame_count += 1;
        self.last_frame = Some(frame);

        if self.body_height + self.bottom_static >= self.config.max_height {
            return Ok(StitchOutcome::MaxHeightReached);
        }

        Ok(StitchOutcome::Appended {
            delta_y,
            total_height: self.current_height(),
            confidence: estimate.confidence,
        })
    }

    /// Finalize stitching and return the assembled tall [`CapturedImage`].
    pub fn finalize(self) -> Result<CapturedImage> {
        let Some(first) = self.first_frame else {
            return Err(anyhow!("No frames were captured"));
        };

        if !self.static_locked {
            // Only one unique frame was captured.
            return Ok(first);
        }

        let mut final_rgba = self.body_rgba;
        let mut total_h = self.body_height;

        if self.bottom_static > 0 {
            if let Some(last) = self.last_frame {
                let start = self.frame_height.saturating_sub(self.bottom_static);
                append_rows(&mut final_rgba, &last, start, self.frame_height);
                total_h += self.frame_height - start;
            }
        }

        Ok(CapturedImage {
            width: self.width,
            height: total_h,
            rgba: final_rgba,
            origin_x: self.origin_x,
            origin_y: self.origin_y,
            hdr_tonemapped: self.hdr_tonemapped,
        })
    }

    fn base_x_range(&self) -> (u32, u32) {
        let w = self.width;
        if w < 100 {
            (0, w)
        } else {
            let right_margin = self.config.scrollbar_margin_px.min(w / 8);
            let left_margin = 2u32.min(w / 16);
            (left_margin, w - right_margin)
        }
    }

    fn active_x_range(&self) -> (u32, u32) {
        let (bx0, bx1) = self.base_x_range();
        let x0 = bx0.max(self.left_static);
        let x1 = bx1.min(self.width.saturating_sub(self.right_static));
        if x1 > x0 + 64 {
            (x0, x1)
        } else {
            (bx0, bx1)
        }
    }
}

/// Find optimal horizontal seam inside overlap `[0..ov)` and blend smoothly if residual diff > 2.5.
#[allow(clippy::too_many_arguments)]
fn stitch_with_optimal_seam(
    body_rgba: &mut Vec<u8>,
    body_height: &mut u32,
    width: u32,
    curr: &CapturedImage,
    top_static: u32,
    active_bottom: u32,
    ov: u32,
    x0: u32,
    x1: u32,
) {
    let stride = (width as usize) * 4;
    let body_ov_start = (*body_height - ov) as usize;
    let k_center = ov / 2;
    let lo = k_center.saturating_sub(24).max(4);
    let hi = (k_center + 24).min(ov.saturating_sub(4));

    let mut best_k = k_center;
    let mut best_diff = f32::MAX;
    let step_x = ((x1.saturating_sub(x0)) / 128).max(1) as usize;

    for k in lo..=hi {
        let by = body_ov_start + k as usize;
        let cy = (top_static + k) as usize;
        let b_off = by * stride;
        let c_off = cy * stride;
        let mut sum: u64 = 0;
        let mut cnt: u64 = 0;
        let mut x = x0 as usize;
        while x < x1 as usize {
            let bi = b_off + x * 4;
            let ci = c_off + x * 4;
            sum += (body_rgba[bi] as i32 - curr.rgba[ci] as i32).unsigned_abs() as u64;
            sum += (body_rgba[bi + 1] as i32 - curr.rgba[ci + 1] as i32).unsigned_abs() as u64;
            sum += (body_rgba[bi + 2] as i32 - curr.rgba[ci + 2] as i32).unsigned_abs() as u64;
            cnt += 3;
            x += step_x;
        }
        let diff = if cnt == 0 { 255.0 } else { sum as f32 / cnt as f32 };
        if diff < best_diff {
            best_diff = diff;
            best_k = k;
        }
    }

    // Snapshot the 3 feather rows from body_rgba around best_k before truncating, if needed.
    let do_feather = best_diff > 2.5 && best_k >= 1 && best_k + 1 < ov;
    let saved_prev_rows: Option<Vec<u8>> = if do_feather {
        let r0 = (body_ov_start + best_k as usize - 1) * stride;
        let r3 = (body_ov_start + best_k as usize + 2) * stride;
        Some(body_rgba[r0..r3].to_vec())
    } else {
        None
    };

    // Rewind body_rgba to the seam row and append curr from (top_static + best_k) to active_bottom.
    let new_prefix_h = body_ov_start + best_k as usize;
    body_rgba.truncate(new_prefix_h * stride);
    let curr_start = top_static + best_k;
    append_rows(body_rgba, curr, curr_start, active_bottom);
    *body_height = (new_prefix_h as u32) + (active_bottom - curr_start);

    // Subtle 3px linear feathering across seam when frames have minor lighting/shadow differences.
    if let Some(prev3) = saved_prev_rows {
        let weights = [0.75f32, 0.50, 0.25]; // weight of previous frame
        for (ri, &w_prev) in weights.iter().enumerate() {
            let w_curr = 1.0 - w_prev;
            let dst_row = (body_ov_start + best_k as usize - 1 + ri) * stride;
            let curr_row = ((top_static + best_k - 1) as usize + ri) * stride;
            let prev_row = ri * stride;
            for b in 0..stride {
                if (b & 3) == 3 {
                    body_rgba[dst_row + b] = 255;
                } else {
                    let v = prev3[prev_row + b] as f32 * w_prev
                        + curr.rgba[curr_row + b] as f32 * w_curr;
                    body_rgba[dst_row + b] = v.round().clamp(0.0, 255.0) as u8;
                }
            }
        }
    }
}

/// Detect static left/right navigation sidebars (e.g. Slack, Notion, Discord, VS Code, Explorer).
fn detect_static_sidebars(
    prev: &CapturedImage,
    curr: &CapturedImage,
    base_x0: u32,
    base_x1: u32,
) -> (u32, u32) {
    let w = prev.width;
    let h = prev.height;
    if w < 220 || h < 120 || base_x1 <= base_x0 + 140 {
        return (0, 0);
    }

    let y0 = (h * 15) / 100;
    let y1 = (h * 85) / 100;
    let max_left = (w * 42 / 100).min(base_x1.saturating_sub(100));
    let max_right = (w * 35 / 100).min(w.saturating_sub(base_x0 + 100));

    let col_diff = |x: u32| -> f32 {
        let stride = (w as usize) * 4;
        let step_y = ((y1 - y0) / 64).max(1) as usize;
        let mut sum: u64 = 0;
        let mut cnt: u64 = 0;
        let mut y = y0 as usize;
        while y < y1 as usize {
            let i = y * stride + (x as usize) * 4;
            sum += (prev.rgba[i] as i32 - curr.rgba[i] as i32).unsigned_abs() as u64;
            sum += (prev.rgba[i + 1] as i32 - curr.rgba[i + 1] as i32).unsigned_abs() as u64;
            sum += (prev.rgba[i + 2] as i32 - curr.rgba[i + 2] as i32).unsigned_abs() as u64;
            cnt += 3;
            y += step_y;
        }
        if cnt == 0 {
            0.0
        } else {
            sum as f32 / cnt as f32
        }
    };

    let mut left_run = base_x0;
    for x in base_x0..max_left {
        if col_diff(x) <= 2.5 {
            left_run = x + 1;
        } else {
            break;
        }
    }
    let left_static = if left_run >= base_x0 + 28 { left_run } else { 0 };

    let mut right_run = 0u32;
    let start_rx = base_x1.saturating_sub(1);
    for k in 0..max_right {
        if start_rx < k {
            break;
        }
        let x = start_rx - k;
        if x <= left_static + 96 {
            break;
        }
        if col_diff(x) <= 2.5 {
            right_run = w - x;
        } else {
            break;
        }
    }
    let right_static = if right_run >= (w - base_x1) + 28 {
        right_run
    } else {
        0
    };

    let remaining = w.saturating_sub(left_static + right_static);
    if remaining < (w * 30 / 100).max(96) {
        (0, 0)
    } else {
        (left_static, right_static)
    }
}

fn append_rows(dst: &mut Vec<u8>, src: &CapturedImage, y_start: u32, y_end: u32) {
    if y_end <= y_start {
        return;
    }
    let stride = (src.width as usize) * 4;
    let byte_start = (y_start as usize) * stride;
    let byte_end = (y_end as usize) * stride;
    dst.extend_from_slice(&src.rgba[byte_start..byte_end]);
}

/// Mean absolute per-channel difference (0..255) over `[y0..y1, x0..x1]`.
pub fn mean_region_diff(
    a: &CapturedImage,
    b: &CapturedImage,
    y0: u32,
    y1: u32,
    x0: u32,
    x1: u32,
) -> f32 {
    if y1 <= y0 || x1 <= x0 {
        return 0.0;
    }
    let step_y = ((y1 - y0) / 64).max(1) as usize;
    let step_x = ((x1 - x0) / 128).max(1) as usize;
    let stride = (a.width as usize) * 4;
    let mut sum: u64 = 0;
    let mut count: u64 = 0;

    let mut y = y0 as usize;
    while y < y1 as usize {
        let row_off = y * stride;
        let mut x = x0 as usize;
        while x < x1 as usize {
            let i = row_off + x * 4;
            sum += (a.rgba[i] as i32 - b.rgba[i] as i32).unsigned_abs() as u64;
            sum += (a.rgba[i + 1] as i32 - b.rgba[i + 1] as i32).unsigned_abs() as u64;
            sum += (a.rgba[i + 2] as i32 - b.rgba[i + 2] as i32).unsigned_abs() as u64;
            count += 3;
            x += step_x;
        }
        y += step_y;
    }
    if count == 0 {
        0.0
    } else {
        sum as f32 / count as f32
    }
}

/// Measure horizontal detail/variance on a single row to distinguish real sticky UI from blank margins.
fn row_detail_energy(img: &CapturedImage, y: u32, x0: u32, x1: u32) -> f32 {
    if x1 <= x0 + 2 {
        return 0.0;
    }
    let row_off = (y as usize) * (img.width as usize) * 4;
    let step = ((x1 - x0) / 96).max(1) as usize;
    let mut diff_sum: u64 = 0;
    let mut samples: u64 = 0;
    let mut prev_luma: i32 = -1;

    let mut x = x0 as usize;
    while x < x1 as usize {
        let i = row_off + x * 4;
        let luma = (img.rgba[i] as i32 * 30
            + img.rgba[i + 1] as i32 * 59
            + img.rgba[i + 2] as i32 * 11)
            / 100;
        if prev_luma >= 0 {
            diff_sum += (luma - prev_luma).unsigned_abs() as u64;
            samples += 1;
        }
        prev_luma = luma;
        x += step;
    }
    if samples == 0 {
        0.0
    } else {
        diff_sum as f32 / samples as f32
    }
}

fn row_pair_diff(a: &CapturedImage, b: &CapturedImage, y: u32, x0: u32, x1: u32) -> f32 {
    let row_off = (y as usize) * (a.width as usize) * 4;
    let step = ((x1 - x0) / 128).max(1) as usize;
    let mut sum: u64 = 0;
    let mut count: u64 = 0;
    let mut x = x0 as usize;
    while x < x1 as usize {
        let i = row_off + x * 4;
        sum += (a.rgba[i] as i32 - b.rgba[i] as i32).unsigned_abs() as u64;
        sum += (a.rgba[i + 1] as i32 - b.rgba[i + 1] as i32).unsigned_abs() as u64;
        sum += (a.rgba[i + 2] as i32 - b.rgba[i + 2] as i32).unsigned_abs() as u64;
        count += 3;
        x += step;
    }
    if count == 0 {
        0.0
    } else {
        sum as f32 / count as f32
    }
}

/// Detect sticky header (top) and sticky footer (bottom) heights between two scrolled frames.
///
/// Only counts a static band as sticky UI when it contains actual visual structure (not just blank margin).
fn detect_sticky_bands(
    prev: &CapturedImage,
    curr: &CapturedImage,
    x0: u32,
    x1: u32,
) -> (u32, u32) {
    let h = prev.height;
    let max_top = (h * 35 / 100).min(h.saturating_sub(40));
    let max_bottom = (h * 30 / 100).min(h.saturating_sub(40));

    // Top scan
    let mut top_run = 0u32;
    let mut top_has_structure = false;
    for y in 0..max_top {
        if row_pair_diff(prev, curr, y, x0, x1) <= 2.5 {
            if row_detail_energy(prev, y, x0, x1) > 2.0 {
                top_has_structure = true;
            }
            if y > 0 && !top_has_structure {
                // Also detect horizontal separator border between adjacent static rows.
                let vdiff = row_pair_diff_vert(prev, y - 1, y, x0, x1);
                if vdiff > 4.0 {
                    top_has_structure = true;
                }
            }
            top_run = y + 1;
        } else {
            break;
        }
    }
    let top_static = if top_has_structure && top_run >= 8 {
        top_run
    } else {
        0
    };

    // Bottom scan
    let mut bot_run = 0u32;
    let mut bot_has_structure = false;
    for k in 0..max_bottom {
        let y = h - 1 - k;
        if row_pair_diff(prev, curr, y, x0, x1) <= 2.5 {
            if row_detail_energy(prev, y, x0, x1) > 2.0 {
                bot_has_structure = true;
            }
            if k > 0 && !bot_has_structure {
                let vdiff = row_pair_diff_vert(prev, y, y + 1, x0, x1);
                if vdiff > 4.0 {
                    bot_has_structure = true;
                }
            }
            bot_run = k + 1;
        } else {
            break;
        }
    }
    let bottom_static = if bot_has_structure && bot_run >= 8 {
        bot_run
    } else {
        0
    };

    if top_static + bottom_static + 48 >= h {
        (0, 0)
    } else {
        (top_static, bottom_static)
    }
}

fn row_pair_diff_vert(img: &CapturedImage, y_a: u32, y_b: u32, x0: u32, x1: u32) -> f32 {
    let stride = (img.width as usize) * 4;
    let off_a = (y_a as usize) * stride;
    let off_b = (y_b as usize) * stride;
    let step = ((x1 - x0) / 64).max(1) as usize;
    let mut sum: u64 = 0;
    let mut count: u64 = 0;
    let mut x = x0 as usize;
    while x < x1 as usize {
        let ia = off_a + x * 4;
        let ib = off_b + x * 4;
        sum += (img.rgba[ia] as i32 - img.rgba[ib] as i32).unsigned_abs() as u64;
        sum += (img.rgba[ia + 1] as i32 - img.rgba[ib + 1] as i32).unsigned_abs() as u64;
        sum += (img.rgba[ia + 2] as i32 - img.rgba[ib + 2] as i32).unsigned_abs() as u64;
        count += 3;
        x += step;
    }
    if count == 0 {
        0.0
    } else {
        sum as f32 / count as f32
    }
}

const SIG_BUCKETS: usize = 16;

/// Compute compact 16-bucket RGB signature per row in `[y0..y1)`.
fn compute_row_signatures(
    img: &CapturedImage,
    y0: u32,
    y1: u32,
    x0: u32,
    x1: u32,
) -> Vec<[u8; SIG_BUCKETS * 3]> {
    let rows = (y1 - y0) as usize;
    let span = (x1 - x0).max(1) as usize;
    let stride = (img.width as usize) * 4;
    let mut sigs = vec![[0u8; SIG_BUCKETS * 3]; rows];

    for r in 0..rows {
        let row_off = ((y0 as usize) + r) * stride;
        let sig = &mut sigs[r];
        for b in 0..SIG_BUCKETS {
            let bx0 = x0 as usize + (b * span) / SIG_BUCKETS;
            let bx1 = (x0 as usize + ((b + 1) * span) / SIG_BUCKETS).max(bx0 + 1);
            let step = ((bx1 - bx0) / 8).max(1);
            let mut sr: u32 = 0;
            let mut sg: u32 = 0;
            let mut sb: u32 = 0;
            let mut cnt: u32 = 0;
            let mut x = bx0;
            while x < bx1 {
                let i = row_off + x * 4;
                sr += img.rgba[i] as u32;
                sg += img.rgba[i + 1] as u32;
                sb += img.rgba[i + 2] as u32;
                cnt += 1;
                x += step;
            }
            if cnt > 0 {
                sig[b * 3] = (sr / cnt) as u8;
                sig[b * 3 + 1] = (sg / cnt) as u8;
                sig[b * 3 + 2] = (sb / cnt) as u8;
            }
        }
    }
    sigs
}

/// Two-stage coarse-to-fine vertical shift estimator.
///
/// Finds `delta_y > 0` such that `prev[top_static + delta_y .. H - bottom_static]`
/// matches `curr[top_static .. H - bottom_static - delta_y]`.
pub fn find_vertical_shift(
    prev: &CapturedImage,
    curr: &CapturedImage,
    top_static: u32,
    bottom_static: u32,
    x0: u32,
    x1: u32,
    max_allowed_mad: f32,
) -> ShiftEstimate {
    let y0 = top_static;
    let y1 = prev.height.saturating_sub(bottom_static);
    if y1 <= y0 + 24 {
        return ShiftEstimate {
            delta_y: 0,
            mad: 255.0,
            confidence: 0.0,
            is_duplicate: true,
        };
    }

    let active_h = (y1 - y0) as usize;

    // Check active region duplicate first.
    if mean_region_diff(prev, curr, y0, y1, x0, x1) < 1.2 {
        return ShiftEstimate {
            delta_y: 0,
            mad: 0.0,
            confidence: 1.0,
            is_duplicate: true,
        };
    }

    let sig_prev = compute_row_signatures(prev, y0, y1, x0, x1);
    let sig_curr = compute_row_signatures(curr, y0, y1, x0, x1);

    let min_overlap = (active_h / 8).clamp(20, 64);
    let max_shift = active_h.saturating_sub(min_overlap);
    if max_shift < 2 {
        return ShiftEstimate {
            delta_y: 0,
            mad: 255.0,
            confidence: 0.0,
            is_duplicate: false,
        };
    }

    // Stage 1: Coarse scan across all shifts d in [1..=max_shift] using 1D row signatures.
    let mut coarse_scores: Vec<(usize, f32)> = Vec::with_capacity(max_shift);
    for d in 1..=max_shift {
        let ov = active_h - d;
        let sample_count = ov.min(48);
        let mut sum: u32 = 0;
        let mut prev_energy: u32 = 0;

        for s in 0..sample_count {
            let k = (s * ov) / sample_count;
            let a = &sig_prev[d + k];
            let b = &sig_curr[k];
            for c in 0..(SIG_BUCKETS * 3) {
                sum += (a[c] as i32 - b[c] as i32).unsigned_abs();
            }
            if s > 0 {
                let k_prev = ((s - 1) * ov) / sample_count;
                let a0 = &sig_prev[d + k_prev];
                for c in (0..(SIG_BUCKETS * 3)).step_by(3) {
                    prev_energy += (a[c] as i32 - a0[c] as i32).unsigned_abs();
                }
            }
        }

        let mad = sum as f32 / (sample_count * SIG_BUCKETS * 3) as f32;
        // Mildly penalize matches with zero vertical texture so flat blank margins don't beat real content.
        let energy_penalty = if prev_energy < (sample_count as u32) * 4 {
            3.5
        } else {
            0.0
        };
        coarse_scores.push((d, mad + energy_penalty));
    }

    coarse_scores.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));

    // Select up to 8 well-separated coarse peaks for full-resolution verification.
    let mut candidates: Vec<usize> = Vec::new();
    for &(d, _) in &coarse_scores {
        if candidates
            .iter()
            .all(|&c| (c as isize - d as isize).abs() >= 3)
        {
            candidates.push(d);
            if candidates.len() >= 8 {
                break;
            }
        }
    }

    // Stage 2: Fine full-resolution verification using 4-strip trimmed MAD (immune to cursor/ads).
    let mut best_d = 0usize;
    let mut best_mad = f32::MAX;
    let mut second_best_mad = f32::MAX;

    for &cand in &candidates {
        let lo = cand.saturating_sub(2).max(1);
        let hi = (cand + 2).min(max_shift);
        for d in lo..=hi {
            let mad = fine_trimmed_mad(prev, curr, y0, active_h, d, x0, x1);
            if mad < best_mad {
                if (best_d as isize - d as isize).abs() >= 4 {
                    second_best_mad = best_mad;
                }
                best_mad = mad;
                best_d = d;
            } else if mad < second_best_mad && (best_d as isize - d as isize).abs() >= 4 {
                second_best_mad = mad;
            }
        }
    }

    let confidence = if best_mad > max_allowed_mad {
        0.0
    } else if second_best_mad.is_finite() && second_best_mad > 0.1 {
        ((second_best_mad - best_mad) / second_best_mad).clamp(0.1, 1.0)
    } else {
        (1.0 - best_mad / max_allowed_mad).clamp(0.1, 1.0)
    };

    ShiftEstimate {
        delta_y: best_d as u32,
        mad: best_mad,
        confidence,
        is_duplicate: false,
    }
}

/// Evaluates fine pixel MAD across 5 horizontal strips and averages the best 3 strips,
/// filtering out localized dynamic content (blinking cursor, animated widgets, floating chat bubbles).
fn fine_trimmed_mad(
    prev: &CapturedImage,
    curr: &CapturedImage,
    y0: u32,
    active_h: usize,
    d: usize,
    x0: u32,
    x1: u32,
) -> f32 {
    let ov = active_h - d;
    if ov == 0 || x1 <= x0 {
        return 255.0;
    }

    let stride = (prev.width as usize) * 4;
    let sample_rows = ov.min(96);
    let span = (x1 - x0) as usize;
    let step_x = (span / 180).max(1);
    let mut strip_err = [0.0f32; 5];

    for s_idx in 0..5 {
        let sx0 = x0 as usize + (s_idx * span) / 5;
        let sx1 = (x0 as usize + ((s_idx + 1) * span) / 5).max(sx0 + 1);
        let mut sum: u64 = 0;
        let mut cnt: u64 = 0;

        for r in 0..sample_rows {
            let k = (r * ov) / sample_rows;
            let py = (y0 as usize) + d + k;
            let cy = (y0 as usize) + k;
            let p_off = py * stride;
            let c_off = cy * stride;

            let mut x = sx0;
            while x < sx1 {
                let pi = p_off + x * 4;
                let ci = c_off + x * 4;
                sum += (prev.rgba[pi] as i32 - curr.rgba[ci] as i32).unsigned_abs() as u64;
                sum += (prev.rgba[pi + 1] as i32 - curr.rgba[ci + 1] as i32).unsigned_abs() as u64;
                sum += (prev.rgba[pi + 2] as i32 - curr.rgba[ci + 2] as i32).unsigned_abs() as u64;
                cnt += 3;
                x += step_x;
            }
        }
        strip_err[s_idx] = if cnt == 0 {
            255.0
        } else {
            sum as f32 / cnt as f32
        };
    }

    strip_err.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    (strip_err[0] + strip_err[1] + strip_err[2]) / 3.0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Generate a deterministic synthetic tall document with rich non-repeating text-like blocks.
    fn make_synthetic_doc(width: u32, height: u32) -> CapturedImage {
        let mut rgba = vec![245u8; (width * height * 4) as usize];
        for y in 0..height {
            let block = y / 28;
            let in_block = y % 28;
            // Deterministic pseudo-random bar pattern per paragraph line
            let seed = block.wrapping_mul(2654435761) ^ (y.wrapping_mul(1597334677));
            let line_len = 40 + (seed % (width.saturating_sub(80).max(1)));
            for x in 0..width {
                let idx = ((y * width + x) * 4) as usize;
                let mut r = 248u8;
                let mut g = 248u8;
                let mut b = 250u8;
                if in_block >= 6 && in_block <= 18 && x >= 24 && x < 24 + line_len {
                    let word_hash = (x / 11).wrapping_mul(31) ^ block.wrapping_mul(97);
                    if word_hash % 5 != 0 {
                        r = ((seed >> 3) & 0x7F) as u8;
                        g = ((seed >> 11) & 0x7F) as u8;
                        b = ((seed >> 19) & 0x7F) as u8;
                    }
                }
                rgba[idx] = r;
                rgba[idx + 1] = g;
                rgba[idx + 2] = b;
                rgba[idx + 3] = 255;
            }
        }
        CapturedImage::from_rgba(width, height, rgba)
    }

    fn render_viewport(
        doc: &CapturedImage,
        scroll_y: u32,
        vp_h: u32,
        sticky_top: u32,
        sticky_bot: u32,
        with_scrollbar: bool,
    ) -> CapturedImage {
        let w = doc.width;
        let mut vp = CapturedImage::new_blank(w, vp_h, 0, 0);
        let active_h = vp_h - sticky_top - sticky_bot;

        // Copy scrollable document slice into [sticky_top .. vp_h - sticky_bot)
        for y in 0..active_h {
            let src_y = (scroll_y + y).min(doc.height - 1);
            for x in 0..w {
                vp.set_pixel(x, sticky_top + y, doc.pixel(x, src_y));
            }
        }

        // Draw structured sticky header
        for y in 0..sticky_top {
            for x in 0..w {
                let px = if y == sticky_top - 1 {
                    [180, 180, 190, 255]
                } else if y >= 12 && y <= 24 && (x / 20) % 2 == 0 {
                    [235, 240, 255, 255]
                } else {
                    [32, 42, 68, 255]
                };
                vp.set_pixel(x, y, px);
            }
        }

        // Draw structured sticky footer
        for k in 0..sticky_bot {
            let y = vp_h - sticky_bot + k;
            for x in 0..w {
                let px = if k == 0 {
                    [160, 160, 170, 255]
                } else if k >= 10 && k <= 20 && x >= 30 && x < 180 {
                    [220, 225, 230, 255]
                } else {
                    [45, 48, 56, 255]
                };
                vp.set_pixel(x, y, px);
            }
        }

        // Draw moving scrollbar thumb on the right 16px
        if with_scrollbar && w > 20 {
            let thumb_y = sticky_top
                + ((scroll_y as f32 / doc.height.max(1) as f32) * (active_h as f32 - 40.0)) as u32;
            for y in sticky_top..(vp_h - sticky_bot) {
                for x in (w - 16)..w {
                    let px = if y >= thumb_y && y < thumb_y + 40 {
                        [120, 125, 135, 255]
                    } else {
                        [230, 230, 235, 255]
                    };
                    vp.set_pixel(x, y, px);
                }
            }
        }

        vp
    }

    #[test]
    fn stitches_variable_scrolls_pixel_perfectly() {
        let doc = make_synthetic_doc(400, 1600);
        let vp_h = 400;
        let offsets = [0u32, 115, 290, 480, 610, 860, 1090, 1200];

        let mut stitcher = VerticalStitcher::new(StitchConfig::default());
        for (i, &sy) in offsets.iter().enumerate() {
            let frame = render_viewport(&doc, sy, vp_h, 0, 0, true);
            let res = stitcher.push_frame(frame).unwrap();
            if i == 0 {
                assert_eq!(res, StitchOutcome::InitialFrame);
            } else {
                match res {
                    StitchOutcome::Appended { delta_y, .. } => {
                        assert_eq!(delta_y, sy - offsets[i - 1], "mismatch at step {}", i);
                    }
                    other => panic!("unexpected outcome at step {}: {:?}", i, other),
                }
            }
        }

        let stitched = stitcher.finalize().unwrap();
        assert_eq!(stitched.height, 1600);
        // Verify interior (excluding scrollbar) matches original document pixel-for-pixel
        let diff = mean_region_diff(&doc, &stitched, 0, 1600, 0, 370);
        assert!(diff < 0.01, "expected exact match, got MAD={}", diff);
    }

    #[test]
    fn handles_sticky_header_and_footer_without_duplication() {
        let doc = make_synthetic_doc(420, 1200);
        let vp_h = 460;
        let sticky_top = 60;
        let sticky_bot = 40;
        // Active viewport height = 360; doc height = 1200 -> scroll 0..840
        let offsets = [0u32, 140, 310, 520, 700, 840];

        let mut stitcher = VerticalStitcher::new(StitchConfig::default());
        for (i, &sy) in offsets.iter().enumerate() {
            let frame = render_viewport(&doc, sy, vp_h, sticky_top, sticky_bot, true);
            let res = stitcher.push_frame(frame).unwrap();
            if i > 0 {
                match res {
                    StitchOutcome::Appended { delta_y, .. } => {
                        assert_eq!(delta_y, sy - offsets[i - 1]);
                    }
                    other => panic!("step {} failed: {:?}", i, other),
                }
            }
        }

        assert_eq!(stitcher.sticky_bands(), (sticky_top, sticky_bot));
        let stitched = stitcher.finalize().unwrap();
        // Final height = 60 (header once) + 1200 (full document) + 40 (footer once) = 1300
        assert_eq!(stitched.height, sticky_top + 1200 + sticky_bot);

        // Verify document body [60..1260) matches doc [0..1200)
        let body = stitched.crop_local(0, sticky_top, 390, 1200);
        let expected_body = doc.crop_local(0, 0, 390, 1200);
        let diff = mean_region_diff(&body, &expected_body, 0, 1200, 0, 390);
        assert!(diff < 0.01, "body mismatch MAD={}", diff);
    }

    #[test]
    fn detects_duplicate_end_of_scroll_and_dynamic_widget_noise() {
        let doc = make_synthetic_doc(400, 900);
        let mut stitcher = VerticalStitcher::new(StitchConfig::default());
        let f0 = render_viewport(&doc, 0, 400, 0, 0, false);
        let mut f1 = render_viewport(&doc, 150, 400, 0, 0, false);
        // Inject a bright animated ad/cursor box on one quarter of f1
        for y in 100..180 {
            for x in 20..90 {
                f1.set_pixel(x, y, [255, 0, 180, 255]);
            }
        }
        let f1_dup = f1.clone();

        assert_eq!(stitcher.push_frame(f0).unwrap(), StitchOutcome::InitialFrame);
        match stitcher.push_frame(f1).unwrap() {
            StitchOutcome::Appended { delta_y, .. } => assert_eq!(delta_y, 150),
            other => panic!("expected Appended(150), got {:?}", other),
        }
        assert_eq!(stitcher.push_frame(f1_dup).unwrap(), StitchOutcome::NoMovement);
    }

    #[test]
    fn handles_static_left_sidebar_during_vertical_scroll() {
        let doc = make_synthetic_doc(340, 1200);
        let sidebar_w = 120u32;
        let total_w = sidebar_w + doc.width;
        let vp_h = 400u32;

        let make_frame = |scroll_y: u32| -> CapturedImage {
            let mut vp = CapturedImage::new_blank(total_w, vp_h, 0, 0);
            // Rich static left sidebar (fixed nav items)
            for y in 0..vp_h {
                for x in 0..sidebar_w {
                    let px = if x == sidebar_w - 1 {
                        [70, 76, 92, 255]
                    } else if (y / 32) % 2 == 0 && x >= 16 && x < 96 && (y % 32) >= 10 && (y % 32) <= 20 {
                        [210, 220, 240, 255]
                    } else {
                        [26, 31, 44, 255]
                    };
                    vp.set_pixel(x, y, px);
                }
            }
            // Right scrolling document pane
            for y in 0..vp_h {
                let sy = (scroll_y + y).min(doc.height - 1);
                for x in 0..doc.width {
                    vp.set_pixel(sidebar_w + x, y, doc.pixel(x, sy));
                }
            }
            vp
        };

        let mut stitcher = VerticalStitcher::new(StitchConfig::default());
        let offsets = [0u32, 140, 310, 520, 740, 800];
        for (i, &sy) in offsets.iter().enumerate() {
            let res = stitcher.push_frame(make_frame(sy)).unwrap();
            if i > 0 {
                match res {
                    StitchOutcome::Appended { delta_y, .. } => {
                        assert_eq!(delta_y, sy - offsets[i - 1], "sidebar scroll mismatch at step {}", i);
                    }
                    other => panic!("unexpected outcome at step {}: {:?}", i, other),
                }
            }
        }
        assert!(
            stitcher.static_sidebars().0 >= sidebar_w - 2,
            "expected left sidebar >= {}, got {:?}",
            sidebar_w - 2,
            stitcher.static_sidebars()
        );
        let stitched = stitcher.finalize().unwrap();
        assert_eq!(stitched.height, 1200);
        let body = stitched.crop_local(sidebar_w, 0, doc.width - 30, 1200);
        let expected = doc.crop_local(0, 0, doc.width - 30, 1200);
        assert!(mean_region_diff(&body, &expected, 0, 1200, 0, doc.width - 30) < 0.01);
    }

    #[test]
    fn optimal_seam_cut_avoids_bottom_shadow_artifact() {
        let doc = make_synthetic_doc(400, 900);
        let vp_h = 400u32;

        let make_shaded_frame = |scroll_y: u32| -> CapturedImage {
            let mut vp = render_viewport(&doc, scroll_y, vp_h, 0, 0, false);
            // Simulate a dark viewport-edge shadow on the bottom 8 rows of every captured frame
            for y in (vp_h - 8)..vp_h {
                for x in 0..vp.width {
                    let mut px = vp.pixel(x, y);
                    px[0] = (px[0] as u16 / 3) as u8;
                    px[1] = (px[1] as u16 / 3) as u8;
                    px[2] = (px[2] as u16 / 3) as u8;
                    vp.set_pixel(x, y, px);
                }
            }
            vp
        };

        let mut stitcher = VerticalStitcher::new(StitchConfig::default());
        assert_eq!(
            stitcher.push_frame(make_shaded_frame(0)).unwrap(),
            StitchOutcome::InitialFrame
        );
        match stitcher.push_frame(make_shaded_frame(160)).unwrap() {
            StitchOutcome::Appended { delta_y, .. } => assert_eq!(delta_y, 160),
            other => panic!("expected Appended(160), got {:?}", other),
        }
        let stitched = stitcher.finalize().unwrap();
        assert_eq!(stitched.height, 560);
        // Because seam was cut near the overlap midpoint (around y=280), the dark shadow at y=392..400
        // from frame 0 was replaced cleanly by unshaded pixels from frame 1!
        let seam_band_diff = mean_region_diff(&doc, &stitched, 390, 402, 20, 380);
        assert!(
            seam_band_diff < 0.5,
            "expected bottom-edge shadow to be eliminated by mid-overlap seam cut, got MAD={}",
            seam_band_diff
        );
    }

    #[test]
    fn horizontal_stitcher_handles_variable_scrolls_and_frozen_left_column() {
        // Wide spreadsheet-like document (1400 x 320) + frozen 90px left column + 40px top header
        let wide_doc = transpose_image(&make_synthetic_doc(320, 1400));
        let vp_w = 440u32;
        let vp_h = 320u32;
        let frozen_left = 90u32;
        let active_w = vp_w - frozen_left;

        let make_hframe = |scroll_x: u32| -> CapturedImage {
            let mut vp = CapturedImage::new_blank(vp_w, vp_h, 100, 200);
            // Copy scrolled columns into [frozen_left .. vp_w)
            for y in 0..vp_h {
                for x in 0..active_w {
                    let sx = (scroll_x + x).min(wide_doc.width - 1);
                    vp.set_pixel(frozen_left + x, y, wide_doc.pixel(sx, y));
                }
            }
            // Structured frozen left column (e.g. Excel row headers / Notion title column)
            for y in 0..vp_h {
                for x in 0..frozen_left {
                    let px = if x == frozen_left - 1 {
                        [150, 160, 175, 255]
                    } else if (y / 24) % 2 == 0 && x >= 12 && x < 72 {
                        [225, 232, 245, 255]
                    } else {
                        [34, 42, 60, 255]
                    };
                    vp.set_pixel(x, y, px);
                }
            }
            vp
        };

        let mut hstitcher = HorizontalStitcher::new(StitchConfig::default());
        // wide_doc width = 1400, active_w = 350 -> scroll_x in 0..=1050
        let offsets = [0u32, 130, 310, 540, 790, 1050];
        for (i, &sx) in offsets.iter().enumerate() {
            let res = hstitcher.push_frame(make_hframe(sx)).unwrap();
            if i == 0 {
                assert_eq!(res, StitchOutcome::InitialFrame);
            } else {
                match res {
                    StitchOutcome::Appended { delta_y, .. } => {
                        assert_eq!(delta_y, sx - offsets[i - 1], "h-scroll mismatch at step {}", i);
                    }
                    other => panic!("unexpected h-scroll outcome at step {}: {:?}", i, other),
                }
            }
        }
        assert_eq!(hstitcher.sticky_columns(), (frozen_left, 0));
        let stitched = hstitcher.finalize().unwrap();
        assert_eq!(stitched.width, frozen_left + 1400);
        assert_eq!(stitched.height, vp_h);
        assert_eq!((stitched.origin_x, stitched.origin_y), (100, 200));

        // Verify stitched scrollable body [frozen_left .. frozen_left + 1400) matches wide_doc
        let body = stitched.crop_local(frozen_left, 0, 1400, vp_h - 30);
        let expected = wide_doc.crop_local(0, 0, 1400, vp_h - 30);
        assert!(mean_region_diff(&body, &expected, 0, vp_h - 30, 0, 1400) < 0.01);
    }
}

/// Cache-blocked 32x32 RGBA transpose: `(x, y) -> (y, x)`.
pub fn transpose_image(src: &CapturedImage) -> CapturedImage {
    let w = src.width as usize;
    let h = src.height as usize;
    let mut dst = vec![0u8; w * h * 4];
    const BLK: usize = 32;
    let mut y0 = 0;
    while y0 < h {
        let y1 = (y0 + BLK).min(h);
        let mut x0 = 0;
        while x0 < w {
            let x1 = (x0 + BLK).min(w);
            for y in y0..y1 {
                let srow = y * w;
                for x in x0..x1 {
                    let si = (srow + x) * 4;
                    let di = (x * h + y) * 4;
                    dst[di..di + 4].copy_from_slice(&src.rgba[si..si + 4]);
                }
            }
            x0 += BLK;
        }
        y0 += BLK;
    }
    CapturedImage {
        width: src.height,
        height: src.width,
        rgba: dst,
        origin_x: src.origin_x,
        origin_y: src.origin_y,
        hdr_tonemapped: src.hdr_tonemapped,
    }
}

/// Pure-pixel horizontal scrolling image stitcher (left-to-right).
///
/// Built via exact transpose over [`VerticalStitcher`], automatically inheriting:
/// - Sticky frozen left/right column detection (e.g. Excel frozen columns, Notion first column)
/// - Static top/bottom header/footer exclusion during shift matching
/// - 5-strip trimmed MAD noise rejection & mid-overlap optimal vertical seam cut + feathering.
pub struct HorizontalStitcher {
    inner: VerticalStitcher,
    origin_x: i32,
    origin_y: i32,
    has_origin: bool,
}

impl HorizontalStitcher {
    pub fn new(config: StitchConfig) -> Self {
        Self {
            inner: VerticalStitcher::new(config),
            origin_x: 0,
            origin_y: 0,
            has_origin: false,
        }
    }

    pub fn current_width(&self) -> u32 {
        self.inner.push_frame_result_extent()
    }

    pub fn frame_count(&self) -> usize {
        self.inner.frame_count()
    }

    #[allow(dead_code)]
    pub fn sticky_columns(&self) -> (u32, u32) {
        self.inner.sticky_bands()
    }

    pub fn push_frame(&mut self, frame: CapturedImage) -> Result<StitchOutcome> {
        if !self.has_origin {
            self.origin_x = frame.origin_x;
            self.origin_y = frame.origin_y;
            self.has_origin = true;
        }
        let transposed = transpose_image(&frame);
        self.inner.push_frame(transposed)
    }

    pub fn finalize(self) -> Result<CapturedImage> {
        let stitched_t = self.inner.finalize()?;
        let mut out = transpose_image(&stitched_t);
        out.origin_x = self.origin_x;
        out.origin_y = self.origin_y;
        Ok(out)
    }
}
