//! The `iris` command line. Each command is in its own module.

pub(crate) mod controls;
pub(crate) mod list;
pub(crate) mod probe;
pub(crate) mod snapshot;
pub(crate) mod virtual_camera;
pub(crate) mod watch;

use anyhow::{Result, bail};

use iris::device::Camera;
use iris::device::v4l2::VideoDevice;

pub(crate) fn open_capture_node(camera: &Camera) -> Result<VideoDevice> {
    let Some(node) = camera.capture_node() else {
        bail!("{} has no video capture node", camera.name());
    };
    VideoDevice::open(&node.path)
}

pub(crate) fn camera_heading(camera: &Camera) -> String {
    let usb = &camera.usb;
    format!(
        "{} ({}, firmware {})",
        camera.name(),
        usb.id,
        usb.firmware_version()
    )
}
