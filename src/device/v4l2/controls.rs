//! Standard V4L2 controls: the UVC camera terminal and processing unit
//! controls that uvcvideo maps for us, such as brightness, exposure and zoom.
//!
//! We use the original control ioctls (`VIDIOC_QUERYCTRL`, `VIDIOC_G_CTRL`,
//! `VIDIOC_S_CTRL`) rather than the extended ones. uvcvideo supports both, and
//! every control it maps fits in 32 bits.

use std::io;

use anyhow::{Context, Result};

use super::{VideoDevice, c_string, iowr};

/// A control a device node offers, from `VIDIOC_QUERYCTRL`.
#[derive(Clone, Debug)]
pub struct Control {
    pub id: u32,
    /// The driver's name for the control, such as "White Balance
    /// Temperature".
    pub name: String,
    pub kind: ControlKind,
    /// The driver's default value. Cameras don't always keep this in range:
    /// the Insta360 Link 2C Pro reports a default of 3 for its power line
    /// frequency menu, whose last item is 2.
    pub default: i32,
    /// `V4L2_CTRL_FLAG_*` flags.
    pub flags: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ControlKind {
    Integer {
        minimum: i32,
        maximum: i32,
        step: i32,
    },
    Boolean,
    /// A menu with named items. Indexes can have gaps: the C920's
    /// auto exposure menu has items 1 and 3.
    Menu {
        items: Vec<MenuItem>,
    },
    /// A menu whose items are numbers rather than names.
    IntegerMenu {
        items: Vec<MenuItem>,
    },
    /// An action that takes no value, such as resetting pan and tilt.
    Button,
    /// A type uvcvideo doesn't use for camera controls, kept so the control
    /// still shows up.
    Other {
        v4l2_type: u32,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuItem {
    pub index: u32,
    /// The item's name, or its number for an integer menu.
    pub label: String,
}

impl Control {
    /// Returns the control's name the way `v4l2-ctl` writes it, such as
    /// `white_balance_temperature`, for naming controls on the command line.
    pub fn key(&self) -> String {
        let mut key = String::new();
        for c in self.name.chars() {
            if c.is_ascii_alphanumeric() {
                key.push(c.to_ascii_lowercase());
            } else if !key.is_empty() && !key.ends_with('_') {
                key.push('_');
            }
        }
        while key.ends_with('_') {
            key.pop();
        }
        key
    }

    /// The control has no effect right now, usually because an automatic
    /// mode is on (manual exposure time while auto exposure is on).
    pub fn is_inactive(&self) -> bool {
        self.flags & V4L2_CTRL_FLAG_INACTIVE != 0
    }

    pub fn is_read_only(&self) -> bool {
        self.flags & V4L2_CTRL_FLAG_READ_ONLY != 0
    }

    pub fn is_write_only(&self) -> bool {
        self.flags & V4L2_CTRL_FLAG_WRITE_ONLY != 0
    }
}

impl VideoDevice {
    /// Lists the device's controls, leaving out disabled controls and the
    /// headings that group them into classes.
    pub fn controls(&self) -> Result<Vec<Control>> {
        let mut controls = Vec::new();
        let mut id = 0;
        loop {
            let mut query = v4l2_queryctrl {
                id: id | V4L2_CTRL_FLAG_NEXT_CTRL,
                ..Default::default()
            };
            // SAFETY: VIDIOC_QUERYCTRL takes a v4l2_queryctrl.
            match unsafe { self.ioctl(VIDIOC_QUERYCTRL, &mut query) } {
                Ok(()) => {}
                // EINVAL means there are no more controls.
                Err(error) if error.raw_os_error() == Some(libc::EINVAL) => break,
                Err(error) => {
                    return Err(error).with_context(|| {
                        format!("couldn't list the controls of {}", self.path().display())
                    });
                }
            }
            id = query.id;

            if query.flags & V4L2_CTRL_FLAG_DISABLED != 0
                || query.type_ == V4L2_CTRL_TYPE_CTRL_CLASS
            {
                continue;
            }
            let kind = match query.type_ {
                V4L2_CTRL_TYPE_INTEGER => ControlKind::Integer {
                    minimum: query.minimum,
                    maximum: query.maximum,
                    step: query.step,
                },
                V4L2_CTRL_TYPE_BOOLEAN => ControlKind::Boolean,
                V4L2_CTRL_TYPE_MENU => ControlKind::Menu {
                    items: self.menu_items(&query, MenuNames::Text)?,
                },
                V4L2_CTRL_TYPE_INTEGER_MENU => ControlKind::IntegerMenu {
                    items: self.menu_items(&query, MenuNames::Integer)?,
                },
                V4L2_CTRL_TYPE_BUTTON => ControlKind::Button,
                other => ControlKind::Other { v4l2_type: other },
            };
            controls.push(Control {
                id: query.id,
                name: c_string(&query.name),
                kind,
                default: query.default_value,
                flags: query.flags,
            });
        }
        Ok(controls)
    }

    /// Reads a control's current value.
    pub fn control(&self, id: u32) -> io::Result<i32> {
        let mut control = v4l2_control { id, value: 0 };
        // SAFETY: VIDIOC_G_CTRL takes a v4l2_control.
        unsafe { self.ioctl(VIDIOC_G_CTRL, &mut control) }?;
        Ok(control.value)
    }

    /// Sets a control. The driver clamps integers to the control's range and
    /// rounds them to its step; read the control back to see what it took.
    pub fn set_control(&self, id: u32, value: i32) -> io::Result<()> {
        let mut control = v4l2_control { id, value };
        // SAFETY: VIDIOC_S_CTRL takes a v4l2_control.
        unsafe { self.ioctl(VIDIOC_S_CTRL, &mut control) }
    }

    fn menu_items(&self, query: &v4l2_queryctrl, names: MenuNames) -> Result<Vec<MenuItem>> {
        let mut items = Vec::new();
        let first = query.minimum.max(0) as u32;
        let last = query.maximum.max(0) as u32;
        for index in first..=last {
            let mut menu = v4l2_querymenu {
                id: query.id,
                index,
                ..Default::default()
            };
            // SAFETY: VIDIOC_QUERYMENU takes a v4l2_querymenu.
            match unsafe { self.ioctl(VIDIOC_QUERYMENU, &mut menu) } {
                Ok(()) => {}
                // A gap in the menu.
                Err(error) if error.raw_os_error() == Some(libc::EINVAL) => continue,
                Err(error) => {
                    return Err(error).with_context(|| {
                        format!(
                            "couldn't read item {index} of the menu for control {:#x} on {}",
                            query.id,
                            self.path().display()
                        )
                    });
                }
            }
            let label = match names {
                MenuNames::Text => c_string(&menu.name),
                MenuNames::Integer => {
                    // For an integer menu the name field is a union holding an
                    // __s64 instead.
                    let mut value = [0u8; size_of::<i64>()];
                    value.copy_from_slice(&menu.name[..size_of::<i64>()]);
                    i64::from_ne_bytes(value).to_string()
                }
            };
            items.push(MenuItem { index, label });
        }
        Ok(items)
    }
}

enum MenuNames {
    Text,
    Integer,
}

const V4L2_CTRL_TYPE_INTEGER: u32 = 1;
const V4L2_CTRL_TYPE_BOOLEAN: u32 = 2;
const V4L2_CTRL_TYPE_MENU: u32 = 3;
const V4L2_CTRL_TYPE_BUTTON: u32 = 4;
const V4L2_CTRL_TYPE_CTRL_CLASS: u32 = 6;
const V4L2_CTRL_TYPE_INTEGER_MENU: u32 = 9;

const V4L2_CTRL_FLAG_DISABLED: u32 = 0x0001;
const V4L2_CTRL_FLAG_READ_ONLY: u32 = 0x0004;
pub(super) const V4L2_CTRL_FLAG_INACTIVE: u32 = 0x0010;
const V4L2_CTRL_FLAG_WRITE_ONLY: u32 = 0x0040;
const V4L2_CTRL_FLAG_NEXT_CTRL: u32 = 0x8000_0000;

const VIDIOC_G_CTRL: libc::c_ulong = iowr::<v4l2_control>(b'V', 27);
const VIDIOC_S_CTRL: libc::c_ulong = iowr::<v4l2_control>(b'V', 28);
const VIDIOC_QUERYCTRL: libc::c_ulong = iowr::<v4l2_queryctrl>(b'V', 36);
const VIDIOC_QUERYMENU: libc::c_ulong = iowr::<v4l2_querymenu>(b'V', 37);

#[repr(C)]
#[allow(non_camel_case_types)]
struct v4l2_control {
    id: u32,
    value: i32,
}

#[repr(C)]
#[derive(Default)]
#[allow(non_camel_case_types)]
struct v4l2_queryctrl {
    id: u32,
    type_: u32,
    name: [u8; 32],
    minimum: i32,
    maximum: i32,
    step: i32,
    default_value: i32,
    flags: u32,
    reserved: [u32; 2],
}

/// `struct v4l2_querymenu`, whose `name` is a union with an `__s64 value`.
/// The kernel's struct is packed; this one has no padding to pack.
#[repr(C)]
#[derive(Default)]
#[allow(non_camel_case_types)]
struct v4l2_querymenu {
    id: u32,
    index: u32,
    name: [u8; 32],
    reserved: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn control_named(name: &str) -> Control {
        Control {
            id: 0,
            name: name.to_string(),
            kind: ControlKind::Boolean,
            default: 0,
            flags: 0,
        }
    }

    #[test]
    fn key_matches_v4l2_ctl() {
        assert_eq!(
            control_named("White Balance, Automatic").key(),
            "white_balance_automatic"
        );
        assert_eq!(
            control_named("Focus, Automatic Continuous").key(),
            "focus_automatic_continuous"
        );
        assert_eq!(
            control_named("Exposure Time, Absolute").key(),
            "exposure_time_absolute"
        );
    }

    #[test]
    fn ioctl_numbers_match_the_kernel() {
        // From <linux/videodev2.h> on x86_64 and aarch64.
        assert_eq!(VIDIOC_G_CTRL, 0xc008_561b);
        assert_eq!(VIDIOC_S_CTRL, 0xc008_561c);
        assert_eq!(VIDIOC_QUERYCTRL, 0xc044_5624);
        assert_eq!(VIDIOC_QUERYMENU, 0xc02c_5625);
    }
}
