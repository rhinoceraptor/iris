use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Result, bail};

use iris::decode::{self, Frame};
use iris::device;
use iris::device::v4l2::{Output, PixelFormat, Stream, find_loopback_devices};
use iris::output::pipewire::PipewireCamera;

use super::open_capture_node;

/// How long to wait for a frame before giving up on the camera.
const FRAME_TIMEOUT: Duration = Duration::from_secs(5);

/// The frame rate we tell PipeWire clients to expect.
const PIPEWIRE_FPS: u32 = 30;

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

/// Sends a camera's video to a PipeWire camera node until interrupted,
/// decoding each MJPEG frame and converting it to YUY2.
pub(crate) fn pipewire_camera(name: &str, (width, height): (u32, u32)) -> Result<()> {
    let camera = device::find_camera(name)?;
    let device = open_capture_node(&camera)?;
    let mut stream = Stream::start(&device, PixelFormat::MJPEG, width, height)?;
    let format = stream.format();
    let output = PipewireCamera::start(
        &format!("iris: {}", camera.name()),
        format.width,
        format.height,
        PIPEWIRE_FPS,
    )?;
    println!(
        "Sending {}x{} from {} to the PipeWire camera \"iris\"; press Ctrl-C to stop",
        format.width,
        format.height,
        camera.name()
    );
    let mut frame = Frame::default();
    let mut wrong_size = 0;
    loop {
        let Some(data) = stream.next_frame(FRAME_TIMEOUT)? else {
            bail!("{} sent no frame within {FRAME_TIMEOUT:?}", camera.name());
        };
        // A corrupt frame now and then is normal for MJPEG over USB.
        if decode::mjpeg(&data, &mut frame).is_err() {
            continue;
        }
        // Once, right after a 1920x1080 stream, the Link 2C Pro's first frame
        // at 1280x720 decoded as 1920x1080. Skip any such frame rather than
        // send PipeWire a frame of the wrong size.
        if frame.width != format.width || frame.height != format.height {
            wrong_size += 1;
            eprintln!(
                "skipping frame {wrong_size}: {}x{} rather than {}x{}",
                frame.width, frame.height, format.width, format.height
            );
            continue;
        }
        let mut yuyv = Vec::new();
        decode::rgba_to_yuyv(&frame, &mut yuyv);
        output.send_frame(yuyv);
    }
}
