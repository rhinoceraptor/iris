//! Vendor backends: what each vendor's cameras can do through their extension
//! units, and how to read and write it safely.
//!
//! A backend is a table, not code: each control names its unit (by GUID),
//! selector, encoding and the camera models it has been checked on, and each
//! backend lists the selectors that must never be written. All writes go
//! through `write`, which checks both.

pub mod insta360;
pub mod logitech;

use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::device::Camera;
use crate::device::descriptors::Guid;
use crate::device::uvc::Get;
use crate::device::v4l2::VideoDevice;

/// What we know about one vendor's cameras.
#[derive(Debug)]
pub struct Backend {
    pub name: &'static str,
    pub vendor_id: u16,
    /// Product IDs this backend is for.
    pub product_ids: &'static [u16],
    pub controls: &'static [VendorControl],
    /// Selectors that must never be written, whatever the payload.
    pub forbidden: &'static [Forbidden],
    /// The camera ignores writes unless it's streaming, so hold a stream open
    /// while writing.
    pub writes_need_stream: bool,
    /// The shortest time to leave between writes. The camera may drop writes
    /// that come closer together.
    pub write_spacing: Duration,
}

/// A control in a vendor extension unit.
#[derive(Debug)]
pub struct VendorControl {
    /// The control's name on the command line and in profiles, in the same
    /// style as V4L2 control names.
    pub key: &'static str,
    /// The control's name in the GUI, in sentence case.
    pub label: &'static str,
    pub unit: Guid,
    pub selector: u8,
    pub value: ValueKind,
    /// Another control of the same backend that must have a certain value for
    /// this one to have any effect, such as manual exposure for ISO.
    pub active_when: Option<ActiveWhen>,
    /// The product IDs and firmware versions this control has been checked
    /// on, by writing it and seeing the camera do what we expected.
    pub verified_on: &'static [Verified],
}

#[derive(Clone, Copy, Debug)]
pub struct Verified {
    pub product_id: u16,
    pub bcd_device: u16,
    /// When it was checked, as YYYY-MM-DD.
    pub date: &'static str,
}

#[derive(Debug)]
pub enum ValueKind {
    /// One byte, one of these values.
    Menu { items: &'static [MenuItem] },
    /// A little-endian unsigned 16-bit integer in this range.
    U16 { minimum: u16, maximum: u16 },
    /// A little-endian signed 16-bit integer in this range.
    I16 { minimum: i16, maximum: i16 },
    /// One byte, `on` when on and zero when off. Any value other than zero
    /// reads as on.
    Switch { on: u8 },
    /// A menu held in the bits `mask` of byte `offset` of a `len`-byte
    /// record. Writing reads the record first and changes only those bits.
    MenuBits {
        len: u16,
        offset: usize,
        mask: u8,
        items: &'static [MenuItem],
    },
    /// A switch held in the bits `mask` of byte `offset` of a `len`-byte
    /// record: on when they're set. Writing reads the record first and
    /// changes only those bits.
    Flag { len: u16, offset: usize, mask: u8 },
}

/// A condition on another vendor control: its key, and the value it must
/// have.
#[derive(Debug)]
pub struct ActiveWhen {
    pub key: &'static str,
    pub value: i64,
}

#[derive(Debug)]
pub struct MenuItem {
    pub value: u8,
    pub label: &'static str,
}

/// A selector that must never be written, and why.
#[derive(Debug)]
pub struct Forbidden {
    pub unit: Guid,
    /// The selector, or `None` to forbid every selector of the unit.
    pub selector: Option<u8>,
    pub reason: &'static str,
}

impl Forbidden {
    fn covers(&self, unit: Guid, selector: u8) -> bool {
        self.unit == unit && self.selector.is_none_or(|forbidden| forbidden == selector)
    }
}

impl ValueKind {
    /// The control's length in bytes, which must match its `GET_LEN`.
    fn len(&self) -> u16 {
        match self {
            ValueKind::Menu { .. } | ValueKind::Switch { .. } => 1,
            ValueKind::MenuBits { len, .. } | ValueKind::Flag { len, .. } => *len,
            ValueKind::U16 { .. } => 2,
            ValueKind::I16 { .. } => 2,
        }
    }
}

impl VendorControl {
    /// Returns whether this control has been checked on the camera's model.
    pub fn is_verified_on(&self, camera: &Camera) -> bool {
        self.verified_on
            .iter()
            .any(|verified| verified.product_id == camera.usb.id.product)
    }

    /// Writes a value as the camera expects it. `current` is the control's
    /// current bytes, for kinds that change only part of a record, and empty
    /// otherwise. Returns an error for a value out of range or not in the
    /// menu.
    fn encode(&self, value: i64, current: &[u8]) -> Result<Vec<u8>> {
        match &self.value {
            ValueKind::Menu { items } => {
                match items.iter().find(|item| i64::from(item.value) == value) {
                    Some(item) => Ok(vec![item.value]),
                    None => bail!("{} has no menu item {value}", self.key),
                }
            }
            ValueKind::U16 { minimum, maximum } => {
                if value < i64::from(*minimum) || value > i64::from(*maximum) {
                    bail!(
                        "{} goes from {minimum} to {maximum}, so {value} is out of range",
                        self.key
                    );
                }
                Ok((value as u16).to_le_bytes().to_vec())
            }
            ValueKind::I16 { minimum, maximum } => {
                if value < i64::from(*minimum) || value > i64::from(*maximum) {
                    bail!(
                        "{} goes from {minimum} to {maximum}, so {value} is out of range",
                        self.key
                    );
                }
                Ok((value as i16).to_le_bytes().to_vec())
            }
            ValueKind::Switch { on } => match value {
                0 => Ok(vec![0]),
                1 => Ok(vec![*on]),
                _ => bail!("{} is 1 for on or 0 for off, not {value}", self.key),
            },
            ValueKind::MenuBits {
                len,
                offset,
                mask,
                items,
            } => {
                let Some(item) = items.iter().find(|item| i64::from(item.value) == value) else {
                    bail!("{} has no menu item {value}", self.key);
                };
                if current.len() != usize::from(*len) {
                    bail!(
                        "{} read back {} bytes, but it's {len} bytes long",
                        self.key,
                        current.len()
                    );
                }
                let mut bytes = current.to_vec();
                bytes[*offset] = (bytes[*offset] & !mask) | (item.value & mask);
                Ok(bytes)
            }
            ValueKind::Flag { len, offset, mask } => {
                if current.len() != usize::from(*len) {
                    bail!(
                        "{} read back {} bytes, but it's {len} bytes long",
                        self.key,
                        current.len()
                    );
                }
                let mut bytes = current.to_vec();
                match value {
                    0 => bytes[*offset] &= !mask,
                    1 => bytes[*offset] |= mask,
                    _ => bail!("{} is 1 for on or 0 for off, not {value}", self.key),
                }
                Ok(bytes)
            }
        }
    }

    fn decode(&self, bytes: &[u8]) -> Result<i64> {
        match (&self.value, bytes) {
            (ValueKind::Menu { .. }, [byte]) => Ok(i64::from(*byte)),
            (ValueKind::Switch { .. }, [byte]) => Ok(i64::from(*byte != 0)),
            (
                ValueKind::MenuBits {
                    len, offset, mask, ..
                },
                bytes,
            ) if bytes.len() == usize::from(*len) => Ok(i64::from(bytes[*offset] & mask)),
            (ValueKind::Flag { len, offset, mask }, bytes) if bytes.len() == usize::from(*len) => {
                Ok(i64::from(bytes[*offset] & mask == *mask))
            }
            (ValueKind::U16 { .. }, [low, high]) => {
                Ok(i64::from(u16::from_le_bytes([*low, *high])))
            }
            (ValueKind::I16 { .. }, [low, high]) => {
                Ok(i64::from(i16::from_le_bytes([*low, *high])))
            }
            _ => bail!(
                "{} read back {} bytes, which doesn't fit its type",
                self.key,
                bytes.len()
            ),
        }
    }
}

/// Returns the backend for a camera, if we have one.
pub fn for_camera(camera: &Camera) -> Option<&'static Backend> {
    let id = camera.usb.id;
    BACKENDS
        .iter()
        .copied()
        .find(|backend| backend.vendor_id == id.vendor && backend.product_ids.contains(&id.product))
}

const BACKENDS: &[&Backend] = &[&insta360::BACKEND, &logitech::BACKEND];

/// Reads a vendor control's current value.
pub fn read(device: &VideoDevice, camera: &Camera, control: &VendorControl) -> Result<i64> {
    let unit = unit_id(camera, control)?;
    let len = control.value.len();
    let bytes = device
        .xu_get(unit, control.selector, Get::Current, len)
        .with_context(|| format!("couldn't read {} from {}", control.key, camera.name()))?;
    control.decode(&bytes)
}

/// Writes a vendor control, after checking that the selector isn't forbidden
/// and that the camera agrees about its length. Doesn't check whether the
/// control is verified on this camera; callers decide that.
pub fn write(
    device: &VideoDevice,
    camera: &Camera,
    backend: &Backend,
    control: &VendorControl,
    value: i64,
) -> Result<()> {
    if let Some(forbidden) = backend
        .forbidden
        .iter()
        .find(|forbidden| forbidden.covers(control.unit, control.selector))
    {
        // A mistake in a backend's tables, which the tests should catch.
        bail!(
            "refusing to write {}: unit {} selector {} is forbidden ({})",
            control.key,
            control.unit,
            control.selector,
            forbidden.reason
        );
    }

    let unit = unit_id(camera, control)?;
    let camera_len = device.xu_len(unit, control.selector).with_context(|| {
        format!(
            "couldn't ask {} the length of {}",
            camera.name(),
            control.key
        )
    })?;
    if camera_len != control.value.len() {
        bail!(
            "refusing to write {}: {} says it's {camera_len} bytes long, but we expect {}",
            control.key,
            camera.name(),
            control.value.len()
        );
    }

    // Kinds that change part of a record need the rest of it as it is now.
    let current = match control.value {
        ValueKind::MenuBits { .. } | ValueKind::Flag { .. } => device
            .xu_get(unit, control.selector, Get::Current, camera_len)
            .with_context(|| format!("couldn't read {} from {}", control.key, camera.name()))?,
        _ => Vec::new(),
    };
    let bytes = control.encode(value, &current)?;
    device
        .xu_set(unit, control.selector, &bytes)
        .with_context(|| format!("couldn't set {} on {}", control.key, camera.name()))
}

/// Finds the ID of the control's unit on this camera.
fn unit_id(camera: &Camera, control: &VendorControl) -> Result<u8> {
    let unit = camera
        .video_control
        .as_ref()
        .and_then(|video_control| video_control.extension_unit(control.unit));
    match unit {
        Some(unit) => Ok(unit.id),
        None => bail!(
            "{} has no extension unit {} for {}",
            camera.name(),
            control.unit,
            control.key
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn led_mode() -> &'static VendorControl {
        logitech::BACKEND
            .controls
            .iter()
            .find(|control| control.key == "led_mode")
            .unwrap()
    }

    #[test]
    fn menu_bits_change_only_their_bits() {
        // The C920's LED record as it comes, with the mode on auto (3).
        let current = [0x01, 0xf3, 0x01, 0x00, 0x03];
        let bytes = led_mode().encode(0, &current).unwrap();
        assert_eq!(bytes, [0x01, 0xf0, 0x01, 0x00, 0x03]);
        assert_eq!(led_mode().decode(&bytes).unwrap(), 0);
        assert_eq!(led_mode().decode(&current).unwrap(), 3);
    }

    fn insta360_control(key: &str) -> &'static VendorControl {
        insta360::BACKEND
            .controls
            .iter()
            .find(|control| control.key == key)
            .unwrap()
    }

    #[test]
    fn flags_change_only_their_bit() {
        // The Link 2C Pro's feature switches as they came: HDR (bit 2),
        // startup settings (6) and tracking (7 and 8) on.
        let current = [0xc4, 0x01];
        let hdr = insta360_control("hdr");
        let mirror = insta360_control("mirror");
        let flip = insta360_control("flip");
        assert_eq!(hdr.decode(&current).unwrap(), 1);
        assert_eq!(mirror.decode(&current).unwrap(), 0);
        assert_eq!(hdr.encode(0, &current).unwrap(), [0xc0, 0x01]);
        assert_eq!(mirror.encode(1, &current).unwrap(), [0xcc, 0x01]);
        assert_eq!(flip.encode(1, &current).unwrap(), [0xc4, 0x11]);
        assert!(hdr.encode(2, &current).is_err());
        assert!(hdr.encode(1, &[0xc4]).is_err());
    }

    #[test]
    fn menu_bits_refuse_a_record_of_the_wrong_length() {
        assert!(led_mode().encode(1, &[0x01, 0x03]).is_err());
        assert!(led_mode().decode(&[0x01, 0x03]).is_err());
    }

    #[test]
    fn a_unit_wide_forbidden_entry_covers_every_selector() {
        let forbidden = &logitech::BACKEND.forbidden[0];
        assert!(forbidden.covers(logitech::UNIT_DEBUG, 1));
        assert!(forbidden.covers(logitech::UNIT_DEBUG, 31));
        assert!(!forbidden.covers(logitech::UNIT_PERIPHERAL, 9));
    }

    #[test]
    fn no_backend_has_a_control_on_a_forbidden_selector() {
        for backend in BACKENDS {
            for control in backend.controls {
                let forbidden = backend
                    .forbidden
                    .iter()
                    .find(|forbidden| forbidden.covers(control.unit, control.selector));
                assert!(
                    forbidden.is_none(),
                    "{} control {} is on a forbidden selector",
                    backend.name,
                    control.key
                );
            }
        }
    }

    #[test]
    fn control_keys_are_unique_within_a_backend() {
        for backend in BACKENDS {
            for (index, control) in backend.controls.iter().enumerate() {
                let later = &backend.controls[index + 1..];
                assert!(
                    later.iter().all(|other| other.key != control.key),
                    "{} has two controls named {}",
                    backend.name,
                    control.key
                );
            }
        }
    }
}
