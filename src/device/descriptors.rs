//! UVC descriptors, as the kernel exposes them in a USB device's `descriptors`
//! file in sysfs.
//!
//! We read these to find a camera's units: above all its extension units,
//! which carry the vendor-specific controls and are identified by GUID. Unit
//! IDs differ between models, so backends look units up by GUID and use the
//! ID from here when they send a request.

use std::fmt;

use anyhow::{Result, bail};

/// The video control interface of one camera function in a USB device: the
/// UVC version and the units and terminals it describes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VideoControl {
    /// `bInterfaceNumber` of the video control interface. A video node's
    /// interface in sysfs has the same number.
    pub interface: u8,
    /// `bcdUVC`, such as 0x0110 for UVC 1.1.
    pub uvc_version: u16,
    pub camera_terminals: Vec<CameraTerminal>,
    pub processing_units: Vec<ProcessingUnit>,
    pub extension_units: Vec<ExtensionUnit>,
}

impl VideoControl {
    /// Returns the extension unit with this GUID, if the camera has one.
    pub fn extension_unit(&self, guid: Guid) -> Option<&ExtensionUnit> {
        self.extension_units.iter().find(|unit| unit.guid == guid)
    }
}

/// An input terminal for the camera sensor, which holds the standard camera
/// controls (exposure, focus, zoom, pan and tilt).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CameraTerminal {
    pub id: u8,
    /// One bit per control the camera says it supports, as in the UVC
    /// specification's table for camera terminals.
    pub controls: Vec<u8>,
}

/// A processing unit, which holds the standard image controls (brightness,
/// contrast, white balance and so on).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessingUnit {
    pub id: u8,
    pub controls: Vec<u8>,
}

/// An extension unit, whose controls are defined by the vendor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionUnit {
    pub id: u8,
    pub guid: Guid,
    /// `bNumControls`, as the camera reports it. Cameras don't always agree
    /// with themselves here: the Insta360 Link 2C Pro says 11 and sets all 32
    /// bits of `controls`.
    pub num_controls: u8,
    /// One bit per control selector, starting with selector 1 at bit 0 of the
    /// first byte.
    pub controls: Vec<u8>,
}

impl ExtensionUnit {
    /// Returns the selectors whose bits are set in `controls`.
    pub fn selectors(&self) -> Vec<u8> {
        let mut selectors = Vec::new();
        for (byte_index, byte) in self.controls.iter().enumerate() {
            for bit in 0..8 {
                if byte & (1 << bit) != 0 {
                    // Selectors start at 1; selector 0 is reserved.
                    selectors.push((byte_index * 8 + bit + 1) as u8);
                }
            }
        }
        selectors
    }
}

/// A GUID as UVC descriptors store it: the first three fields little-endian,
/// the last eight bytes in order. This is what `lsusb` prints as, for example,
/// `{faf1672d-b71b-4793-8c91-7b1c9b7f95f8}`.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Guid([u8; 16]);

impl Guid {
    /// Builds a GUID from the fields in the order they're written, so a
    /// constant can be copied from `lsusb`'s output:
    /// `Guid::new(0xfaf1672d, 0xb71b, 0x4793, [0x8c, 0x91, 0x7b, ...])`.
    pub const fn new(data1: u32, data2: u16, data3: u16, data4: [u8; 8]) -> Guid {
        let a = data1.to_le_bytes();
        let b = data2.to_le_bytes();
        let c = data3.to_le_bytes();
        Guid([
            a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], data4[0], data4[1], data4[2], data4[3],
            data4[4], data4[5], data4[6], data4[7],
        ])
    }
}

impl fmt::Display for Guid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let b = &self.0;
        write!(
            f,
            "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-",
            b[3], b[2], b[1], b[0], b[5], b[4], b[7], b[6], b[8], b[9]
        )?;
        for byte in &b[10..] {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for Guid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Guid({self})")
    }
}

const DESCRIPTOR_CONFIGURATION: u8 = 0x02;
const DESCRIPTOR_INTERFACE: u8 = 0x04;
const DESCRIPTOR_CS_INTERFACE: u8 = 0x24;

const CLASS_VIDEO: u8 = 0x0e;
const SUBCLASS_VIDEO_CONTROL: u8 = 0x01;

const VC_HEADER: u8 = 0x01;
const VC_INPUT_TERMINAL: u8 = 0x02;
const VC_PROCESSING_UNIT: u8 = 0x05;
const VC_EXTENSION_UNIT: u8 = 0x06;

const TERMINAL_CAMERA: u16 = 0x0201;

/// Parses the contents of a USB device's `descriptors` file: the device
/// descriptor followed by its configurations. Returns every video control
/// interface in the first configuration, which is the one cameras run in.
///
/// Returns an error if a descriptor runs past the end of the data or is too
/// short for its type.
pub fn parse(bytes: &[u8]) -> Result<Vec<VideoControl>> {
    let mut interfaces = Vec::new();
    // Set while we're inside a video control interface.
    let mut current: Option<VideoControl> = None;
    let mut configurations_seen = 0;

    let mut offset = 0;
    while offset < bytes.len() {
        let length = bytes[offset] as usize;
        if length < 2 {
            bail!("USB descriptor at byte {offset} has length {length}, shorter than its header");
        }
        let Some(descriptor) = bytes.get(offset..offset + length) else {
            bail!(
                "USB descriptor at byte {offset} has length {length}, past the end of the data \
                 ({} bytes)",
                bytes.len()
            );
        };
        offset += length;

        match descriptor[1] {
            DESCRIPTOR_CONFIGURATION => {
                configurations_seen += 1;
                if configurations_seen > 1 {
                    break;
                }
            }
            DESCRIPTOR_INTERFACE => {
                if let Some(done) = current.take() {
                    interfaces.push(done);
                }
                let interface = field(descriptor, 2)?;
                let class = field(descriptor, 5)?;
                let subclass = field(descriptor, 6)?;
                // Alternate settings of the same interface repeat its
                // descriptor; only the first one carries the class
                // descriptors.
                let alternate = field(descriptor, 3)?;
                if class == CLASS_VIDEO && subclass == SUBCLASS_VIDEO_CONTROL && alternate == 0 {
                    current = Some(VideoControl {
                        interface,
                        uvc_version: 0,
                        camera_terminals: Vec::new(),
                        processing_units: Vec::new(),
                        extension_units: Vec::new(),
                    });
                }
            }
            DESCRIPTOR_CS_INTERFACE => {
                if let Some(video_control) = current.as_mut() {
                    parse_class_descriptor(video_control, descriptor)?;
                }
            }
            _ => {}
        }
    }
    if let Some(done) = current {
        interfaces.push(done);
    }
    Ok(interfaces)
}

fn parse_class_descriptor(video_control: &mut VideoControl, descriptor: &[u8]) -> Result<()> {
    match field(descriptor, 2)? {
        VC_HEADER => {
            video_control.uvc_version =
                u16::from_le_bytes([field(descriptor, 3)?, field(descriptor, 4)?]);
        }
        VC_INPUT_TERMINAL => {
            let terminal_type = u16::from_le_bytes([field(descriptor, 4)?, field(descriptor, 5)?]);
            if terminal_type == TERMINAL_CAMERA {
                video_control.camera_terminals.push(CameraTerminal {
                    id: field(descriptor, 3)?,
                    controls: sized_bitmap(descriptor, 14)?,
                });
            }
        }
        VC_PROCESSING_UNIT => {
            video_control.processing_units.push(ProcessingUnit {
                id: field(descriptor, 3)?,
                controls: sized_bitmap(descriptor, 7)?,
            });
        }
        VC_EXTENSION_UNIT => {
            let mut guid = [0; 16];
            guid.copy_from_slice(slice(descriptor, 4, 16)?);
            let source_count = field(descriptor, 21)? as usize;
            video_control.extension_units.push(ExtensionUnit {
                id: field(descriptor, 3)?,
                guid: Guid(guid),
                num_controls: field(descriptor, 20)?,
                controls: sized_bitmap(descriptor, 22 + source_count)?,
            });
        }
        _ => {}
    }
    Ok(())
}

/// Reads a control bitmap that starts with its size in bytes.
fn sized_bitmap(descriptor: &[u8], size_offset: usize) -> Result<Vec<u8>> {
    let size = field(descriptor, size_offset)? as usize;
    Ok(slice(descriptor, size_offset + 1, size)?.to_vec())
}

fn field(descriptor: &[u8], offset: usize) -> Result<u8> {
    Ok(slice(descriptor, offset, 1)?[0])
}

fn slice(descriptor: &[u8], offset: usize, length: usize) -> Result<&[u8]> {
    match descriptor.get(offset..offset + length) {
        Some(bytes) => Ok(bytes),
        None => bail!(
            "UVC descriptor of type {:#04x} is {} bytes long, too short to hold bytes {offset} to {}",
            descriptor.get(2).copied().unwrap_or(0),
            descriptor.len(),
            offset + length - 1,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INSTA360: &[u8] = include_bytes!("../../tests/fixtures/insta360-link-2c-pro.descriptors");
    const C920: &[u8] = include_bytes!("../../tests/fixtures/logitech-c920.descriptors");

    #[test]
    fn guid_displays_like_lsusb() {
        let guid = Guid::new(
            0xfaf1672d,
            0xb71b,
            0x4793,
            [0x8c, 0x91, 0x7b, 0x1c, 0x9b, 0x7f, 0x95, 0xf8],
        );
        assert_eq!(guid.to_string(), "faf1672d-b71b-4793-8c91-7b1c9b7f95f8");
    }

    #[test]
    fn parses_insta360_link_2c_pro() {
        let interfaces = parse(INSTA360).unwrap();
        assert_eq!(interfaces.len(), 1);
        let vc = &interfaces[0];
        assert_eq!(vc.interface, 0);
        assert_eq!(vc.uvc_version, 0x0110);

        assert_eq!(vc.camera_terminals.len(), 1);
        assert_eq!(vc.camera_terminals[0].controls, [0x20, 0x7a, 0x02]);
        assert_eq!(vc.processing_units.len(), 1);
        assert_eq!(vc.processing_units[0].id, 5);

        let units: Vec<(u8, String)> = vc
            .extension_units
            .iter()
            .map(|unit| (unit.id, unit.guid.to_string()))
            .collect();
        assert_eq!(
            units,
            [
                (9, "faf1672d-b71b-4793-8c91-7b1c9b7f95f8".to_string()),
                (10, "e307e649-4618-a3ff-82fc-2d8b5f216773".to_string()),
                (11, "a8bd5df2-1a98-474e-8dd0-d92672d194fa".to_string()),
            ]
        );
        let unit = &vc.extension_units[0];
        assert_eq!(unit.num_controls, 11);
        assert_eq!(unit.selectors(), (1..=32).collect::<Vec<u8>>());
    }

    #[test]
    fn parses_logitech_c920() {
        let interfaces = parse(C920).unwrap();
        assert_eq!(interfaces.len(), 1);
        let vc = &interfaces[0];
        assert_eq!(vc.uvc_version, 0x0100);
        assert_eq!(vc.camera_terminals[0].controls, [0x2e, 0x0a, 0x02]);
        assert_eq!(vc.processing_units[0].id, 3);

        let ids: Vec<u8> = vc.extension_units.iter().map(|unit| unit.id).collect();
        assert_eq!(ids, [6, 8, 9, 10, 11, 12]);

        // Unit 11's bitmap is 0x00 0x41: bits 0 and 6 of the second byte.
        let unit = vc
            .extension_unit(Guid::new(
                0xffe52d21,
                0x8030,
                0x4e2c,
                [0x82, 0xd9, 0xf5, 0x87, 0xd0, 0x05, 0x40, 0xbd],
            ))
            .unwrap();
        assert_eq!(unit.id, 11);
        assert_eq!(unit.selectors(), [9, 15]);
    }

    #[test]
    fn rejects_truncated_descriptors() {
        let truncated = &INSTA360[..100];
        assert!(parse(truncated).is_err());
    }
}
