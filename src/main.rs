use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};

use iris::device::uvc::Get;
use iris::device::v4l2::{Control, ControlKind, VideoDevice};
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
    },
    /// Print changes to a camera's standard controls as they happen, until
    /// interrupted
    Watch {
        /// A device node such as /dev/video0, or a USB ID such as 2e1a:4c05
        camera: String,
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
        Command::Set { camera, settings } => set(&camera, &settings),
        Command::Watch { camera } => watch(&camera),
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
        let width = controls.iter().map(|c| c.key().len()).max().unwrap_or(0);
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
        println!();
    }
    Ok(())
}

fn get(name: &str, key: &str) -> Result<()> {
    let camera = device::find_camera(name)?;
    let device = open_capture_node(&camera)?;
    let control = find_control(&device, key)?;
    let value = device
        .control(control.id)
        .with_context(|| format!("couldn't read {key} from {}", camera.name()))?;
    println!("{}", show_value(&control, value));
    Ok(())
}

fn set(name: &str, settings: &[String]) -> Result<()> {
    let camera = device::find_camera(name)?;
    let device = open_capture_node(&camera)?;
    for setting in settings {
        let (key, text) = match setting.split_once('=') {
            Some((key, text)) => (key, Some(text)),
            None => (setting.as_str(), None),
        };
        let control = find_control(&device, key)?;
        let value = parse_value(&control, text)?;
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
    Ok(())
}

fn watch(name: &str) -> Result<()> {
    let camera = device::find_camera(name)?;
    let device = open_capture_node(&camera)?;
    let controls = device.controls()?;
    for control in &controls {
        device
            .subscribe_control_events(control.id)
            .with_context(|| format!("couldn't watch {} on {}", control.key(), camera.name()))?;
    }
    println!("Watching {}. Press Ctrl-C to stop.", camera.name());

    loop {
        device.wait_for_event(Duration::from_secs(60))?;
        while let Some(event) = device.next_control_event()? {
            let Some(control) = controls.iter().find(|control| control.id == event.id) else {
                println!("control {:#x}: changed", event.id);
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
            println!("{}: {}", control.key(), changes.join(", "));
        }
    }
}

fn open_capture_node(camera: &Camera) -> Result<VideoDevice> {
    let Some(node) = camera.capture_node() else {
        bail!("{} has no video capture node", camera.name());
    };
    VideoDevice::open(&node.path)
}

fn find_control(device: &VideoDevice, key: &str) -> Result<Control> {
    let controls = device.controls()?;
    match controls.into_iter().find(|control| control.key() == key) {
        Some(control) => Ok(control),
        None => bail!(
            "{} has no control named {key:?}; `iris controls` lists them",
            device.path().display()
        ),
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
