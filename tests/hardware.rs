//! Tests against real cameras, run with `just hw-test`. Each skips a camera
//! that isn't plugged in, writes only verified controls, and puts back what it
//! changed.

use std::sync::Arc;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use iris::controls::{self, CameraControl, WriteResult, Writer};
use iris::device::v4l2::{PixelFormat, Stream, VideoDevice};
use iris::device::{self, Camera};
use iris::pipeline::Settings;

const LINK_2C_PRO: &str = "2e1a:4c05";
const C920: &str = "046d:082d";

/// Opens a camera's capture node, or returns `None` if it isn't plugged in.
fn open(name: &str) -> Option<(Camera, Arc<VideoDevice>)> {
    let Ok(camera) = device::find_camera(name) else {
        eprintln!("{name} isn't plugged in; skipping");
        return None;
    };
    let node = camera.capture_node().expect("camera has no capture node");
    let device = VideoDevice::open(&node.path).expect("couldn't open the capture node");
    Some((camera, Arc::new(device)))
}

fn find(controls: &[CameraControl], key: &str) -> CameraControl {
    controls
        .iter()
        .find(|control| control.key == key)
        .unwrap_or_else(|| panic!("no control {key}"))
        .clone()
}

/// Sends `values` to the writer as fast as possible, as a dragged slider
/// would, then waits for the writes to finish. Returns how many writes the
/// writer made.
fn burst(
    writer: &Writer,
    results: &mpsc::Receiver<WriteResult>,
    control: &CameraControl,
    values: &[i64],
) -> usize {
    for value in values {
        writer.set(control, *value);
    }
    let mut writes = 0;
    while let Ok(result) = results.recv_timeout(Duration::from_secs(1)) {
        match result {
            WriteResult::Written { .. } => writes += 1,
            WriteResult::Failed { key, error } => panic!("writing {key} failed: {error}"),
        }
    }
    writes
}

#[test]
#[ignore]
fn writer_ends_on_the_last_standard_value() {
    for name in [LINK_2C_PRO, C920] {
        let Some((camera, device)) = open(name) else {
            continue;
        };
        let controls = controls::list(&device, &camera).unwrap();
        let brightness = find(&controls, "brightness");
        let before = brightness
            .read(&device, &camera, &Settings::default())
            .unwrap();

        let (sender, results) = mpsc::channel();
        let writer = Writer::start(
            device.clone(),
            camera.clone(),
            Default::default(),
            move |result| {
                let _ = sender.send(result);
            },
        );
        burst(
            &writer,
            &results,
            &brightness,
            &[before + 1, before + 3, before + 2],
        );
        let after = brightness
            .read(&device, &camera, &Settings::default())
            .unwrap();
        burst(&writer, &results, &brightness, &[before]);

        assert_eq!(after, before + 2, "{name} brightness");
        assert_eq!(
            brightness
                .read(&device, &camera, &Settings::default())
                .unwrap(),
            before
        );
    }
}

#[test]
#[ignore]
fn writer_spaces_and_merges_vendor_writes() {
    let Some((camera, device)) = open(LINK_2C_PRO) else {
        return;
    };
    let controls = controls::list(&device, &camera).unwrap();
    let compensation = find(&controls, "exposure_compensation");
    let before = compensation
        .read(&device, &camera, &Settings::default())
        .unwrap();
    // The Link 2C Pro ignores vendor writes unless it's streaming.
    let _stream = Stream::start(&device, PixelFormat::MJPEG, 1280, 720).unwrap();

    let (sender, results) = mpsc::channel();
    let writer = Writer::start(
        device.clone(),
        camera.clone(),
        Default::default(),
        move |result| {
            let _ = sender.send(result);
        },
    );
    let values = [10, 20, 30, 40, 50, 60];
    let writes = burst(&writer, &results, &compensation, &values);
    // Give the camera time to apply the last write.
    thread::sleep(Duration::from_millis(300));
    let after = compensation
        .read(&device, &camera, &Settings::default())
        .unwrap();
    burst(&writer, &results, &compensation, &[before]);
    thread::sleep(Duration::from_millis(300));

    assert_eq!(after, 60);
    // The first value is written at once; the rest arrive while the writer
    // waits out the spacing, and only the newest is written.
    assert!(
        writes <= 2,
        "made {writes} writes for {} values",
        values.len()
    );
    assert_eq!(
        compensation
            .read(&device, &camera, &Settings::default())
            .unwrap(),
        before
    );
}
