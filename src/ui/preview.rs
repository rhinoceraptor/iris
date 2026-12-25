//! The live preview: a thread that streams from the camera and hands the
//! newest frame to the window.
//!
//! For now the thread decodes MJPEG with GTK's own image loader, which is
//! enough for a 720p preview. Decoding will move into the engine's pipeline
//! once there is one.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::bail;

use relm4::gtk::{gdk, glib};

use iris::device::v4l2::{PixelFormat, Stream, VideoDevice};

/// The preview's frame size. The camera picks the nearest it has.
const WIDTH: u32 = 1280;
const HEIGHT: u32 = 720;

/// How long to wait for a frame before checking whether to stop.
const POLL_INTERVAL: Duration = Duration::from_millis(200);

/// How long the camera may go without sending a frame before we give up.
/// The Insta360 Link 2C Pro takes over a second to send its first.
const FRAME_TIMEOUT: Duration = Duration::from_secs(5);

/// A running preview. The thread stops when this is dropped.
pub struct Preview {
    stop: Arc<AtomicBool>,
    latest: Arc<Mutex<Option<gdk::Texture>>>,
    thread: Option<JoinHandle<()>>,
}

/// What the preview thread tells the window.
pub enum Event {
    /// A new frame is waiting in `Preview::take_frame`. Sent only when the
    /// previous frame has been taken, so a slow window skips frames rather
    /// than falling behind.
    FrameReady,
    /// Streaming stopped, with the reason.
    Failed(String),
}

impl Preview {
    /// Starts streaming from `device` on a new thread. `notify` is called from
    /// that thread.
    pub fn start(device: Arc<VideoDevice>, notify: impl Fn(Event) + Send + 'static) -> Preview {
        let stop = Arc::new(AtomicBool::new(false));
        let latest = Arc::new(Mutex::new(None));
        let thread = {
            let stop = stop.clone();
            let latest = latest.clone();
            thread::spawn(move || {
                if let Err(error) = stream_frames(&device, &stop, &latest, &notify) {
                    notify(Event::Failed(format!("{error:#}")));
                }
            })
        };
        Preview {
            stop,
            latest,
            thread: Some(thread),
        }
    }

    /// Takes the newest frame, if one has arrived since the last call.
    pub fn take_frame(&self) -> Option<gdk::Texture> {
        // unwrap(): the lock is only poisoned if the preview thread panicked
        // while holding it, which would be a bug.
        self.latest.lock().unwrap().take()
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            // The thread checks `stop` at least every POLL_INTERVAL.
            let _ = thread.join();
        }
    }
}

fn stream_frames(
    device: &VideoDevice,
    stop: &AtomicBool,
    latest: &Mutex<Option<gdk::Texture>>,
    notify: &impl Fn(Event),
) -> anyhow::Result<()> {
    let mut stream = Stream::start(device, PixelFormat::MJPEG, WIDTH, HEIGHT)?;
    let mut last_frame = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        let Some(frame) = stream.next_frame(POLL_INTERVAL)? else {
            if last_frame.elapsed() > FRAME_TIMEOUT {
                bail!(
                    "{} sent no frame for {FRAME_TIMEOUT:?}",
                    device.path().display()
                );
            }
            continue;
        };
        last_frame = Instant::now();
        let texture = match gdk::Texture::from_bytes(&glib::Bytes::from_owned(frame)) {
            Ok(texture) => texture,
            // A corrupt frame now and then is normal for MJPEG over USB.
            Err(_) => continue,
        };
        let was_empty = latest.lock().unwrap().replace(texture).is_none();
        if was_empty {
            notify(Event::FrameReady);
        }
    }
    Ok(())
}
