use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, bail};

use iris::device;
use iris::device::v4l2::{PixelFormat, Stream};

use super::open_capture_node;

pub(crate) fn snapshot(
    name: &str,
    file: &Path,
    (width, height): (u32, u32),
    skip: u32,
) -> Result<()> {
    let camera = device::find_camera(name)?;
    let device = open_capture_node(&camera)?;
    let mut stream = Stream::start(&device, PixelFormat::MJPEG, width, height)?;
    let format = stream.format();
    let timeout = Duration::from_secs(5);
    let mut frame = None;
    for _ in 0..=skip {
        frame = stream.next_frame(timeout)?;
        if frame.is_none() {
            bail!("{} sent no frame within {timeout:?}", camera.name());
        }
    }
    // unwrap(): the loop runs at least once, and bails if it gets no frame.
    let frame = frame.unwrap();
    std::fs::write(file, &frame).with_context(|| format!("couldn't write {}", file.display()))?;
    println!(
        "Saved a {}x{} frame from {} to {}",
        format.width,
        format.height,
        camera.name(),
        file.display()
    );
    Ok(())
}

/// Parses a frame size such as `1920x1080`.
pub(crate) fn parse_size(text: &str) -> Result<(u32, u32), String> {
    let parsed = text
        .split_once('x')
        .and_then(|(width, height)| Some((width.parse().ok()?, height.parse().ok()?)));
    parsed.ok_or_else(|| format!("{text:?} isn't a size like 1920x1080"))
}
