use std::cmp::{max, min};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;

/// Lightweight diagnostic logger writing to `%TEMP%\PrismShot.log` (best-effort, never panics).
pub fn diag_log(msg: &str) {
    let path = std::env::temp_dir().join("PrismShot.log");
    let _ = append_log_line(&path, msg);
}

fn append_log_line(path: &PathBuf, msg: &str) -> std::io::Result<()> {
    let mut f = OpenOptions::new().create(true).append(true).open(path)?;
    writeln!(f, "{}", msg)
}

/// Integer rectangle in virtual desktop pixel coordinates (can have negative x/y on multi-monitor setups).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RectI32 {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl RectI32 {
    pub fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub fn from_xywh(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            left: x,
            top: y,
            right: x + width,
            bottom: y + height,
        }
    }

    pub fn normalized(self) -> Self {
        Self {
            left: min(self.left, self.right),
            top: min(self.top, self.bottom),
            right: max(self.left, self.right),
            bottom: max(self.top, self.bottom),
        }
    }

    pub fn width(self) -> i32 {
        (self.right - self.left).max(0)
    }

    pub fn height(self) -> i32 {
        (self.bottom - self.top).max(0)
    }

    pub fn is_empty(self) -> bool {
        self.width() <= 0 || self.height() <= 0
    }

    pub fn intersect(self, other: Self) -> Option<Self> {
        let r = Self {
            left: max(self.left, other.left),
            top: max(self.top, other.top),
            right: min(self.right, other.right),
            bottom: min(self.bottom, other.bottom),
        };
        if r.is_empty() {
            None
        } else {
            Some(r)
        }
    }

    pub fn union(self, other: Self) -> Self {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        Self {
            left: min(self.left, other.left),
            top: min(self.top, other.top),
            right: max(self.right, other.right),
            bottom: max(self.bottom, other.bottom),
        }
    }

    pub fn center(self) -> (i32, i32) {
        ((self.left + self.right) / 2, (self.top + self.bottom) / 2)
    }
}

/// Information about a physical or virtual display output.
#[derive(Debug, Clone)]
pub struct DisplayInfo {
    pub index: usize,
    pub adapter_index: u32,
    pub output_index: u32,
    pub name: String,
    pub rect: RectI32,
    pub is_primary: bool,
    pub is_hdr: bool,
    /// Windows SDR white level in nits (default 80.0 for standard SDR, typically 80..480 for HDR).
    pub sdr_white_level_nits: f32,
    pub rotation_degrees: u32,
}

/// Captured RGBA8 image buffer in top-down row-major layout (`width * height * 4` bytes).
#[derive(Debug, Clone)]
pub struct CapturedImage {
    pub width: u32,
    pub height: u32,
    /// RGBA8 pixels, length == width * height * 4.
    pub rgba: Vec<u8>,
    /// Virtual desktop origin (top-left pixel) where this image came from.
    pub origin_x: i32,
    pub origin_y: i32,
    /// Whether HDR-to-SDR tone mapping was applied during acquisition.
    pub hdr_tonemapped: bool,
}

impl CapturedImage {
    pub fn new_blank(width: u32, height: u32, origin_x: i32, origin_y: i32) -> Self {
        Self {
            width,
            height,
            rgba: vec![0u8; (width as usize) * (height as usize) * 4],
            origin_x,
            origin_y,
            hdr_tonemapped: false,
        }
    }

    #[allow(dead_code)]
    pub fn from_rgba(width: u32, height: u32, rgba: Vec<u8>) -> Self {
        assert_eq!(rgba.len(), (width as usize) * (height as usize) * 4);
        Self {
            width,
            height,
            rgba,
            origin_x: 0,
            origin_y: 0,
            hdr_tonemapped: false,
        }
    }

    #[inline]
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        [
            self.rgba[idx],
            self.rgba[idx + 1],
            self.rgba[idx + 2],
            self.rgba[idx + 3],
        ]
    }

    #[inline]
    pub fn set_pixel(&mut self, x: u32, y: u32, px: [u8; 4]) {
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        self.rgba[idx..idx + 4].copy_from_slice(&px);
    }

    /// Crop a sub-rectangle in local image coordinates `[x..x+w, y..y+h]`.
    pub fn crop_local(&self, x: u32, y: u32, w: u32, h: u32) -> Self {
        let x0 = x.min(self.width);
        let y0 = y.min(self.height);
        let cw = w.min(self.width - x0);
        let ch = h.min(self.height - y0);
        let mut out = vec![0u8; (cw as usize) * (ch as usize) * 4];
        let src_stride = (self.width as usize) * 4;
        let dst_stride = (cw as usize) * 4;
        for row in 0..(ch as usize) {
            let s_off = ((y0 as usize) + row) * src_stride + (x0 as usize) * 4;
            let d_off = row * dst_stride;
            out[d_off..d_off + dst_stride].copy_from_slice(&self.rgba[s_off..s_off + dst_stride]);
        }
        Self {
            width: cw,
            height: ch,
            rgba: out,
            origin_x: self.origin_x + x0 as i32,
            origin_y: self.origin_y + y0 as i32,
            hdr_tonemapped: self.hdr_tonemapped,
        }
    }

    /// Blit `src` onto `self` at local offset `(dst_x, dst_y)`.
    pub fn blit_at(&mut self, src: &CapturedImage, dst_x: i32, dst_y: i32) {
        let src_rect = RectI32::from_xywh(dst_x, dst_y, src.width as i32, src.height as i32);
        let dst_bounds = RectI32::from_xywh(0, 0, self.width as i32, self.height as i32);
        let Some(clipped) = src_rect.intersect(dst_bounds) else {
            return;
        };
        let copy_w = clipped.width() as usize;
        let copy_h = clipped.height() as usize;
        let sx0 = (clipped.left - dst_x) as usize;
        let sy0 = (clipped.top - dst_y) as usize;
        let dx0 = clipped.left as usize;
        let dy0 = clipped.top as usize;

        let src_stride = (src.width as usize) * 4;
        let dst_stride = (self.width as usize) * 4;
        let row_bytes = copy_w * 4;

        for row in 0..copy_h {
            let s_off = (sy0 + row) * src_stride + sx0 * 4;
            let d_off = (dy0 + row) * dst_stride + dx0 * 4;
            self.rgba[d_off..d_off + row_bytes]
                .copy_from_slice(&src.rgba[s_off..s_off + row_bytes]);
        }
        self.hdr_tonemapped |= src.hdr_tonemapped;
    }

    /// Convert to top-down BGRA8 bytes (for Win32 GDI DIBSections).
    pub fn to_bgra_top_down(&self) -> Vec<u8> {
        let mut bgra = Vec::with_capacity(self.rgba.len());
        for px in self.rgba.chunks_exact(4) {
            bgra.push(px[2]);
            bgra.push(px[1]);
            bgra.push(px[0]);
            bgra.push(px[3]);
        }
        bgra
    }
}
