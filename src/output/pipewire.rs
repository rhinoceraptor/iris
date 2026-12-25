//! A PipeWire camera node: a video source that the camera portal, browsers
//! and other PipeWire clients see as a camera, with no kernel module.
//!
//! PipeWire objects can't move between threads, so everything lives on a
//! thread of its own that runs PipeWire's main loop. Frames reach it over a
//! `pipewire::channel`; each one triggers the stream to send it, since the
//! stream drives its own timing.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};

use anyhow::{Context, Result, anyhow};
use pipewire as pw;
use pw::properties::properties;
use pw::spa;
use pw::spa::pod::{Object, Pod, Property, Value};
use pw::spa::utils::{Fraction, Rectangle};

/// A running PipeWire camera. The node goes away when this is dropped.
pub struct PipewireCamera {
    sender: pw::channel::Sender<Message>,
    thread: Option<JoinHandle<()>>,
    width: u32,
    height: u32,
}

enum Message {
    /// A YUY2 frame to send.
    Frame(Vec<u8>),
    Quit,
}

impl PipewireCamera {
    /// Creates a camera node called `description` (shown to users) that
    /// sends `width`×`height` YUY2 frames at up to `fps` frames a second.
    pub fn start(description: &str, width: u32, height: u32, fps: u32) -> Result<PipewireCamera> {
        let (sender, receiver) = pw::channel::channel();
        let (ready_sender, ready) = mpsc::channel();
        let description = description.to_string();
        let thread = thread::spawn(move || {
            let result = run(&description, width, height, fps, receiver, &ready_sender);
            // If the loop never started, `run` failed before saying it was
            // ready, so tell `start`.
            if let Err(error) = result {
                let _ = ready_sender.send(Err(error));
            }
        });
        match ready.recv() {
            Ok(Ok(())) => Ok(PipewireCamera {
                sender,
                thread: Some(thread),
                width,
                height,
            }),
            Ok(Err(error)) => {
                let _ = thread.join();
                Err(error)
            }
            Err(_) => {
                let _ = thread.join();
                Err(anyhow!("the PipeWire thread stopped before it was ready"))
            }
        }
    }

    /// The frame size given to `start`.
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Sends one YUY2 frame, of the size given to `start`. If PipeWire hasn't
    /// taken the last frame yet, this one replaces it.
    pub fn send_frame(&self, yuyv: Vec<u8>) {
        debug_assert_eq!(yuyv.len(), (self.width * self.height * 2) as usize);
        // Fails only if the thread has stopped, in which case there's no one
        // to show the frame to.
        let _ = self.sender.send(Message::Frame(yuyv));
    }
}

impl Drop for PipewireCamera {
    fn drop(&mut self) {
        let _ = self.sender.send(Message::Quit);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Runs on the PipeWire thread until told to quit. Sends `Ok` on `ready`
/// once the node exists.
fn run(
    description: &str,
    width: u32,
    height: u32,
    fps: u32,
    receiver: pw::channel::Receiver<Message>,
    ready: &mpsc::Sender<Result<()>>,
) -> Result<()> {
    pw::init();
    let main_loop = pw::main_loop::MainLoopRc::new(None).context("couldn't start PipeWire")?;
    let context = pw::context::ContextRc::new(&main_loop, None)
        .context("couldn't create a PipeWire context")?;
    let core = context
        .connect_rc(None)
        .context("couldn't connect to PipeWire; is it running?")?;
    let stream = pw::stream::StreamRc::new(
        core,
        "iris",
        properties! {
            *pw::keys::MEDIA_TYPE => "Video",
            *pw::keys::MEDIA_CATEGORY => "Capture",
            *pw::keys::MEDIA_ROLE => "Camera",
            *pw::keys::MEDIA_CLASS => "Video/Source",
            *pw::keys::NODE_NAME => "iris",
            *pw::keys::NODE_DESCRIPTION => description,
        },
    )
    .context("couldn't create a PipeWire stream")?;

    let stride = width * 2;
    // The newest frame, waiting for the stream to ask for it.
    let latest: Rc<RefCell<Option<Vec<u8>>>> = Rc::new(RefCell::new(None));
    let _listener = stream
        .add_local_listener_with_user_data(latest.clone())
        .param_changed(move |stream, _, id, param| {
            // Once a format is agreed, say what buffers we need.
            if id != spa::param::ParamType::Format.as_raw() || param.is_none() {
                return;
            }
            let buffers = serialize(buffers_param(stride, height));
            let mut params = [Pod::from_bytes(&buffers).unwrap()];
            let _ = stream.update_params(&mut params);
        })
        .process(move |stream, latest| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let Some(frame) = latest.borrow_mut().take() else {
                return;
            };
            let data = &mut buffer.datas_mut()[0];
            let size = match data.data() {
                Some(slice) => {
                    let size = frame.len().min(slice.len());
                    slice[..size].copy_from_slice(&frame[..size]);
                    size
                }
                None => 0,
            };
            let chunk = data.chunk_mut();
            *chunk.offset_mut() = 0;
            *chunk.stride_mut() = stride as i32;
            *chunk.size_mut() = size as u32;
        })
        .register()
        .context("couldn't listen to the PipeWire stream")?;

    let format = serialize(format_param(width, height, fps));
    let mut params = [Pod::from_bytes(&format).unwrap()];
    stream
        .connect(
            spa::utils::Direction::Output,
            None,
            pw::stream::StreamFlags::DRIVER | pw::stream::StreamFlags::MAP_BUFFERS,
            &mut params,
        )
        .context("couldn't connect the PipeWire stream")?;

    let _receiver = {
        let quit_loop = main_loop.clone();
        let stream = stream.clone();
        receiver.attach(main_loop.loop_(), move |message| match message {
            Message::Frame(frame) => {
                *latest.borrow_mut() = Some(frame);
                // Fails while nothing is connected, which is fine: the frame
                // waits for the next one.
                let _ = stream.trigger_process();
            }
            Message::Quit => quit_loop.quit(),
        })
    };
    let _ = ready.send(Ok(()));
    main_loop.run();
    Ok(())
}

/// The one format we offer: YUY2 at the camera's size and frame rate.
fn format_param(width: u32, height: u32, fps: u32) -> Object {
    spa::pod::object!(
        spa::utils::SpaTypes::ObjectParamFormat,
        spa::param::ParamType::EnumFormat,
        spa::pod::property!(
            spa::param::format::FormatProperties::MediaType,
            Id,
            spa::param::format::MediaType::Video
        ),
        spa::pod::property!(
            spa::param::format::FormatProperties::MediaSubtype,
            Id,
            spa::param::format::MediaSubtype::Raw
        ),
        spa::pod::property!(
            spa::param::format::FormatProperties::VideoFormat,
            Id,
            spa::param::video::VideoFormat::YUY2
        ),
        spa::pod::property!(
            spa::param::format::FormatProperties::VideoSize,
            Rectangle,
            Rectangle { width, height }
        ),
        spa::pod::property!(
            spa::param::format::FormatProperties::VideoFramerate,
            Fraction,
            Fraction { num: fps, denom: 1 }
        ),
    )
}

/// Buffers big enough for one frame each.
fn buffers_param(stride: u32, height: u32) -> Object {
    let int = |key: u32, value: u32| Property::new(key, Value::Int(value as i32));
    Object {
        type_: spa::sys::SPA_TYPE_OBJECT_ParamBuffers,
        id: spa::sys::SPA_PARAM_Buffers,
        properties: vec![
            int(spa::sys::SPA_PARAM_BUFFERS_buffers, 4),
            int(spa::sys::SPA_PARAM_BUFFERS_blocks, 1),
            int(spa::sys::SPA_PARAM_BUFFERS_size, stride * height),
            int(spa::sys::SPA_PARAM_BUFFERS_stride, stride),
        ],
    }
}

fn serialize(object: Object) -> Vec<u8> {
    // unwrap(): serialising a well-formed object into memory can't fail.
    spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &Value::Object(object),
    )
    .unwrap()
    .0
    .into_inner()
}
