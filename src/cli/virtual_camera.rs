use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Result, bail};

use iris::device;
use iris::device::v4l2::{Output, PixelFormat, Stream, find_loopback_devices};

use super::open_capture_node;

/// How long to wait for a frame before giving up on the camera.
const FRAME_TIMEOUT: Duration = Duration::from_secs(5);

/// Passes a camera's MJPEG frames straight through to a v4l2loopback device
/// until interrupted.
pub(crate) fn virtual_camera(
    name: &str,
    output: Option<&Path>,
    (width, height): (u32, u32),
) -> Result<()> {
    let output_path = match output {
        Some(path) => path.to_path_buf(),
        None => first_loopback_device()?,
    };
    let camera = device::find_camera(name)?;
    let device = open_capture_node(&camera)?;
    let mut stream = Stream::start(&device, PixelFormat::MJPEG, width, height)?;
    let format = stream.format();
    let output = Output::open(
        &output_path,
        PixelFormat::MJPEG,
        format.width,
        format.height,
        format.size_image,
    )?;
    println!(
        "Sending {}x{} MJPEG from {} to {}; press Ctrl-C to stop",
        format.width,
        format.height,
        camera.name(),
        output_path.display()
    );
    loop {
        let Some(frame) = stream.next_frame(FRAME_TIMEOUT)? else {
            bail!("{} sent no frame within {FRAME_TIMEOUT:?}", camera.name());
        };
        output.write_frame(&frame)?;
    }
}

fn first_loopback_device() -> Result<PathBuf> {
    match find_loopback_devices()?.into_iter().next() {
        Some(path) => Ok(path),
        None => bail!(
            "found no v4l2loopback device; load the v4l2loopback module \
             (on NixOS, add it to boot.extraModulePackages and boot.kernelModules)"
        ),
    }
}
