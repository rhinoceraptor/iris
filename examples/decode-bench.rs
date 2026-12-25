//! Measures how fast we decode a camera's MJPEG frames, and how long the GPU
//! pipeline takes with each.
//!
//! Usage: cargo run --release --example decode-bench -- CAMERA [WIDTHxHEIGHT] [FRAMES]
//!
//! Captures FRAMES frames first, then decodes each of them, so capture time
//! doesn't count.

use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use iris::decode::{self, Frame};
use iris::device::{self, v4l2::PixelFormat, v4l2::Stream, v4l2::VideoDevice};
use iris::pipeline::{Pipeline, Settings};

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let Some(name) = args.next() else {
        bail!("usage: decode-bench CAMERA [WIDTHxHEIGHT] [FRAMES]");
    };
    let size = args.next().unwrap_or_else(|| "3840x2160".to_string());
    let (width, height) = size
        .split_once('x')
        .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))
        .with_context(|| format!("{size:?} isn't a size like 3840x2160"))?;
    let count: usize = args.next().map_or(Ok(60), |n| n.parse())?;

    let camera = device::find_camera(&name)?;
    let node = camera
        .capture_node()
        .context("the camera has no capture node")?;
    let device = VideoDevice::open(&node.path)?;
    let mut frames = Vec::new();
    let format = {
        let mut stream = Stream::start(&device, PixelFormat::MJPEG, width, height)?;
        // Skip the first frames, while exposure settles.
        let mut skipped = 0;
        while frames.len() < count {
            let Some(frame) = stream.next_frame(Duration::from_secs(5))? else {
                bail!("{} sent no frame within 5 s", camera.name());
            };
            if skipped < 10 {
                skipped += 1;
            } else {
                frames.push(frame);
            }
        }
        stream.format()
    };
    let mean_size = frames.iter().map(Vec::len).sum::<usize>() / frames.len();
    println!(
        "{}: {} frames of {}x{} MJPEG, {} KiB each on average",
        camera.name(),
        frames.len(),
        format.width,
        format.height,
        mean_size / 1024
    );

    let mut frame = Frame::default();
    let mut times = Vec::new();
    for data in &frames {
        let start = Instant::now();
        decode::mjpeg(data, &mut frame)?;
        times.push(start.elapsed());
    }
    report("decoding on one thread", &mut times);

    let mut pipeline = Pipeline::new()?;
    let settings = Settings {
        mirror: true,
        zoom: 1.5,
        ..Default::default()
    };
    let mut output = Frame::default();
    let mut times = Vec::new();
    for data in &frames {
        decode::mjpeg(data, &mut frame)?;
        let start = Instant::now();
        pipeline.process(&frame, &settings, &mut output)?;
        times.push(start.elapsed());
    }
    report(
        &format!(
            "pipeline on {}, with upload and readback",
            pipeline.adapter_name
        ),
        &mut times,
    );
    Ok(())
}

fn report(what: &str, times: &mut [Duration]) {
    times.sort();
    let total: Duration = times.iter().sum();
    let mean = total / times.len() as u32;
    println!(
        "{what}: mean {:.1} ms ({:.0} fps), median {:.1} ms, slowest {:.1} ms",
        mean.as_secs_f64() * 1000.0,
        1.0 / mean.as_secs_f64(),
        times[times.len() / 2].as_secs_f64() * 1000.0,
        times[times.len() - 1].as_secs_f64() * 1000.0,
    );
}
