//! Reads everything a camera's extension units will say about themselves,
//! for working out undocumented controls. Sends only GET requests.

use std::io;

use anyhow::{Context, Result, bail};

use crate::device::Camera;
use crate::device::descriptors::ExtensionUnit;
use crate::device::uvc::{Get, Info};
use crate::device::v4l2::VideoDevice;

/// What one extension unit said about each of its selectors.
pub struct UnitReport {
    pub unit: ExtensionUnit,
    pub selectors: Vec<SelectorReport>,
}

pub struct SelectorReport {
    pub selector: u8,
    pub info: io::Result<Info>,
    /// `None` if `GET_INFO` failed, since the driver won't send anything else
    /// for the selector then.
    pub len: Option<io::Result<u16>>,
    /// The values read, for a selector that supports GET and has a length.
    pub values: Vec<Value>,
}

pub struct Value {
    pub get: Get,
    pub result: io::Result<Vec<u8>>,
}

/// Probes every selector of every extension unit on `camera`.
///
/// Returns an error if the camera has no capture node or no descriptors, or
/// if it disappears partway through.
pub fn probe(camera: &Camera) -> Result<Vec<UnitReport>> {
    let Some(node) = camera.capture_node() else {
        bail!("{} has no video capture node", camera.name());
    };
    let Some(video_control) = &camera.video_control else {
        bail!(
            "couldn't read the USB descriptors of {}, so its extension units are unknown",
            camera.name()
        );
    };
    let device = VideoDevice::open(&node.path)?;

    let mut reports = Vec::new();
    for unit in &video_control.extension_units {
        let mut selectors = Vec::new();
        for selector in unit.selectors() {
            let report = probe_selector(&device, unit.id, selector);
            if let Err(error) = &report.info
                && error.raw_os_error() == Some(libc::ENODEV)
            {
                return Err(io::Error::from_raw_os_error(libc::ENODEV)).with_context(|| {
                    format!(
                        "{} went away while probing unit {} selector {selector}",
                        camera.name(),
                        unit.id
                    )
                });
            }
            selectors.push(report);
        }
        reports.push(UnitReport {
            unit: unit.clone(),
            selectors,
        });
    }
    Ok(reports)
}

fn probe_selector(device: &VideoDevice, unit: u8, selector: u8) -> SelectorReport {
    let info = device.xu_info(unit, selector);
    let Ok(supported) = info else {
        return SelectorReport {
            selector,
            info,
            len: None,
            values: Vec::new(),
        };
    };

    let len = device.xu_len(unit, selector);
    let mut values = Vec::new();
    if let Ok(len) = len
        && supported.supports_get()
    {
        for get in [
            Get::Current,
            Get::Minimum,
            Get::Maximum,
            Get::Resolution,
            Get::Default,
        ] {
            let result = device.xu_get(unit, selector, get, len);
            values.push(Value { get, result });
        }
    }

    SelectorReport {
        selector,
        info,
        len: Some(len),
        values,
    }
}
