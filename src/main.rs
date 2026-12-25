use std::os::fd::{AsFd, AsRawFd};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};

use iris::backend::{self, Backend, ValueKind, VendorControl};
use iris::device::hotplug::{self, HotplugMonitor};
use iris::device::uvc::Get;
use iris::device::v4l2::{Control, ControlKind, PixelFormat, Stream, VideoDevice};
use iris::device::{self, Camera, NodeKind};
use iris::probe::{self, SelectorReport};

/// Webcam controls, framing and effects for Linux, with a virtual camera.
#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// List the UVC cameras plugged in
    List,
    /// Show a camera's standard controls and their values
    Controls {
        /// A device node such as /dev/video0, or a USB ID such as 2e1a:4c05.
        /// Every camera if left out
        camera: Option<String>,
    },
    /// Print the value of one of a camera's standard controls
    Get {
        /// A device node such as /dev/video0, or a USB ID such as 2e1a:4c05
        camera: String,
        /// The control's name as `iris controls` shows it, such as brightness
        control: String,
    },
    /// Set standard controls, such as `iris set /dev/video0 brightness=60`
    Set {
        /// A device node such as /dev/video0, or a USB ID such as 2e1a:4c05
        camera: String,
        /// NAME=VALUE for each control. A menu takes an item's name or
        /// number, a boolean on or off, and a button just its name
        #[arg(required = true)]
        settings: Vec<String>,
        /// Allow vendor controls that haven't been checked on this camera
        /// model yet
        #[arg(long)]
        unverified: bool,
    },
    /// Print changes to cameras' standard controls as they happen, and
    /// cameras being plugged in and unplugged, until interrupted
    Watch {
        /// A device node such as /dev/video0, or a USB ID such as 2e1a:4c05.
        /// Every camera if left out
        camera: Option<String>,
    },
    /// Save one MJPEG frame from a camera to a file
    Snapshot {
        /// A device node such as /dev/video0, or a USB ID such as 2e1a:4c05
        camera: String,
        /// Where to write the JPEG
        file: PathBuf,
        /// The frame size to ask for, such as 1920x1080. The camera picks
        /// the nearest it has
        #[arg(long, default_value = "1920x1080", value_parser = parse_size)]
        size: (u32, u32),
        /// How many frames to throw away first, while the camera's automatic
        /// exposure and white balance settle
        #[arg(long, default_value_t = 30)]
        skip: u32,
    },
    /// Show what a camera's extension units say about each of their controls.
    /// Only reads from the camera
    Probe {
        /// A device node such as /dev/video0, or a USB ID such as 2e1a:4c05.
        /// Every camera if left out
        camera: Option<String>,
        /// Show whole values, rather than their first 64 bytes
        #[arg(long)]
        full: bool,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match cli.command {
        Command::List => list(),
        Command::Controls { camera } => controls(camera.as_deref()),
        Command::Get { camera, control } => get(&camera, &control),
        Command::Set {
            camera,
            settings,
            unverified,
        } => set(&camera, &settings, unverified),
        Command::Watch { camera } => watch(camera.as_deref()),
        Command::Snapshot {
            camera,
            file,
            size,
            skip,
        } => snapshot(&camera, &file, size, skip),
        Command::Probe { camera, full } => probe(camera.as_deref(), full),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("iris: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn list() -> Result<()> {
    let cameras = device::list_cameras()?;
    if cameras.is_empty() {
        println!("No UVC cameras found.");
        return Ok(());
    }
    for camera in cameras {
        println!("{}", camera_heading(&camera));
        for node in &camera.nodes {
            let kind = match node.kind {
                NodeKind::VideoCapture => "video",
                NodeKind::Metadata => "metadata",
                NodeKind::Other => "other",
            };
            println!("  {:<12} {kind}", node.path.display());
        }
        if let Some(serial) = &camera.usb.serial {
            println!("  serial       {serial}");
        }
    }
    Ok(())
}

fn controls(name: Option<&str>) -> Result<()> {
    let cameras = match name {
        Some(name) => vec![device::find_camera(name)?],
        None => device::list_cameras()?,
    };
    for camera in cameras {
        println!("{}", camera_heading(&camera));
        let device = open_capture_node(&camera)?;
        let controls = device.controls()?;
        let backend = backend::for_camera(&camera);
        let vendor_controls = backend.map(|backend| backend.controls).unwrap_or_default();
        let standard_keys = controls.iter().map(|c| c.key().len());
        let vendor_keys = vendor_controls.iter().map(|c| c.key.len());
        let width = standard_keys.chain(vendor_keys).max().unwrap_or(0);
        for control in &controls {
            let value = if control.is_write_only() {
                "-".to_string()
            } else {
                match device.control(control.id) {
                    Ok(value) => show_value(control, value),
                    Err(error) => format!("({error})"),
                }
            };
            let mut notes = describe(control);
            if control.is_inactive() {
                notes.push_str(" (inactive)");
            }
            if control.is_read_only() {
                notes.push_str(" (read only)");
            }
            println!("  {:<width$}  {value:<8} {notes}", control.key());
        }
        for control in vendor_controls {
            let value = match backend::read(&device, &camera, control) {
                Ok(value) => show_vendor_value(control, value),
                Err(error) => format!("({error:#})"),
            };
            let mut notes = describe_vendor(control);
            if !control.is_verified_on(&camera) {
                notes.push_str(" (not verified on this camera)");
            }
            println!("  {:<width$}  {value:<8} {notes}", control.key);
        }
        println!();
    }
    Ok(())
}

fn get(name: &str, key: &str) -> Result<()> {
    let camera = device::find_camera(name)?;
    let device = open_capture_node(&camera)?;
    match find_control(&device, &camera, key)? {
        Found::Standard(control) => {
            let value = device
                .control(control.id)
                .with_context(|| format!("couldn't read {key} from {}", camera.name()))?;
            println!("{}", show_value(&control, value));
        }
        Found::Vendor(_, control) => {
            let value = backend::read(&device, &camera, control)?;
            println!("{}", show_vendor_value(control, value));
        }
    }
    Ok(())
}

fn set(name: &str, settings: &[String], unverified: bool) -> Result<()> {
    let camera = device::find_camera(name)?;
    let device = open_capture_node(&camera)?;

    // Look up every control and parse every value before writing anything,
    // so a typo in the last setting doesn't leave the others half applied.
    let mut standard = Vec::new();
    let mut vendor = Vec::new();
    let mut vendor_backend = None;
    for setting in settings {
        let (key, text) = match setting.split_once('=') {
            Some((key, text)) => (key, Some(text)),
            None => (setting.as_str(), None),
        };
        match find_control(&device, &camera, key)? {
            Found::Standard(control) => {
                let value = parse_value(&control, text)?;
                standard.push((control, value));
            }
            Found::Vendor(backend, control) => {
                if !unverified && !control.is_verified_on(&camera) {
                    bail!(
                        "{key} hasn't been checked on {} yet; pass --unverified to try it anyway",
                        camera.name()
                    );
                }
                let value = parse_vendor_value(control, text)?;
                vendor.push((control, value));
                vendor_backend = Some(backend);
            }
        }
    }

    for (control, value) in standard {
        let key = control.key();
        device
            .set_control(control.id, value)
            .with_context(|| format!("couldn't set {key} on {}", camera.name()))?;
        if matches!(control.kind, ControlKind::Button) {
            println!("{key}: pressed");
            continue;
        }
        // The driver may clamp or round what we asked for, so show what the
        // camera has now.
        let now = device
            .control(control.id)
            .with_context(|| format!("couldn't read {key} back from {}", camera.name()))?;
        println!("{key}: {}", show_value(&control, now));
    }

    let Some(backend) = vendor_backend else {
        return Ok(());
    };
    // Some cameras ignore vendor settings unless they're streaming. The stream
    // stops when this is dropped, at the end of the function.
    let _stream = if backend.writes_need_stream {
        let stream = Stream::start(&device, PixelFormat::MJPEG, 1280, 720)
            .with_context(|| format!("{} must stream while its settings change", camera.name()))?;
        Some(stream)
    } else {
        None
    };
    for (index, (control, value)) in vendor.iter().enumerate() {
        if index > 0 {
            std::thread::sleep(backend.write_spacing);
        }
        backend::write(&device, &camera, backend, control, *value)?;
    }
    // Give the camera time to apply the last write before reading back.
    std::thread::sleep(backend.write_spacing * 2);
    for (control, _) in &vendor {
        let now = backend::read(&device, &camera, control)?;
        println!("{}: {}", control.key, show_vendor_value(control, now));
    }
    Ok(())
}

fn watch(name: Option<&str>) -> Result<()> {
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

fn snapshot(name: &str, file: &Path, (width, height): (u32, u32), skip: u32) -> Result<()> {
    let camera = device::find_camera(name)?;
    let device = open_capture_node(&camera)?;
    let mut stream = Stream::start(&device, PixelFormat::MJPEG, width, height)?;
    let format = stream.format();
    let timeout = Duration::from_secs(5);
    for _ in 0..skip {
        stream.next_frame(timeout)?;
    }
    let frame = stream.next_frame(timeout)?;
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
fn parse_size(text: &str) -> Result<(u32, u32), String> {
    let parsed = text
        .split_once('x')
        .and_then(|(width, height)| Some((width.parse().ok()?, height.parse().ok()?)));
    parsed.ok_or_else(|| format!("{text:?} isn't a size like 1920x1080"))
}

fn open_capture_node(camera: &Camera) -> Result<VideoDevice> {
    let Some(node) = camera.capture_node() else {
        bail!("{} has no video capture node", camera.name());
    };
    VideoDevice::open(&node.path)
}

/// A control found by name: a standard V4L2 control, or one from a vendor
/// backend.
enum Found {
    Standard(Control),
    Vendor(&'static Backend, &'static VendorControl),
}

fn find_control(device: &VideoDevice, camera: &Camera, key: &str) -> Result<Found> {
    let controls = device.controls()?;
    if let Some(control) = controls.into_iter().find(|control| control.key() == key) {
        return Ok(Found::Standard(control));
    }
    if let Some(backend) = backend::for_camera(camera)
        && let Some(control) = backend.controls.iter().find(|control| control.key == key)
    {
        return Ok(Found::Vendor(backend, control));
    }
    bail!(
        "{} has no control named {key:?}; `iris controls` lists them",
        camera.name()
    )
}

fn describe_vendor(control: &VendorControl) -> String {
    match &control.value {
        ValueKind::Menu { items } => {
            let items: Vec<String> = items
                .iter()
                .map(|item| format!("{} {}", item.value, item.label))
                .collect();
            format!("vendor menu ({})", items.join(", "))
        }
        ValueKind::U16 { minimum, maximum } => format!("vendor integer {minimum} to {maximum}"),
    }
}

fn show_vendor_value(control: &VendorControl, value: i64) -> String {
    match &control.value {
        ValueKind::Menu { items } => match items.iter().find(|item| i64::from(item.value) == value)
        {
            Some(item) => item.label.to_string(),
            None => format!("{value} (not in the menu)"),
        },
        ValueKind::U16 { .. } => value.to_string(),
    }
}

fn parse_vendor_value(control: &VendorControl, text: Option<&str>) -> Result<i64> {
    let key = control.key;
    let Some(text) = text else {
        bail!("{key} needs a value, as in {key}=VALUE");
    };
    match &control.value {
        ValueKind::Menu { items } => {
            let by_label = items
                .iter()
                .find(|item| item.label.eq_ignore_ascii_case(text));
            let by_value = text
                .parse::<u8>()
                .ok()
                .and_then(|value| items.iter().find(|item| item.value == value));
            match by_label.or(by_value) {
                Some(item) => Ok(i64::from(item.value)),
                None => {
                    let labels: Vec<&str> = items.iter().map(|item| item.label).collect();
                    bail!(
                        "{key} has no menu item {text:?}; it has {}",
                        labels.join(", ")
                    )
                }
            }
        }
        ValueKind::U16 { .. } => text
            .parse::<i64>()
            .with_context(|| format!("{key} takes a whole number, not {text:?}")),
    }
}

/// Describes a control's type and range, for `iris controls`.
fn describe(control: &Control) -> String {
    let default = show_value(control, control.default);
    match &control.kind {
        ControlKind::Integer {
            minimum,
            maximum,
            step,
        } => {
            let step = if *step == 1 {
                String::new()
            } else {
                format!(" in steps of {step}")
            };
            format!("integer {minimum} to {maximum}{step}, default {default}")
        }
        ControlKind::Boolean => format!("on or off, default {default}"),
        ControlKind::Menu { items } | ControlKind::IntegerMenu { items } => {
            let items: Vec<String> = items
                .iter()
                .map(|item| format!("{} {}", item.index, item.label))
                .collect();
            format!("menu ({}), default {default}", items.join(", "))
        }
        ControlKind::Button => "button".to_string(),
        ControlKind::Other { v4l2_type } => format!("V4L2 type {v4l2_type}"),
    }
}

fn show_value(control: &Control, value: i32) -> String {
    match &control.kind {
        ControlKind::Boolean => {
            if value != 0 {
                "on".to_string()
            } else {
                "off".to_string()
            }
        }
        ControlKind::Menu { items } | ControlKind::IntegerMenu { items } => {
            match items.iter().find(|item| item.index as i32 == value) {
                Some(item) => item.label.clone(),
                // The Insta360 Link 2C Pro's power line frequency default is
                // past the end of its menu.
                None => format!("{value} (not in the menu)"),
            }
        }
        _ => value.to_string(),
    }
}

/// Parses a value given on the command line for a control.
fn parse_value(control: &Control, text: Option<&str>) -> Result<i32> {
    let key = control.key();
    let Some(text) = text else {
        if matches!(control.kind, ControlKind::Button) {
            return Ok(1);
        }
        bail!("{key} needs a value, as in {key}=VALUE");
    };
    match &control.kind {
        ControlKind::Boolean => match text.to_ascii_lowercase().as_str() {
            "on" | "true" | "yes" | "1" => Ok(1),
            "off" | "false" | "no" | "0" => Ok(0),
            _ => bail!("{key} is on or off, not {text:?}"),
        },
        ControlKind::Menu { items } | ControlKind::IntegerMenu { items } => {
            let by_label = items
                .iter()
                .find(|item| item.label.eq_ignore_ascii_case(text));
            let by_index = text
                .parse::<u32>()
                .ok()
                .and_then(|index| items.iter().find(|item| item.index == index));
            match by_label.or(by_index) {
                Some(item) => Ok(item.index as i32),
                None => {
                    let labels: Vec<&str> = items.iter().map(|item| item.label.as_str()).collect();
                    bail!(
                        "{key} has no menu item {text:?}; it has {}",
                        labels.join(", ")
                    )
                }
            }
        }
        ControlKind::Button => Ok(1),
        ControlKind::Integer { .. } | ControlKind::Other { .. } => text
            .parse::<i32>()
            .with_context(|| format!("{key} takes a whole number, not {text:?}")),
    }
}

fn probe(name: Option<&str>, full: bool) -> Result<()> {
    let cameras = match name {
        Some(name) => vec![device::find_camera(name)?],
        None => device::list_cameras()?,
    };
    for camera in cameras {
        println!("{}", camera_heading(&camera));
        for report in probe::probe(&camera)? {
            let unit = &report.unit;
            let bitmap: Vec<String> = unit.controls.iter().map(|b| format!("{b:02x}")).collect();
            println!();
            println!("unit {} {{{}}}", unit.id, unit.guid);
            println!(
                "  bNumControls {}, bmControls {}",
                unit.num_controls,
                bitmap.join(" ")
            );
            for selector in &report.selectors {
                print_selector(selector, full);
            }
        }
        println!();
    }
    Ok(())
}

fn print_selector(report: &SelectorReport, full: bool) {
    let info = match &report.info {
        Ok(info) => info,
        Err(error) => {
            println!("  selector {}: GET_INFO failed: {error}", report.selector);
            return;
        }
    };

    let mut flags = Vec::new();
    if info.supports_get() {
        flags.push("get");
    }
    if info.supports_set() {
        flags.push("set");
    }
    if info.disabled_by_auto_mode() {
        flags.push("disabled by auto mode");
    }
    if info.autoupdate() {
        flags.push("autoupdate");
    }
    if info.asynchronous() {
        flags.push("asynchronous");
    }
    let len = match &report.len {
        Some(Ok(len)) => format!("{len} bytes"),
        Some(Err(error)) => format!("GET_LEN failed: {error}"),
        None => String::new(),
    };
    println!(
        "  selector {}: info {:#04x} ({}), {len}",
        report.selector,
        info.0,
        flags.join(", ")
    );

    for value in &report.values {
        let label = match value.get {
            Get::Current => "cur",
            Get::Minimum => "min",
            Get::Maximum => "max",
            Get::Resolution => "res",
            Get::Default => "def",
        };
        match &value.result {
            Ok(bytes) => print_hex(label, bytes, full),
            Err(error) => println!("    {label}  failed: {error}"),
        }
    }
}

/// Prints bytes in rows of 16, with the row's offset after the first.
fn print_hex(label: &str, bytes: &[u8], full: bool) {
    const SHORT: usize = 64;
    let shown = if full {
        bytes
    } else {
        &bytes[..bytes.len().min(SHORT)]
    };
    if shown.is_empty() {
        println!("    {label}  (empty)");
        return;
    }
    for (row, chunk) in shown.chunks(16).enumerate() {
        let hex: Vec<String> = chunk.iter().map(|b| format!("{b:02x}")).collect();
        if row == 0 {
            println!("    {label}  {}", hex.join(" "));
        } else {
            println!("    {:>4} {}", row * 16, hex.join(" "));
        }
    }
    if shown.len() < bytes.len() {
        println!(
            "         ... {} more bytes (--full shows them)",
            bytes.len() - shown.len()
        );
    }
}

fn camera_heading(camera: &Camera) -> String {
    let usb = &camera.usb;
    format!(
        "{} ({}, firmware {})",
        camera.name(),
        usb.id,
        usb.firmware_version()
    )
}
