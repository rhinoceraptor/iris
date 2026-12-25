//! Writing frames to a v4l2loopback device, which other apps then see as a
//! camera.
//!
//! v4l2loopback takes frames from a producer through plain `write(2)` once
//! the producer has set an output format, so there are no buffers to manage.
//! Loaded with `exclusive_caps=1` (which Chrome needs), the device only
//! offers capture to other apps while a producer has it open.

use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};

use super::VideoDevice;
use super::stream::{FormatUnion, V4L2_FIELD_ANY, VIDIOC_S_FMT, v4l2_format, v4l2_pix_format};
use super::{Format, PixelFormat};

const V4L2_BUF_TYPE_VIDEO_OUTPUT: u32 = 2;

/// The driver name v4l2loopback gives in `VIDIOC_QUERYCAP`.
const LOOPBACK_DRIVER: &str = "v4l2 loopback";

/// An open v4l2loopback device with its output format set.
pub struct Output {
    device: VideoDevice,
    format: Format,
}

impl Output {
    /// Opens `path` and sets its output format. For compressed formats such
    /// as MJPEG, `size_image` is the largest frame we'll write.
    pub fn open(
        path: &std::path::Path,
        pixel_format: PixelFormat,
        width: u32,
        height: u32,
        size_image: u32,
    ) -> Result<Output> {
        let device = VideoDevice::open(path)?;
        let capability = device.capability()?;
        if capability.driver != LOOPBACK_DRIVER {
            bail!(
                "{} is a {} device, not v4l2loopback",
                path.display(),
                capability.driver
            );
        }
        let bytes_per_line = if pixel_format == PixelFormat::YUYV {
            width * 2
        } else {
            0
        };
        let mut format = v4l2_format {
            type_: V4L2_BUF_TYPE_VIDEO_OUTPUT,
            fmt: FormatUnion {
                pix: v4l2_pix_format {
                    width,
                    height,
                    pixelformat: pixel_format.0,
                    field: V4L2_FIELD_ANY,
                    bytesperline: bytes_per_line,
                    sizeimage: size_image,
                    ..Default::default()
                },
            },
        };
        // SAFETY: VIDIOC_S_FMT takes a v4l2_format.
        unsafe { device.ioctl(VIDIOC_S_FMT, &mut format) }
            .with_context(|| format!("couldn't set the output format on {}", path.display()))?;
        // SAFETY: we asked for a video output format, so the driver filled
        // in `pix`.
        let pix = unsafe { format.fmt.pix };
        let format = Format {
            pixel_format: PixelFormat(pix.pixelformat),
            width: pix.width,
            height: pix.height,
            size_image: pix.sizeimage,
        };
        if format.pixel_format != pixel_format || format.width != width || format.height != height {
            bail!(
                "{} took {}x{} {} when we asked for {width}x{height} {pixel_format}",
                path.display(),
                format.width,
                format.height,
                format.pixel_format
            );
        }
        Ok(Output { device, format })
    }

    pub fn format(&self) -> Format {
        self.format
    }

    /// Writes one frame.
    pub fn write_frame(&self, frame: &[u8]) -> Result<()> {
        let written = self.device.write(frame).with_context(|| {
            format!("couldn't write a frame to {}", self.device.path().display())
        })?;
        if written != frame.len() {
            bail!(
                "{} took {written} bytes of a {}-byte frame",
                self.device.path().display(),
                frame.len()
            );
        }
        Ok(())
    }
}

/// Lists the v4l2loopback devices, by their `/dev` paths, in order.
pub fn find_loopback_devices() -> Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    let entries = match fs::read_dir("/sys/class/video4linux") {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(found),
        Err(error) => return Err(error).context("couldn't list /sys/class/video4linux"),
    };
    for entry in entries {
        let entry = entry.context("couldn't list /sys/class/video4linux")?;
        let name = entry.file_name();
        let path = PathBuf::from("/dev").join(&name);
        // Nodes we can't open (another user's, or a broken one) can't be
        // ours to write to either.
        let Ok(device) = VideoDevice::open(&path) else {
            continue;
        };
        if let Ok(capability) = device.capability()
            && capability.driver == LOOPBACK_DRIVER
        {
            found.push(path);
        }
    }
    // By number, so /dev/video10 comes after /dev/video9.
    found.sort_by_key(|path| {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        name.trim_start_matches("video")
            .parse::<u32>()
            .unwrap_or(u32::MAX)
    });
    Ok(found)
}
