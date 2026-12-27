//! Insta360 Link cameras. See docs/devices/insta360.md for where these
//! selectors come from and what's known about the rest.

use std::time::Duration;

use super::{
    ActiveWhen, Backend, CropAxis, CropState, Forbidden, IgnoredStandard, MenuItem, ValueKind,
    VendorControl, Verified, WriteVia,
};
use crate::device::descriptors::Guid;

/// Unit 9 on every Link model we know of: most of the camera's settings.
pub const UNIT_SETTINGS: Guid = Guid::new(
    0xfaf1672d,
    0xb71b,
    0x4793,
    [0x8c, 0x91, 0x7b, 0x1c, 0x9b, 0x7f, 0x95, 0xf8],
);

/// Unit 10: more settings, including the digital crop on the 2C models.
pub const UNIT_EXTRA: Guid = Guid::new(
    0xe307e649,
    0x4618,
    0xa3ff,
    [0x82, 0xfc, 0x2d, 0x8b, 0x5f, 0x21, 0x67, 0x73],
);

pub const BACKEND: Backend = Backend {
    name: "Insta360",
    vendor_id: 0x2e1a,
    // Link, Link 2 Pro, Link 2C, Link 2, Link 2C Pro, Link 2 Pro.
    product_ids: &[0x4c01, 0x4c02, 0x4c03, 0x4c04, 0x4c05, 0x4c06],
    controls: CONTROLS,
    forbidden: FORBIDDEN,
    // The firmware ignores writes to its extension units unless streaming,
    // and drops writes less than about 50 ms apart.
    writes_need_stream: true,
    write_spacing: Duration::from_millis(150),
    // The 2C Pro offers standard pan and tilt but they don't move the
    // picture, at any zoom (checked on firmware 2.00); `digital_pan` and
    // `digital_tilt` do. The 2C most likely behaves the same, but nobody
    // has checked.
    ignored_standard: &[
        IgnoredStandard {
            key: "pan_absolute",
            product_ids: &[0x4c05],
        },
        IgnoredStandard {
            key: "tilt_absolute",
            product_ids: &[0x4c05],
        },
    ],
};

/// Checked by writing each control while streaming and comparing frames.
/// See docs/devices/insta360.md.
const LINK_2C_PRO_FIRMWARE_2_00: &[Verified] = &[Verified {
    product_id: 0x4c05,
    bcd_device: 0x0200,
    date: "2026-12-24",
}];

/// ISO is set by hand in manual exposure and ISO priority, and the shutter
/// in manual and shutter priority; otherwise the camera chooses them
/// (checked on the Link 2C Pro, firmware 2.00).
const ISO_BY_HAND: ActiveWhen = ActiveWhen::OneOf {
    key: "exposure_mode",
    values: &[1, 8],
};
const SHUTTER_BY_HAND: ActiveWhen = ActiveWhen::OneOf {
    key: "exposure_mode",
    values: &[1, 4],
};

/// In the priority modes the camera ignores writes to the value it holds;
/// it takes them in manual, and keeps them when the mode goes back (checked
/// on the Link 2C Pro, firmware 2.00).
const IN_MANUAL: WriteVia = WriteVia {
    key: "exposure_mode",
    value: 1,
};

/// At 1× the camera keeps the crop centred, whatever is written (checked on
/// the Link 2C Pro, firmware 2.00).
const ZOOMED_IN: ActiveWhen = ActiveWhen::Above {
    key: "zoom_absolute",
    value: 100,
};

/// The digital crop on the models without a gimbal (2C and 2C Pro), which
/// ignore the standard pan and tilt controls (checked on the 2C Pro,
/// firmware 2.00). linkctl worked out the record written to unit 10
/// selector 19 from the SDK's `SetHostPTZ`; the live crop is in the video
/// mode record, at the offsets linkctl reads.
const HOST_PTZ: CropState = CropState {
    unit: UNIT_SETTINGS,
    selector: 2,
    len: 61,
    zoom: 50,
    x: 38,
    y: 40,
    // The SDK example's steps, as linkctl sends them.
    move_step: 20,
    zoom_step: 20,
};

const CONTROLS: &[VendorControl] = &[
    VendorControl {
        key: "exposure_mode",
        label: "Exposure mode",
        unit: UNIT_SETTINGS,
        selector: 30,
        value: ValueKind::Menu {
            items: &[
                MenuItem {
                    value: 1,
                    label: "manual",
                },
                MenuItem {
                    value: 2,
                    label: "auto",
                },
                // UVC's numbers for these, which the firmware follows. With
                // a fixed aperture, UVC's aperture priority holds the ISO.
                MenuItem {
                    value: 4,
                    label: "shutter priority",
                },
                MenuItem {
                    value: 8,
                    label: "ISO priority",
                },
            ],
        },
        active_when: None,
        write_via: None,
        verified_on: LINK_2C_PRO_FIRMWARE_2_00,
    },
    VendorControl {
        key: "iso",
        label: "ISO",
        unit: UNIT_SETTINGS,
        selector: 25,
        // The range link2ctl found usable on a Link 2. The camera reports no
        // range of its own.
        value: ValueKind::U16 {
            minimum: 100,
            maximum: 6400,
        },
        active_when: Some(ISO_BY_HAND),
        write_via: Some(IN_MANUAL),
        verified_on: LINK_2C_PRO_FIRMWARE_2_00,
    },
    VendorControl {
        key: "shutter",
        label: "Shutter speed",
        unit: UNIT_SETTINGS,
        selector: 29,
        // The denominator of the exposure time: 25 is 1/25 s. The range is
        // link2ctl's.
        value: ValueKind::U16 {
            minimum: 25,
            maximum: 8000,
        },
        active_when: Some(SHUTTER_BY_HAND),
        write_via: Some(IN_MANUAL),
        verified_on: LINK_2C_PRO_FIRMWARE_2_00,
    },
    VendorControl {
        key: "exposure_compensation",
        label: "Compensation",
        unit: UNIT_SETTINGS,
        selector: 9,
        // In hundredths of an EV, -3 to +3 EV. The camera's own GET_MIN and
        // GET_MAX (fc 00 and 04 00) are wrong.
        value: ValueKind::I16 {
            minimum: -300,
            maximum: 300,
        },
        active_when: None,
        write_via: None,
        verified_on: LINK_2C_PRO_FIRMWARE_2_00,
    },
    VendorControl {
        key: "gestures",
        label: "Gesture control",
        unit: UNIT_SETTINGS,
        selector: 5,
        // A mask of gesture groups. The Link 2 firmware keeps only bits 1 to
        // 3 (link2ctl), so on is all three.
        value: ValueKind::Switch { on: 0x0e },
        active_when: None,
        write_via: None,
        verified_on: &[],
    },
    VendorControl {
        key: "noise_reduction",
        label: "Microphone noise reduction",
        unit: UNIT_SETTINGS,
        selector: 7,
        value: ValueKind::Switch { on: 1 },
        active_when: None,
        write_via: None,
        verified_on: &[],
    },
    // Selector 27 is a 16-bit little-endian set of feature switches, read
    // and written whole, as open-360-link found the vendor app doing on
    // hardware (`EnableExtendFuncWork`). Its bits, from there: 0 AI zoom,
    // 2 HDR, 3 mirror, 4 all gestures, 5 9:16, 6 keep settings at startup,
    // 7 single tap tracking, 8 auto tracking, 9 smart adjustment, 10
    // uncropped 9:16, 11 privacy sleep, 12 vertical flip, 13 low
    // resolution, 14 tracking forbidden areas. 5, 10 and 13 change the
    // stream's resolution, so they aren't offered.
    VendorControl {
        key: "hdr",
        label: "HDR",
        unit: UNIT_SETTINGS,
        selector: 27,
        value: ValueKind::Flag {
            len: 2,
            offset: 0,
            mask: 1 << 2,
        },
        active_when: None,
        write_via: None,
        verified_on: LINK_2C_PRO_FIRMWARE_2_00,
    },
    VendorControl {
        key: "mirror",
        label: "Mirror",
        unit: UNIT_SETTINGS,
        selector: 27,
        value: ValueKind::Flag {
            len: 2,
            offset: 0,
            mask: 1 << 3,
        },
        active_when: None,
        write_via: None,
        verified_on: LINK_2C_PRO_FIRMWARE_2_00,
    },
    VendorControl {
        key: "flip",
        label: "Flip upside down",
        unit: UNIT_SETTINGS,
        selector: 27,
        // Bit 12, in the second byte.
        value: ValueKind::Flag {
            len: 2,
            offset: 1,
            mask: 1 << 4,
        },
        active_when: None,
        write_via: None,
        verified_on: LINK_2C_PRO_FIRMWARE_2_00,
    },
    VendorControl {
        key: "digital_pan",
        label: "Pan",
        unit: UNIT_EXTRA,
        selector: 19,
        value: ValueKind::Crop {
            axis: CropAxis::Horizontal,
            state: &HOST_PTZ,
        },
        active_when: Some(ZOOMED_IN),
        write_via: None,
        verified_on: LINK_2C_PRO_FIRMWARE_2_00,
    },
    VendorControl {
        key: "digital_tilt",
        label: "Tilt",
        unit: UNIT_EXTRA,
        selector: 19,
        value: ValueKind::Crop {
            axis: CropAxis::Vertical,
            state: &HOST_PTZ,
        },
        active_when: Some(ZOOMED_IN),
        write_via: None,
        verified_on: LINK_2C_PRO_FIRMWARE_2_00,
    },
];

/// Selectors that other projects found switch the camera's USB mode, reset
/// or reboot it, or touch its firmware, files or identity. Several are
/// numbered from different firmware or models than ours; we forbid them all
/// rather than guess which numbering applies.
const FORBIDDEN: &[Forbidden] = &[
    Forbidden {
        unit: UNIT_SETTINGS,
        selector: Some(1),
        reason: "EXEC_SCRIPT in the vendor app's names",
    },
    Forbidden {
        unit: UNIT_SETTINGS,
        selector: Some(8),
        reason: "firmware upgrade",
    },
    Forbidden {
        unit: UNIT_SETTINGS,
        selector: Some(12),
        reason: "serial number",
    },
    Forbidden {
        unit: UNIT_SETTINGS,
        selector: Some(13),
        reason: "device licence",
    },
    Forbidden {
        unit: UNIT_SETTINGS,
        selector: Some(15),
        reason: "file download, on some firmware",
    },
    Forbidden {
        unit: UNIT_SETTINGS,
        selector: Some(16),
        reason: "file upload, on some firmware",
    },
    Forbidden {
        unit: UNIT_SETTINGS,
        selector: Some(17),
        reason: "USB mode switch: the camera leaves /dev/video*",
    },
    Forbidden {
        unit: UNIT_SETTINGS,
        selector: Some(23),
        reason: "public key",
    },
    Forbidden {
        unit: UNIT_EXTRA,
        selector: Some(2),
        reason: "factory reset and reboot, in open-360-link's numbering",
    },
    Forbidden {
        unit: UNIT_EXTRA,
        selector: Some(17),
        reason: "reboots the camera, according to link2ctl",
    },
];
