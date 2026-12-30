pub mod dxgi;
pub mod hdr;
pub mod vm_stub;

use anyhow::Result;

use crate::types::{CapturedImage, DisplayInfo, RectI32};

/// Result of polling a live streaming capture session.
#[derive(Debug)]
pub enum StreamFrame {
    /// A new frame was presented on the GPU scanout, along with the list of dirty rects (if available).
    Frame {
        image: CapturedImage,
        dirty_rects: Vec<RectI32>,
    },
    /// No new GPU presentation occurred within the timeout window (screen was static).
    Timeout,
}

/// Persistent high-FPS streaming session (used for scrolling capture & stabilization detection).
pub trait CaptureStream {
    /// Acquire the next cropped frame covering the configured region.
    fn next_frame(&mut self, timeout_ms: u32) -> Result<StreamFrame>;

    /// Force-read the most recent frame even if no new GPU frame arrived yet.
    fn snapshot_now(&mut self) -> Result<CapturedImage>;
}

/// Extensible backend trait supporting both Windows GPU Scanout (DXGI Desktop Duplication)
/// and future VM Host Framebuffer adapters (Looking Glass IVSHMEM, VirtualBox, etc.).
pub trait CaptureBackend {
    /// Enumerate all active displays / framebuffers.
    fn displays(&self) -> Result<Vec<DisplayInfo>>;

    /// Capture a single display by index.
    #[allow(dead_code)]
    fn capture_display(&self, display_index: usize) -> Result<CapturedImage>;

    /// Capture the full virtual desktop (all displays stitched in virtual screen coordinates).
    fn capture_virtual_desktop(&self) -> Result<CapturedImage>;

    /// Capture an arbitrary rectangle in virtual desktop coordinates.
    #[allow(dead_code)]
    fn capture_region(&self, region: RectI32) -> Result<CapturedImage> {
        let desktop = self.capture_virtual_desktop()?;
        let region = region.normalized();
        let lx = (region.left - desktop.origin_x).max(0) as u32;
        let ly = (region.top - desktop.origin_y).max(0) as u32;
        Ok(desktop.crop_local(lx, ly, region.width() as u32, region.height() as u32))
    }

    /// Open a persistent streaming capture session cropped to `region` (virtual desktop coords).
    fn open_region_stream(&self, region: RectI32) -> Result<Box<dyn CaptureStream>>;
}

/// Construct the default GPU scanout capture backend.
pub fn create_default_backend() -> Result<Box<dyn CaptureBackend>> {
    Ok(Box::new(dxgi::DxgiScanoutBackend::new()?))
}
