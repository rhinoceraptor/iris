//! The live preview: a thread that streams from the camera, decodes each
//! frame, hands the newest to the window, and feeds the PipeWire virtual
//! camera while it's switched on.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};

use relm4::gtk::prelude::*;
use relm4::gtk::{gdk, glib};

use iris::decode::{self, Frame};
use iris::device::v4l2::{PixelFormat, Stream, VideoDevice};
use iris::output::pipewire::PipewireCamera;
use iris::pipeline::{Pipeline, Settings, lut};
use iris::vision::segmentation;

/// The frame size to stream at. The camera picks the nearest it has.
const WIDTH: u32 = 1920;
const HEIGHT: u32 = 1080;

/// The frame rate we tell PipeWire clients to expect.
const VIRTUAL_CAMERA_FPS: u32 = 30;

/// How long to wait for a frame before checking whether to stop.
const POLL_INTERVAL: Duration = Duration::from_millis(200);

/// How long the camera may go without sending a frame before we give up.
/// The Insta360 Link 2C Pro takes over a second to send its first.
const FRAME_TIMEOUT: Duration = Duration::from_secs(5);

/// A running preview. The thread stops when this is dropped.
pub struct Preview {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

/// How to run a preview.
pub struct Options {
    /// The virtual camera's name, as other apps show it.
    pub description: String,
    /// Whether to start with the virtual camera on.
    pub virtual_camera: bool,
    /// The software controls' settings, read for every frame.
    pub software: Arc<Mutex<Settings>>,
}

/// What the window and the preview thread share.
struct Shared {
    stop: AtomicBool,
    /// Whether the PipeWire virtual camera should be running.
    virtual_camera: AtomicBool,
    latest: Mutex<Option<gdk::Texture>>,
}

/// What the preview thread tells the window.
pub enum Event {
    /// A new frame is waiting in `Preview::take_frame`. Sent only when the
    /// previous frame has been taken, so a slow window skips frames rather
    /// than falling behind.
    FrameReady,
    /// The virtual camera couldn't start, with the reason. The preview goes
    /// on without it.
    VirtualCameraFailed(String),
    /// The GPU pipeline couldn't start, with the reason. Frames go on
    /// without software effects.
    PipelineFailed(String),
    /// The chosen LUT file couldn't be loaded, with the reason. Frames go on
    /// without it.
    LutFailed(String),
    /// Person segmentation couldn't start or run, with the reason. Frames go
    /// on without background blur.
    SegmentationFailed(String),
    /// Streaming stopped, with the reason.
    Failed(String),
}

impl Preview {
    /// Starts streaming from `device` on a new thread. `notify` is called
    /// from the thread.
    pub fn start(
        device: Arc<VideoDevice>,
        options: Options,
        notify: impl Fn(Event) + Send + 'static,
    ) -> Preview {
        let shared = Arc::new(Shared {
            stop: AtomicBool::new(false),
            virtual_camera: AtomicBool::new(options.virtual_camera),
            latest: Mutex::new(None),
        });
        let thread = {
            let shared = shared.clone();
            thread::spawn(move || {
                if let Err(error) = stream_frames(&device, &options, &shared, &notify) {
                    notify(Event::Failed(format!("{error:#}")));
                }
            })
        };
        Preview {
            shared,
            thread: Some(thread),
        }
    }

    /// Takes the newest frame, if one has arrived since the last call.
    pub fn take_frame(&self) -> Option<gdk::Texture> {
        // unwrap(): the lock is only poisoned if the preview thread panicked
        // while holding it, which would be a bug.
        self.shared.latest.lock().unwrap().take()
    }

    /// Switches the PipeWire virtual camera on or off. It starts or stops
    /// with the next frame.
    pub fn set_virtual_camera(&self, on: bool) {
        self.shared.virtual_camera.store(on, Ordering::Relaxed);
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            // The thread checks `stop` at least every POLL_INTERVAL.
            let _ = thread.join();
        }
    }
}

fn stream_frames(
    device: &VideoDevice,
    options: &Options,
    shared: &Shared,
    notify: &impl Fn(Event),
) -> anyhow::Result<()> {
    let mut stream = Stream::start(device, PixelFormat::MJPEG, WIDTH, HEIGHT)?;
    let format = stream.format();
    let mut decoded = Frame::default();
    let mut processed = Frame::default();
    // Made the first time a software control is changed. `None` inside
    // means it couldn't start, so we don't try again.
    let mut pipeline: Option<Option<Pipeline>> = None;
    // The LUT file ID last given to the pipeline, whether or not it loaded.
    let mut loaded_lut = 0;
    // Started when background blur is turned on, and stopped when it's
    // turned off.
    let mut segmentation: Option<segmentation::Worker> = None;
    // Set when segmentation failed, so we don't restart it on every frame.
    // Cleared when background blur is turned off.
    let mut segmentation_failed = false;
    let mut yuyv = Vec::new();
    let mut virtual_camera: Option<PipewireCamera> = None;
    // Set when starting the virtual camera failed, so we don't retry on every
    // frame. Cleared when it's switched off.
    let mut virtual_camera_failed = false;
    let mut last_frame = Instant::now();
    while !shared.stop.load(Ordering::Relaxed) {
        let Some(data) = stream.latest_frame(POLL_INTERVAL)? else {
            if last_frame.elapsed() > FRAME_TIMEOUT {
                bail!(
                    "{} sent no frame for {FRAME_TIMEOUT:?}",
                    device.path().display()
                );
            }
            continue;
        };
        last_frame = Instant::now();
        // A corrupt frame now and then is normal for MJPEG over USB, and
        // we've once seen a frame at the previous stream's size.
        if decode::mjpeg(&data, &mut decoded).is_err()
            || decoded.width != format.width
            || decoded.height != format.height
        {
            continue;
        }

        // Run the pipeline only when a software control is in use.
        let settings = *options.software.lock().unwrap();
        let mut frame = &decoded;
        if settings != Settings::default() {
            let pipeline = pipeline.get_or_insert_with(|| match Pipeline::new() {
                Ok(pipeline) => Some(pipeline),
                Err(error) => {
                    notify(Event::PipelineFailed(format!("{error:#}")));
                    None
                }
            });
            if let Some(pipeline) = pipeline {
                if settings.lut != loaded_lut {
                    loaded_lut = settings.lut;
                    match load_lut(settings.lut) {
                        Ok(lut) => pipeline.set_lut(lut.as_ref()),
                        Err(error) => {
                            pipeline.set_lut(None);
                            notify(Event::LutFailed(format!("{error:#}")));
                        }
                    }
                }
                if settings.background_blur > 0.0 && !segmentation_failed {
                    let worker = segmentation.get_or_insert_with(segmentation::Worker::start);
                    if let Some(error) = worker.take_failure() {
                        segmentation = None;
                        segmentation_failed = true;
                        pipeline.set_mask(None);
                        notify(Event::SegmentationFailed(error));
                    } else {
                        if worker.wants_frame() {
                            worker.give_frame(decoded.clone());
                        }
                        if let Some(mask) = worker.take_mask() {
                            pipeline.set_mask(Some(&mask));
                        }
                    }
                } else if settings.background_blur == 0.0 {
                    if segmentation.take().is_some() {
                        pipeline.set_mask(None);
                    }
                    segmentation_failed = false;
                }
                match pipeline.process(&decoded, &settings, &mut processed) {
                    Ok(()) => frame = &processed,
                    Err(error) => bail!("the frame pipeline failed: {error:#}"),
                }
            }
        }

        // Start or stop the virtual camera when the window asks, and start it
        // again if the frame size changed (9:16 switched on or off).
        let size = (frame.width, frame.height);
        if virtual_camera
            .as_ref()
            .is_some_and(|camera| camera.size() != size)
        {
            virtual_camera = None;
        }
        if !shared.virtual_camera.load(Ordering::Relaxed) {
            virtual_camera = None;
            virtual_camera_failed = false;
        } else if virtual_camera.is_none() && !virtual_camera_failed {
            match PipewireCamera::start(
                &options.description,
                frame.width,
                frame.height,
                VIRTUAL_CAMERA_FPS,
            ) {
                Ok(camera) => virtual_camera = Some(camera),
                Err(error) => {
                    virtual_camera_failed = true;
                    notify(Event::VirtualCameraFailed(format!("{error:#}")));
                }
            }
        }
        if let Some(camera) = &virtual_camera {
            decode::rgba_to_yuyv(frame, &mut yuyv);
            camera.send_frame(yuyv.clone());
        }

        let texture = gdk::MemoryTexture::new(
            frame.width as i32,
            frame.height as i32,
            gdk::MemoryFormat::R8g8b8a8,
            &glib::Bytes::from(&frame.pixels),
            frame.width as usize * 4,
        );
        let was_empty = shared
            .latest
            .lock()
            .unwrap()
            .replace(texture.upcast())
            .is_none();
        if was_empty {
            notify(Event::FrameReady);
        }
    }
    Ok(())
}

/// Loads the LUT file with this ID, or none for 0.
fn load_lut(id: u32) -> anyhow::Result<Option<lut::Lut>> {
    if id == 0 {
        return Ok(None);
    }
    let directory = lut::directory()?;
    let file = lut::list(&directory)
        .into_iter()
        .find(|file| file.id == id)
        .with_context(|| format!("it's no longer in {}", directory.display()))?;
    let text = std::fs::read_to_string(&file.path)
        .with_context(|| format!("couldn't read {}", file.path.display()))?;
    let lut = lut::Lut::parse_cube(&text).with_context(|| file.path.display().to_string())?;
    Ok(Some(lut))
}
