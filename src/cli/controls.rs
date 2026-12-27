use anyhow::{Context, Result, bail};

use iris::backend::{self, Backend, ValueKind, VendorControl};
use iris::device::v4l2::{Control, ControlKind, PixelFormat, Stream, VideoDevice};
use iris::device::{self, Camera};

use super::{camera_heading, open_capture_node};

pub(crate) fn controls(name: Option<&str>) -> Result<()> {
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

pub(crate) fn get(name: &str, key: &str) -> Result<()> {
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

pub(crate) fn set(name: &str, settings: &[String], unverified: bool) -> Result<()> {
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
        let mut stream = Stream::start(&device, PixelFormat::MJPEG, 1280, 720)
            .with_context(|| format!("{} must stream while its settings change", camera.name()))?;
        // The Link 2C Pro loses some writes sent before its first frame,
        // such as a shutter speed written through manual exposure.
        let timeout = std::time::Duration::from_secs(5);
        if stream.next_frame(timeout)?.is_none() {
            bail!("{} sent no frame within {timeout:?}", camera.name());
        }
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
        ValueKind::Menu { items } | ValueKind::MenuBits { items, .. } => {
            let items: Vec<String> = items
                .iter()
                .map(|item| format!("{} {}", item.value, item.label))
                .collect();
            format!("vendor menu ({})", items.join(", "))
        }
        ValueKind::U16 { minimum, maximum } => format!("vendor integer {minimum} to {maximum}"),
        ValueKind::I16 { minimum, maximum } => {
            format!("vendor integer {minimum} to {maximum}")
        }
        ValueKind::Switch { .. } | ValueKind::Flag { .. } => "vendor on or off".to_string(),
        ValueKind::Crop { .. } => "vendor integer 0 to 100 (%, 50 is the centre)".to_string(),
    }
}

fn show_vendor_value(control: &VendorControl, value: i64) -> String {
    match &control.value {
        ValueKind::Menu { items } | ValueKind::MenuBits { items, .. } => {
            match items.iter().find(|item| i64::from(item.value) == value) {
                Some(item) => item.label.to_string(),
                None => format!("{value} (not in the menu)"),
            }
        }
        ValueKind::U16 { .. } | ValueKind::I16 { .. } | ValueKind::Crop { .. } => value.to_string(),
        ValueKind::Switch { .. } | ValueKind::Flag { .. } => {
            if value != 0 {
                "on".to_string()
            } else {
                "off".to_string()
            }
        }
    }
}

fn parse_vendor_value(control: &VendorControl, text: Option<&str>) -> Result<i64> {
    let key = control.key;
    let Some(text) = text else {
        bail!("{key} needs a value, as in {key}=VALUE");
    };
    match &control.value {
        ValueKind::Menu { items } | ValueKind::MenuBits { items, .. } => {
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
        ValueKind::U16 { .. } | ValueKind::I16 { .. } | ValueKind::Crop { .. } => text
            .parse::<i64>()
            .with_context(|| format!("{key} takes a whole number, not {text:?}")),
        ValueKind::Switch { .. } | ValueKind::Flag { .. } => {
            match text.to_ascii_lowercase().as_str() {
                "on" | "true" | "yes" | "1" => Ok(1),
                "off" | "false" | "no" | "0" => Ok(0),
                _ => bail!("{key} is on or off, not {text:?}"),
            }
        }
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

pub(crate) fn show_value(control: &Control, value: i32) -> String {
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
