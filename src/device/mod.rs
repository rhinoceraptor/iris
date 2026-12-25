//! Cameras: finding them, reading their USB descriptors, and talking to them
//! through V4L2 and the UVC driver.

pub mod descriptors;
pub mod hotplug;
pub mod uvc;
pub mod v4l2;

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use descriptors::VideoControl;
use v4l2::VideoDevice;

/// A UVC camera: one camera function of a USB device, with its device nodes.
#[derive(Clone, Debug)]
pub struct Camera {
    pub usb: UsbDevice,
    /// The camera's video control interface, from the USB descriptors. `None`
    /// if the descriptors couldn't be read or don't describe the interface,
    /// in which case the camera's standard controls still work through V4L2
    /// but no backend can reach its extension units.
    pub video_control: Option<VideoControl>,
    /// The camera's `/dev/video*` nodes, in order of their number.
    pub nodes: Vec<Node>,
}

impl Camera {
    /// The camera's name: the USB product string, or the driver's name for it
    /// if the device has no product string.
    pub fn name(&self) -> &str {
        match &self.usb.product {
            Some(product) => product,
            None => &self.nodes[0].name,
        }
    }

    /// Returns whether `name` refers to this camera: one of its device nodes,
    /// such as `/dev/video0`, or its USB ID, such as `2e1a:4c05`.
    pub fn answers_to(&self, name: &str) -> bool {
        let by_node = self.nodes.iter().any(|node| node.path == Path::new(name));
        by_node || self.usb.id.to_string() == name.to_ascii_lowercase()
    }

    /// Returns the node to capture video from, if the camera has one.
    pub fn capture_node(&self) -> Option<&Node> {
        self.nodes
            .iter()
            .find(|node| node.kind == NodeKind::VideoCapture)
    }
}

/// What we know about a camera's USB device from sysfs.
#[derive(Clone, Debug)]
pub struct UsbDevice {
    pub id: UsbId,
    /// `bcdDevice`, which vendors use as the firmware version.
    pub bcd_device: u16,
    pub manufacturer: Option<String>,
    pub product: Option<String>,
    /// The serial number string. Some cameras have none, such as the Insta360
    /// Link 2C Pro, whose serial number is only readable through its extension
    /// units.
    pub serial: Option<String>,
    /// The device's directory in sysfs, which identifies it while it stays
    /// plugged into the same port.
    pub sysfs_path: PathBuf,
}

impl UsbDevice {
    /// Returns `bcdDevice` written the usual way, such as "2.00".
    pub fn firmware_version(&self) -> String {
        format!("{:x}.{:02x}", self.bcd_device >> 8, self.bcd_device & 0xff)
    }
}

/// A USB vendor and product ID.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct UsbId {
    pub vendor: u16,
    pub product: u16,
}

impl fmt::Display for UsbId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04x}:{:04x}", self.vendor, self.product)
    }
}

/// One of a camera's `/dev/video*` nodes.
#[derive(Clone, Debug)]
pub struct Node {
    pub path: PathBuf,
    /// The driver's name for the device.
    pub name: String,
    pub kind: NodeKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeKind {
    /// The node to stream video from, and the one controls are set through.
    VideoCapture,
    /// UVC metadata (timestamps and the like) for the capture node's frames.
    Metadata,
    /// Anything else uvcvideo might register.
    Other,
}

/// Finds the UVC cameras plugged in, by looking in `/sys` and opening each
/// camera's device nodes to ask what they are.
///
/// Returns an error if sysfs can't be read, or if a camera's device node
/// can't be opened, such as when the user isn't allowed to.
pub fn list_cameras() -> Result<Vec<Camera>> {
    let found = find_in_sysfs(Path::new("/sys"), Path::new("/dev"))?;
    let mut cameras = Vec::new();
    for camera in found {
        let mut nodes = Vec::new();
        for node in camera.nodes {
            let device = VideoDevice::open(&node.path)?;
            let capability = device.capability()?;
            let kind = if capability.is_video_capture() {
                NodeKind::VideoCapture
            } else if capability.is_metadata_capture() {
                NodeKind::Metadata
            } else {
                NodeKind::Other
            };
            nodes.push(Node {
                path: node.path,
                name: node.name,
                kind,
            });
        }
        cameras.push(Camera {
            usb: camera.usb,
            video_control: camera.video_control,
            nodes,
        });
    }
    Ok(cameras)
}

/// Finds the camera that `name` refers to, from the cameras plugged in: a
/// device node such as `/dev/video0`, or a USB ID such as `2e1a:4c05`.
///
/// Returns an error if no camera matches, or if a USB ID matches more than
/// one camera.
pub fn find_camera(name: &str) -> Result<Camera> {
    let mut matching = list_cameras()?
        .into_iter()
        .filter(|camera| camera.answers_to(name));
    let Some(camera) = matching.next() else {
        bail!("no camera has the device node or USB ID {name:?}; `iris list` shows them");
    };
    if matching.next().is_some() {
        bail!("more than one camera has the USB ID {name}; name one by its device node");
    }
    Ok(camera)
}

/// A camera as found in sysfs, before its nodes have been opened.
#[derive(Debug)]
struct FoundCamera {
    usb: UsbDevice,
    video_control: Option<VideoControl>,
    nodes: Vec<FoundNode>,
}

#[derive(Debug)]
struct FoundNode {
    path: PathBuf,
    number: u32,
    name: String,
}

/// Finds the video nodes in `sys` that belong to the uvcvideo driver, and
/// groups them by camera. Takes the sysfs and devfs roots so tests can use a
/// fake tree.
fn find_in_sysfs(sys: &Path, dev: &Path) -> Result<Vec<FoundCamera>> {
    let class = sys.join("class/video4linux");
    let entries = match fs::read_dir(&class) {
        Ok(entries) => entries,
        // No V4L2 devices at all, and so no cameras.
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(error).with_context(|| format!("couldn't read {}", class.display()));
        }
    };

    let mut cameras: Vec<FoundCamera> = Vec::new();
    for entry in entries {
        let entry = entry.with_context(|| format!("couldn't read {}", class.display()))?;
        let file_name = entry.file_name();
        let Some(number) = file_name
            .to_str()
            .and_then(|name| name.strip_prefix("video"))
            .and_then(|number| number.parse::<u32>().ok())
        else {
            continue;
        };

        // The node's parent device is the USB interface uvcvideo bound to,
        // which is the camera's video control interface. Its parent is the
        // USB device.
        let node_dir = entry.path();
        let interface_dir = fs::canonicalize(node_dir.join("device"))
            .with_context(|| format!("couldn't resolve {}/device", node_dir.display()))?;
        if driver_name(&interface_dir).as_deref() != Some("uvcvideo") {
            continue;
        }
        let interface_number = read_hex_attribute(&interface_dir, "bInterfaceNumber")? as u8;
        let Some(usb_dir) = interface_dir.parent() else {
            continue;
        };

        let node = FoundNode {
            path: dev.join(&file_name),
            number,
            name: read_attribute(&node_dir, "name")?.unwrap_or_default(),
        };

        let existing = cameras.iter_mut().find(|camera| {
            camera.usb.sysfs_path == usb_dir
                && camera
                    .video_control
                    .as_ref()
                    .is_none_or(|vc| vc.interface == interface_number)
        });
        match existing {
            Some(camera) => camera.nodes.push(node),
            None => {
                let usb = read_usb_device(usb_dir)?;
                let video_control = read_video_control(usb_dir, interface_number);
                cameras.push(FoundCamera {
                    usb,
                    video_control,
                    nodes: vec![node],
                });
            }
        }
    }

    for camera in &mut cameras {
        camera.nodes.sort_by_key(|node| node.number);
    }
    cameras.sort_by_key(|camera| camera.nodes[0].number);
    Ok(cameras)
}

fn read_usb_device(dir: &Path) -> Result<UsbDevice> {
    let vendor = read_hex_attribute(dir, "idVendor")?;
    let product = read_hex_attribute(dir, "idProduct")?;
    Ok(UsbDevice {
        id: UsbId { vendor, product },
        bcd_device: read_hex_attribute(dir, "bcdDevice")?,
        manufacturer: read_attribute(dir, "manufacturer")?,
        product: read_attribute(dir, "product")?,
        serial: read_attribute(dir, "serial")?,
        sysfs_path: dir.to_owned(),
    })
}

/// Reads the USB descriptors and returns the video control interface with
/// this number. A camera is still usable without its descriptors, so this
/// returns `None` rather than an error if they can't be read or parsed.
fn read_video_control(usb_dir: &Path, interface: u8) -> Option<VideoControl> {
    let bytes = fs::read(usb_dir.join("descriptors")).ok()?;
    let interfaces = descriptors::parse(&bytes).ok()?;
    interfaces.into_iter().find(|vc| vc.interface == interface)
}

fn driver_name(device_dir: &Path) -> Option<String> {
    let target = fs::read_link(device_dir.join("driver")).ok()?;
    Some(target.file_name()?.to_string_lossy().into_owned())
}

/// Reads a sysfs attribute, without the trailing newline. Returns `None` if
/// the attribute doesn't exist or is empty, as with a USB device that has no
/// serial number.
fn read_attribute(dir: &Path, name: &str) -> Result<Option<String>> {
    let path = dir.join(name);
    match fs::read_to_string(&path) {
        Ok(value) => {
            let value = value.trim_end_matches('\n');
            if value.is_empty() {
                Ok(None)
            } else {
                Ok(Some(value.to_owned()))
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("couldn't read {}", path.display())),
    }
}

/// Reads a sysfs attribute that holds a hexadecimal number, such as
/// `idVendor`. Returns an error if it's missing or isn't a number.
fn read_hex_attribute(dir: &Path, name: &str) -> Result<u16> {
    let path = dir.join(name);
    let Some(value) = read_attribute(dir, name)? else {
        bail!("{} is missing or empty", path.display());
    };
    u16::from_str_radix(value.trim(), 16).with_context(|| {
        format!(
            "{} holds {value:?}, not a hexadecimal number",
            path.display()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    const INSTA360: &[u8] = include_bytes!("../../tests/fixtures/insta360-link-2c-pro.descriptors");

    /// Builds a USB device directory in a fake sysfs, with one interface bound
    /// to `driver`, and returns the interface's directory.
    fn add_usb_device(sys: &Path, port: &str, driver: &str, serial: &str) -> PathBuf {
        let usb_dir = sys.join("devices/usb1").join(port);
        let interface_dir = usb_dir.join(format!("{port}:1.0"));
        fs::create_dir_all(&interface_dir).unwrap();
        fs::write(usb_dir.join("idVendor"), "2e1a\n").unwrap();
        fs::write(usb_dir.join("idProduct"), "4c05\n").unwrap();
        fs::write(usb_dir.join("bcdDevice"), "0200\n").unwrap();
        fs::write(usb_dir.join("product"), "Insta360 Link 2C Pro\n").unwrap();
        fs::write(usb_dir.join("serial"), serial).unwrap();
        fs::write(usb_dir.join("descriptors"), INSTA360).unwrap();
        fs::write(interface_dir.join("bInterfaceNumber"), "00\n").unwrap();
        symlink(
            format!("../../bus/usb/drivers/{driver}"),
            interface_dir.join("driver"),
        )
        .unwrap();
        interface_dir
    }

    fn add_video_node(sys: &Path, interface_dir: &Path, number: u32) {
        let node_dir = interface_dir.join(format!("video4linux/video{number}"));
        fs::create_dir_all(&node_dir).unwrap();
        fs::write(node_dir.join("name"), "Insta360 Link 2C Pro: Insta360 \n").unwrap();
        symlink(interface_dir, node_dir.join("device")).unwrap();
        let class = sys.join("class/video4linux");
        fs::create_dir_all(&class).unwrap();
        symlink(&node_dir, class.join(format!("video{number}"))).unwrap();
    }

    #[test]
    fn groups_uvc_nodes_by_camera() {
        let root = tempfile::tempdir().unwrap();
        let sys = root.path();
        let first = add_usb_device(sys, "1-9.3", "uvcvideo", "\n");
        add_video_node(sys, &first, 1);
        add_video_node(sys, &first, 0);
        let second = add_usb_device(sys, "1-8.1", "uvcvideo", "93A71D4F\n");
        add_video_node(sys, &second, 2);
        add_video_node(sys, &second, 3);

        let cameras = find_in_sysfs(sys, Path::new("/dev")).unwrap();
        assert_eq!(cameras.len(), 2);

        let camera = &cameras[0];
        let paths: Vec<&Path> = camera
            .nodes
            .iter()
            .map(|node| node.path.as_path())
            .collect();
        assert_eq!(paths, [Path::new("/dev/video0"), Path::new("/dev/video1")]);
        assert_eq!(camera.usb.id.to_string(), "2e1a:4c05");
        assert_eq!(camera.usb.serial, None);
        assert_eq!(camera.usb.product.as_deref(), Some("Insta360 Link 2C Pro"));
        let video_control = camera.video_control.as_ref().unwrap();
        assert_eq!(video_control.extension_units.len(), 3);

        assert_eq!(cameras[1].usb.serial.as_deref(), Some("93A71D4F"));
    }

    #[test]
    fn skips_nodes_from_other_drivers() {
        let root = tempfile::tempdir().unwrap();
        let sys = root.path();
        let interface_dir = add_usb_device(sys, "1-2", "v4l2loopback", "\n");
        add_video_node(sys, &interface_dir, 0);

        let cameras = find_in_sysfs(sys, Path::new("/dev")).unwrap();
        assert!(cameras.is_empty());
    }

    #[test]
    fn firmware_version_reads_bcd() {
        let root = tempfile::tempdir().unwrap();
        let interface_dir = add_usb_device(root.path(), "1-9.3", "uvcvideo", "\n");
        let usb = read_usb_device(interface_dir.parent().unwrap()).unwrap();
        assert_eq!(usb.firmware_version(), "2.00");
    }
}
