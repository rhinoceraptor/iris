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
    /// Standard V4L2 controls some models offer but ignore, which the GUI
    /// leaves out.
    pub ignored_standard: &'static [IgnoredStandard],
}

/// A standard control that does nothing on some of a backend's models.
#[derive(Debug)]
pub struct IgnoredStandard {
    /// The control's key, as `v4l2::Control::key` gives it.
    pub key: &'static str,
    pub product_ids: &'static [u16],
}

impl Backend {
    /// Returns whether the camera ignores the standard control `key`.
    pub fn ignores_standard(&self, camera: &Camera, key: &str) -> bool {
        self.ignored_standard.iter().any(|ignored| {
            ignored.key == key && ignored.product_ids.contains(&camera.usb.id.product)
        })
    }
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
    /// A condition on another control for this one to have any effect, such
    /// as manual exposure for ISO.
    pub active_when: Option<ActiveWhen>,
    /// The camera only takes a new value for this control while another
    /// control has a certain value; when it's active but that control has
    /// another value, `write` switches it over for the write and back.
    pub write_via: Option<WriteVia>,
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
    /// One axis of a digital crop, as a percentage: 0 is the left or top
    /// edge, 50 the centre. The camera reads back nonsense from the
    /// selector it's written to, so the position is read from `state`, and
    /// a write sends the whole crop record built from it.
    Crop {
        axis: CropAxis,
        state: &'static CropState,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CropAxis {
    Horizontal,
    Vertical,
}

/// Where a camera reports its digital crop, and how to write it.
///
/// The record written is 8 bytes: zoom (100 is 1×), the crop centre's x and
/// y (0 to 65535), all little-endian u16, then a move step and a zoom step,
/// which say how fast the camera glides to the new crop.
#[derive(Debug)]
pub struct CropState {
    /// The record that holds the live crop, read only.
    pub unit: Guid,
    pub selector: u8,
    pub len: u16,
    /// Byte offsets of the little-endian u16 zoom, x and y in it.
    pub zoom: usize,
    pub x: usize,
    pub y: usize,
    /// The step bytes to send.
    pub move_step: u8,
    pub zoom_step: u8,
}

impl CropState {
    /// Builds the 8-byte crop record from the state record, with one axis
    /// moved to `percent`.
    fn record(&self, state: &[u8], axis: CropAxis, percent: i64) -> Result<Vec<u8>> {
        if state.len() != usize::from(self.len) {
            bail!(
                "the crop state read back {} bytes, but it's {} bytes long",
                state.len(),
                self.len
            );
        }
        let field = |offset: usize| u16::from_le_bytes([state[offset], state[offset + 1]]);
        let zoom = field(self.zoom);
        let (mut x, mut y) = (field(self.x), field(self.y));
        let position = percent_to_u16(percent)?;
        match axis {
            CropAxis::Horizontal => x = position,
            CropAxis::Vertical => y = position,
        }
        let mut bytes = Vec::with_capacity(8);
        bytes.extend(zoom.to_le_bytes());
        bytes.extend(x.to_le_bytes());
        bytes.extend(y.to_le_bytes());
        bytes.extend([self.move_step, self.zoom_step]);
        Ok(bytes)
    }

    fn position(&self, state: &[u8], axis: CropAxis) -> Result<i64> {
        if state.len() != usize::from(self.len) {
            bail!(
                "the crop state read back {} bytes, but it's {} bytes long",
                state.len(),
                self.len
            );
        }
        let offset = match axis {
            CropAxis::Horizontal => self.x,
            CropAxis::Vertical => self.y,
        };
        let raw = u16::from_le_bytes([state[offset], state[offset + 1]]);
        Ok((i64::from(raw) * 100 + 32767) / 65535)
    }
}

fn percent_to_u16(percent: i64) -> Result<u16> {
    if !(0..=100).contains(&percent) {
        bail!("a crop position goes from 0 to 100%, so {percent} is out of range");
    }
    // 50% is 32767, the centre the camera itself uses.
    Ok(((percent * 65535 + 50) / 100) as u16)
}

/// A control of the same backend, and the value it must have while this
/// control is written.
#[derive(Debug)]
pub struct WriteVia {
    pub key: &'static str,
    pub value: i64,
}

/// A condition on another of the camera's controls, standard or vendor,
/// named by key.
#[derive(Debug)]
pub enum ActiveWhen {
    /// The control must have this value.
    Equals { key: &'static str, value: i64 },
    /// The control must have one of these values.
    OneOf {
        key: &'static str,
        values: &'static [i64],
    },
    /// The control must be above this value.
    Above { key: &'static str, value: i64 },
}

impl ActiveWhen {
    /// Returns whether the condition holds, given the other control's value,
    /// or `None` if it couldn't be read.
    pub fn holds(&self, value_of: impl Fn(&str) -> Option<i64>) -> bool {
        match *self {
            ActiveWhen::Equals { key, value } => value_of(key) == Some(value),
            ActiveWhen::OneOf { key, values } => {
                value_of(key).is_some_and(|now| values.contains(&now))
            }
            ActiveWhen::Above { key, value } => value_of(key).is_some_and(|now| now > value),
        }
    }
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
            ValueKind::Crop { .. } => 8,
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
            ValueKind::Crop { axis, state } => state.record(current, *axis, value),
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
            (ValueKind::Crop { axis, state }, bytes) => state.position(bytes, *axis),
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
    let bytes = match &control.value {
        ValueKind::Crop { state, .. } => read_crop_state(device, camera, control, state)?,
        _ => {
            let unit = unit_id(camera, control.unit, control.key)?;
            device
                .xu_get(unit, control.selector, Get::Current, control.value.len())
                .with_context(|| format!("couldn't read {} from {}", control.key, camera.name()))?
        }
    };
    control.decode(&bytes)
}

fn read_crop_state(
    device: &VideoDevice,
    camera: &Camera,
    control: &VendorControl,
    state: &CropState,
) -> Result<Vec<u8>> {
    let unit = unit_id(camera, state.unit, control.key)?;
    device
        .xu_get(unit, state.selector, Get::Current, state.len)
        .with_context(|| format!("couldn't read {} from {}", control.key, camera.name()))
}

/// Writes a vendor control, after checking that the selector isn't forbidden
/// and that the camera agrees about its length. Doesn't check whether the
/// control is verified on this camera; callers decide that.
///
/// A control with `write_via` may take three writes, spaced as the backend
/// asks: the other control to the value it needs, this one, and the other
/// back to what it was.
pub fn write(
    device: &VideoDevice,
    camera: &Camera,
    backend: &Backend,
    control: &VendorControl,
    value: i64,
) -> Result<()> {
    let Some(via) = &control.write_via else {
        return write_one(device, camera, backend, control, value);
    };
    let Some(other) = backend.controls.iter().find(|other| other.key == via.key) else {
        bail!(
            "{} is written through {}, which {} doesn't have",
            control.key,
            via.key,
            backend.name
        );
    };
    let was = read(device, camera, other)?;
    // While the control is inactive (ISO in automatic exposure, say) the
    // camera ignores it either way, so don't switch modes for nothing.
    let active = control
        .active_when
        .as_ref()
        .is_none_or(|condition| condition.holds(|key| (key == via.key).then_some(was)));
    if was == via.value || !active {
        return write_one(device, camera, backend, control, value);
    }
    write_one(device, camera, backend, other, via.value)?;
    std::thread::sleep(backend.write_spacing);
    let result = write_one(device, camera, backend, control, value);
    std::thread::sleep(backend.write_spacing);
    // Put the other control back even if this write failed.
    write_one(device, camera, backend, other, was)?;
    result
}

fn write_one(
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

    let unit = unit_id(camera, control.unit, control.key)?;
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
        ValueKind::Crop { state, .. } => read_crop_state(device, camera, control, state)?,
        _ => Vec::new(),
    };
    let bytes = control.encode(value, &current)?;
    device
        .xu_set(unit, control.selector, &bytes)
        .with_context(|| format!("couldn't set {} on {}", control.key, camera.name()))
}

/// Finds the ID of the control's unit on this camera.
fn unit_id(camera: &Camera, guid: Guid, key: &str) -> Result<u8> {
    let unit = camera
        .video_control
        .as_ref()
        .and_then(|video_control| video_control.extension_unit(guid));
    match unit {
        Some(unit) => Ok(unit.id),
        None => bail!("{} has no extension unit {guid} for {key}", camera.name(),),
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
    fn crop_writes_keep_the_other_axis_and_the_zoom() {
        // The Link 2C Pro's video mode record at zoom 200, crop centred,
        // as read on 2026-12-25 (firmware 2.00); only the bytes the crop
        // uses are filled in.
        let mut state = [0u8; 61];
        state[38..42].copy_from_slice(&[0xff, 0x7f, 0xff, 0x7f]);
        state[50..52].copy_from_slice(&[0xc8, 0x00]);
        let pan = insta360_control("digital_pan");
        let tilt = insta360_control("digital_tilt");
        assert_eq!(pan.decode(&state).unwrap(), 50);
        assert_eq!(tilt.decode(&state).unwrap(), 50);
        assert_eq!(
            pan.encode(100, &state).unwrap(),
            [0xc8, 0x00, 0xff, 0xff, 0xff, 0x7f, 20, 20]
        );
        assert_eq!(
            tilt.encode(0, &state).unwrap(),
            [0xc8, 0x00, 0xff, 0x7f, 0x00, 0x00, 20, 20]
        );
        // Where the camera clamped 80% at zoom 200.
        state[38..40].copy_from_slice(&[0x6f, 0xbd]);
        assert_eq!(pan.decode(&state).unwrap(), 74);
        assert!(pan.encode(101, &state).is_err());
        assert!(pan.encode(50, &state[..52]).is_err());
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
    fn write_via_names_a_menu_item_of_another_control() {
        for backend in BACKENDS {
            for control in backend.controls {
                let Some(via) = &control.write_via else {
                    continue;
                };
                let other = backend
                    .controls
                    .iter()
                    .find(|other| other.key == via.key)
                    .unwrap_or_else(|| panic!("{} has no control {}", backend.name, via.key));
                assert!(
                    other.write_via.is_none(),
                    "{} writes via {}",
                    other.key,
                    via.key
                );
                let ValueKind::Menu { items } = &other.value else {
                    panic!("{} should be a menu", other.key);
                };
                assert!(items.iter().any(|item| i64::from(item.value) == via.value));
            }
        }
    }

    #[test]
    fn one_of_holds_for_each_listed_value() {
        let condition = ActiveWhen::OneOf {
            key: "exposure_mode",
            values: &[1, 8],
        };
        assert!(condition.holds(|_| Some(8)));
        assert!(!condition.holds(|_| Some(2)));
        assert!(!condition.holds(|_| None));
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
