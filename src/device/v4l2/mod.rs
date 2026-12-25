//! Video4Linux2 ioctls on a camera's `/dev/video*` node.

mod controls;
mod events;
mod output;
mod stream;

pub use controls::{Control, ControlKind, MenuItem};
pub use events::ControlEvent;
pub use output::{Output, find_loopback_devices};
pub use stream::{Format, PixelFormat, Stream};

use std::ffi::CStr;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// An open V4L2 device node.
pub struct VideoDevice {
    file: File,
    path: PathBuf,
}

/// What a device node can do, from `VIDIOC_QUERYCAP`.
#[derive(Clone, Debug)]
pub struct Capability {
    pub driver: String,
    /// The driver's name for the device. uvcvideo builds this from the USB
    /// product and manufacturer strings, sometimes oddly ("Insta360 Link 2C
    /// Pro: Insta360 "), so prefer the USB strings where there are some.
    pub card: String,
    pub bus_info: String,
    /// `V4L2_CAP_*` flags for this node.
    pub device_caps: u32,
}

impl Capability {
    pub fn is_video_capture(&self) -> bool {
        self.device_caps & V4L2_CAP_VIDEO_CAPTURE != 0
    }

    pub fn is_metadata_capture(&self) -> bool {
        self.device_caps & V4L2_CAP_META_CAPTURE != 0
    }

    pub fn is_video_output(&self) -> bool {
        self.device_caps & V4L2_CAP_VIDEO_OUTPUT != 0
    }
}

impl VideoDevice {
    /// Opens a device node. Opening doesn't start streaming, but it may wake
    /// the camera from USB autosuspend.
    pub fn open(path: &Path) -> Result<VideoDevice> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(path)
            .with_context(|| format!("couldn't open {}", path.display()))?;
        Ok(VideoDevice {
            file,
            path: path.to_owned(),
        })
    }

    /// Writes `data` to the node with `write(2)`, as v4l2loopback takes
    /// frames from a producer.
    pub(super) fn write(&self, data: &[u8]) -> io::Result<usize> {
        use std::io::Write;
        (&self.file).write(data)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn capability(&self) -> Result<Capability> {
        let mut cap = v4l2_capability::default();
        // SAFETY: VIDIOC_QUERYCAP fills in a v4l2_capability, which is what
        // we pass.
        unsafe { self.ioctl(VIDIOC_QUERYCAP, &mut cap) }
            .with_context(|| format!("VIDIOC_QUERYCAP failed on {}", self.path.display()))?;
        Ok(Capability {
            driver: c_string(&cap.driver),
            card: c_string(&cap.card),
            bus_info: c_string(&cap.bus_info),
            device_caps: cap.device_caps,
        })
    }

    /// Calls `ioctl` on the device, retrying when interrupted by a signal.
    ///
    /// # Safety
    ///
    /// `T` must be the type the kernel expects for `request`.
    pub(crate) unsafe fn ioctl<T>(&self, request: libc::c_ulong, arg: &mut T) -> io::Result<()> {
        loop {
            // SAFETY: the caller promises `arg` has the type `request`
            // expects; the file descriptor is open for as long as `self`.
            let result = unsafe { libc::ioctl(self.file.as_raw_fd(), request as _, arg as *mut T) };
            if result != -1 {
                return Ok(());
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }
}

pub(crate) fn c_string(bytes: &[u8]) -> String {
    match CStr::from_bytes_until_nul(bytes) {
        Ok(string) => string.to_string_lossy().into_owned(),
        Err(_) => String::from_utf8_lossy(bytes).into_owned(),
    }
}

// ioctl request numbers, as the kernel's _IOC macros build them. This is the
// generic layout, which x86_64 and aarch64 both use.
const IOC_WRITE: libc::c_ulong = 1;
const IOC_READ: libc::c_ulong = 2;

const fn ioc(direction: libc::c_ulong, kind: u8, number: u8, size: usize) -> libc::c_ulong {
    (direction << 30)
        | ((size as libc::c_ulong) << 16)
        | ((kind as libc::c_ulong) << 8)
        | number as libc::c_ulong
}

pub(crate) const fn ior<T>(kind: u8, number: u8) -> libc::c_ulong {
    ioc(IOC_READ, kind, number, size_of::<T>())
}

pub(crate) const fn iow<T>(kind: u8, number: u8) -> libc::c_ulong {
    ioc(IOC_WRITE, kind, number, size_of::<T>())
}

pub(crate) const fn iowr<T>(kind: u8, number: u8) -> libc::c_ulong {
    ioc(IOC_READ | IOC_WRITE, kind, number, size_of::<T>())
}

const V4L2_CAP_VIDEO_CAPTURE: u32 = 0x0000_0001;
const V4L2_CAP_VIDEO_OUTPUT: u32 = 0x0000_0002;
const V4L2_CAP_META_CAPTURE: u32 = 0x0080_0000;

const VIDIOC_QUERYCAP: libc::c_ulong = ior::<v4l2_capability>(b'V', 0);

#[repr(C)]
#[derive(Default)]
#[allow(non_camel_case_types)]
struct v4l2_capability {
    driver: [u8; 16],
    card: [u8; 32],
    bus_info: [u8; 32],
    version: u32,
    capabilities: u32,
    device_caps: u32,
    reserved: [u32; 3],
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn querycap_number_matches_the_kernel() {
        // VIDIOC_QUERYCAP from <linux/videodev2.h> on x86_64 and aarch64.
        assert_eq!(VIDIOC_QUERYCAP, 0x8068_5600);
    }
}
