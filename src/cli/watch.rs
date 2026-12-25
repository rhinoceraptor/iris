use std::os::fd::{AsFd, AsRawFd};

use anyhow::{Context, Result};

use iris::device::hotplug::{self, HotplugMonitor};
use iris::device::v4l2::{Control, VideoDevice};
use iris::device::{self, Camera};

use super::controls::show_value;
use super::{camera_heading, open_capture_node};

pub(crate) fn watch(name: Option<&str>) -> Result<()> {
    let monitor = HotplugMonitor::new().context("couldn't listen for cameras being plugged in")?;
    let mut watched = start_watching(name, &[])?;
    if watched.is_empty() {
        println!("No cameras to watch yet.");
    }
    println!("Press Ctrl-C to stop.");

    loop {
        let mut pollfds = vec![libc::pollfd {
            fd: monitor.as_fd().as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        }];
        for camera in &watched {
            pollfds.push(libc::pollfd {
                fd: camera.device.as_fd().as_raw_fd(),
                events: libc::POLLPRI,
                revents: 0,
            });
        }
        // SAFETY: we pass the pollfds and how many there are.
        let result = unsafe { libc::poll(pollfds.as_mut_ptr(), pollfds.len() as _, -1) };
        if result == -1 {
            let error = std::io::Error::last_os_error();
            if error.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error).context("couldn't wait for camera events");
        }

        if pollfds[0].revents & libc::POLLIN != 0 && monitor.video_devices_changed()? {
            std::thread::sleep(hotplug::SETTLE_TIME);
            watched = start_watching(name, &watched)?;
            continue;
        }

        let mut unplugged = false;
        for (camera, pollfd) in watched.iter().zip(&pollfds[1..]) {
            if pollfd.revents & (libc::POLLERR | libc::POLLHUP) != 0 {
                // The camera is gone. The hotplug monitor will say so too, and
                // we'll list the cameras again then.
                unplugged = true;
                continue;
            }
            if pollfd.revents & libc::POLLPRI != 0 {
                print_control_events(camera)?;
            }
        }
        if unplugged {
            // Don't spin on the dead device while waiting for its uevent.
            std::thread::sleep(hotplug::SETTLE_TIME);
            watched = start_watching(name, &watched)?;
        }
    }
}

/// A camera `iris watch` is subscribed to.
struct Watched {
    camera: Camera,
    device: VideoDevice,
    controls: Vec<Control>,
}

/// Lists the cameras again, subscribes to control events on those `name`
/// refers to (or all of them), and says which have arrived or gone since
/// `before`.
fn start_watching(name: Option<&str>, before: &[Watched]) -> Result<Vec<Watched>> {
    // Right after a camera arrives, udev may not have set its nodes'
    // permissions yet, so opening them can fail for a moment.
    let mut attempts = 0;
    let cameras = loop {
        match device::list_cameras() {
            Ok(cameras) => break cameras,
            Err(error) if attempts < 5 => {
                attempts += 1;
                eprintln!("iris: {error:#}; trying again");
                std::thread::sleep(hotplug::SETTLE_TIME);
            }
            Err(error) => return Err(error),
        }
    };

    let mut watched = Vec::new();
    for camera in cameras {
        if name.is_some_and(|name| !camera.answers_to(name)) {
            continue;
        }
        let device = open_capture_node(&camera)?;
        let controls = device.controls()?;
        for control in &controls {
            device
                .subscribe_control_events(control.id)
                .with_context(|| {
                    format!("couldn't watch {} on {}", control.key(), camera.name())
                })?;
        }
        let known = before
            .iter()
            .any(|old| old.camera.usb.sysfs_path == camera.usb.sysfs_path);
        if !known {
            println!("Watching {}", camera_heading(&camera));
        }
        watched.push(Watched {
            camera,
            device,
            controls,
        });
    }

    for old in before {
        let still_here = watched
            .iter()
            .any(|new| new.camera.usb.sysfs_path == old.camera.usb.sysfs_path);
        if !still_here {
            println!("{} was unplugged", old.camera.name());
        }
    }
    Ok(watched)
}

fn print_control_events(watched: &Watched) -> Result<()> {
    let name = watched.camera.name();
    while let Some(event) = watched.device.next_control_event()? {
        let Some(control) = watched.controls.iter().find(|c| c.id == event.id) else {
            println!("[{name}] control {:#x}: changed", event.id);
            continue;
        };
        let mut changes = Vec::new();
        if event.value_changed() {
            changes.push(show_value(control, event.value));
        }
        if event.flags_changed() {
            let state = if event.is_inactive() {
                "now inactive"
            } else {
                "now active"
            };
            changes.push(state.to_string());
        }
        if event.range_changed() {
            changes.push(format!(
                "range now {} to {} in steps of {}",
                event.minimum, event.maximum, event.step
            ));
        }
        println!("[{name}] {}: {}", control.key(), changes.join(", "));
    }
    Ok(())
}
