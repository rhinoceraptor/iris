//! Logitech webcams. See docs/devices/logitech.md for where these selectors
//! come from.

use std::time::Duration;

use super::{Backend, Forbidden, MenuItem, ValueKind, VendorControl};
use crate::device::descriptors::Guid;

/// The peripheral unit: LED, focus motor thresholds and the like. The GUID
/// libwebcam's `logitech.xml` calls `UVC_GUID_LOGITECH_PERIPHERAL`.
pub const UNIT_PERIPHERAL: Guid = Guid::new(
    0xffe52d21,
    0x8030,
    0x4e2c,
    [0x82, 0xd9, 0xf5, 0x87, 0xd0, 0x05, 0x40, 0xbd],
);

/// Unit 6 on the C920, which looks like a firmware or debug channel.
pub const UNIT_DEBUG: Guid = Guid::new(
    0x23e49ed0,
    0x1178,
    0x4f31,
    [0xae, 0x52, 0xd2, 0xfb, 0x8a, 0x8d, 0x3b, 0x48],
);

pub const BACKEND: Backend = Backend {
    name: "logitech",
    vendor_id: 0x046d,
    // The C920 (the original, with H.264).
    product_ids: &[0x082d],
    controls: CONTROLS,
    forbidden: FORBIDDEN,
    writes_need_stream: false,
    // Nothing says Logitech cameras need spacing; this is only caution.
    write_spacing: Duration::from_millis(50),
    ignored_standard: &[],
};

const CONTROLS: &[VendorControl] = &[VendorControl {
    key: "led_mode",
    label: "LED",
    unit: UNIT_PERIPHERAL,
    selector: 9,
    // libwebcam's "LED1 Mode": a 5-byte record whose byte 1 holds the mode
    // in its low two bits. Byte 3 is the blink frequency.
    value: ValueKind::MenuBits {
        len: 5,
        offset: 1,
        mask: 0x03,
        items: &[
            MenuItem {
                value: 0,
                label: "off",
            },
            MenuItem {
                value: 1,
                label: "on",
            },
            MenuItem {
                value: 2,
                label: "blink",
            },
            MenuItem {
                value: 3,
                label: "auto",
            },
        ],
    },
    active_when: None,
    write_via: None,
    verified_on: &[],
}];

const FORBIDDEN: &[Forbidden] = &[Forbidden {
    unit: UNIT_DEBUG,
    selector: None,
    reason: "looks like a firmware or debug channel (it names the sensor), and nothing documents it",
}];
