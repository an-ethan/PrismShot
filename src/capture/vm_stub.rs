//! Extension scaffold for VM Host Framebuffer capture backends.
//!
//! Planned adapters implementing [`CaptureBackend`]:
//! - QEMU/KVM Looking Glass (IVSHMEM shared-memory framebuffer)
//! - VirtualBox (`IDisplay::TakeScreenShot` host VRAM readback)
//! - VMware / Hyper-V host framebuffer bridge
//!
//! Because [`super::CaptureBackend`] and [`super::CaptureStream`] output normalized
//! [`CapturedImage`] RGBA8 frames, the region overlay, vertical scrolling stitcher,
//! annotation editor, and export pipeline work unchanged once a VM host backend is plugged in.

use anyhow::{bail, Result};

use super::{CaptureBackend, CaptureStream};
use crate::types::{CapturedImage, DisplayInfo, RectI32};

#[allow(dead_code)]
pub struct VmHostFramebufferBackend {
    pub label: String,
}

#[allow(dead_code)]
impl VmHostFramebufferBackend {
    pub fn new(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
        }
    }
}

impl CaptureBackend for VmHostFramebufferBackend {
    fn displays(&self) -> Result<Vec<DisplayInfo>> {
        bail!(
            "VM host framebuffer backend '{}' is not yet attached to a hypervisor transport",
            self.label
        )
    }

    fn capture_display(&self, _display_index: usize) -> Result<CapturedImage> {
        bail!(
            "VM host framebuffer backend '{}' is not yet attached",
            self.label
        )
    }

    fn capture_virtual_desktop(&self) -> Result<CapturedImage> {
        bail!(
            "VM host framebuffer backend '{}' is not yet attached",
            self.label
        )
    }

    fn open_region_stream(&self, _region: RectI32) -> Result<Box<dyn CaptureStream>> {
        bail!(
            "VM host framebuffer backend '{}' is not yet attached",
            self.label
        )
    }
}
