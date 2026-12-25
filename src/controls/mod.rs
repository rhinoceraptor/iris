//! The generic control model: every setting a camera offers, whether it's a
//! standard V4L2 control or a vendor extension unit control, as one list
//! grouped the way the GUI shows it.
//!
//! Writes go through a `Writer`, which runs on its own thread, keeps only the
//! newest value for each control, and leaves each backend's write spacing
//! between vendor writes. A slider dragged across its range therefore sends a
//! handful of writes rather than hundreds.
//!
//! Software controls are settings of the frame pipeline, kept in a shared
//! `pipeline::Settings`; the writer changes them at once.

pub mod presentation;

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use anyhow::{Context, Result};

use crate::backend::{self, Backend, ValueKind, VendorControl};
use crate::device::Camera;
use crate::device::v4l2::{self, ControlKind, VideoDevice};
use crate::pipeline::{Aspect, Settings, lut};

pub use presentation::Format;

/// One setting a camera offers.
#[derive(Clone, Debug)]
pub struct CameraControl {
    /// The name used on the command line and in profiles, such as
    /// `white_balance_temperature`.
    pub key: String,
    /// The name shown in the GUI, such as "White balance temperature".
    pub label: String,
    pub group: Group,
    pub kind: Kind,
    /// How to show the control's value.
    pub format: Format,
    pub provider: Provider,
}

/// Where a control lives on the camera.
#[derive(Clone, Debug)]
pub enum Provider {
    /// A standard V4L2 control.
    Standard(v4l2::Control),
    /// A vendor extension unit control.
    Vendor {
        backend: &'static Backend,
        control: &'static VendorControl,
    },
    /// A setting of iris's own frame pipeline.
    Software(SoftwareControl),
}

/// The pipeline settings offered as controls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SoftwareControl {
    Zoom,
    Pan,
    Tilt,
    Mirror,
    Vertical,
    Brightness,
    Contrast,
    Saturation,
    BackgroundBlur,
    /// A colour lookup table from the user's LUT directory.
    Lut,
}

impl SoftwareControl {
    const ALL: [SoftwareControl; 9] = [
        SoftwareControl::Zoom,
        SoftwareControl::Pan,
        SoftwareControl::Tilt,
        SoftwareControl::Mirror,
        SoftwareControl::Vertical,
        SoftwareControl::Brightness,
        SoftwareControl::Contrast,
        SoftwareControl::Saturation,
        SoftwareControl::BackgroundBlur,
    ];

    fn control(self) -> CameraControl {
        let percent = |minimum, maximum| Kind::Range {
            minimum,
            maximum,
            step: 1,
        };
        let (key, label, group, kind, format) = match self {
            SoftwareControl::Zoom => (
                "iris_zoom",
                "Zoom",
                Group::Software,
                percent(100, 400),
                Format::Magnification,
            ),
            SoftwareControl::Pan => (
                "iris_pan",
                "Pan",
                Group::Software,
                percent(0, 100),
                Format::Percent,
            ),
            SoftwareControl::Tilt => (
                "iris_tilt",
                "Tilt",
                Group::Software,
                percent(0, 100),
                Format::Percent,
            ),
            SoftwareControl::Mirror => (
                "iris_mirror",
                "Mirror",
                Group::Software,
                Kind::Toggle,
                Format::Plain,
            ),
            SoftwareControl::Vertical => (
                "iris_vertical",
                "Vertical 9:16",
                Group::Software,
                Kind::Toggle,
                Format::Plain,
            ),
            SoftwareControl::Brightness => (
                "iris_brightness",
                "Brightness",
                Group::Software,
                percent(-100, 100),
                Format::Plain,
            ),
            SoftwareControl::Contrast => (
                "iris_contrast",
                "Contrast",
                Group::Software,
                percent(0, 200),
                Format::Percent,
            ),
            SoftwareControl::Saturation => (
                "iris_saturation",
                "Saturation",
                Group::Software,
                percent(0, 200),
                Format::Percent,
            ),
            SoftwareControl::BackgroundBlur => (
                "iris_background_blur",
                "Background blur",
                Group::Effects,
                percent(0, 100),
                Format::Percent,
            ),
            // Not in `ALL`, since its items depend on the user's files.
            SoftwareControl::Lut => panic!("the colour filter control comes from lut_control()"),
        };
        CameraControl {
            key: key.to_string(),
            label: label.to_string(),
            group,
            kind,
            format,
            provider: Provider::Software(self),
        }
    }

    /// Returns the colour filter control, a menu of the user's LUT files,
    /// or `None` if they have none.
    fn lut_control() -> Option<CameraControl> {
        let directory = lut::directory().ok()?;
        let files = lut::list(&directory);
        if files.is_empty() {
            return None;
        }
        let none = MenuItem {
            value: 0,
            label: "None".to_string(),
        };
        let items = files.into_iter().map(|file| MenuItem {
            value: i64::from(file.id),
            label: file.name,
        });
        Some(CameraControl {
            key: "iris_lut".to_string(),
            label: "Colour filter".to_string(),
            group: Group::Software,
            kind: Kind::Menu {
                items: std::iter::once(none).chain(items).collect(),
            },
            format: Format::Plain,
            provider: Provider::Software(SoftwareControl::Lut),
        })
    }

    /// Returns the control's value in `settings`.
    pub fn get(self, settings: &Settings) -> i64 {
        let percent = |value: f32| (value * 100.0).round() as i64;
        match self {
            SoftwareControl::Zoom => percent(settings.zoom),
            SoftwareControl::Pan => percent(settings.center[0]),
            SoftwareControl::Tilt => percent(settings.center[1]),
            SoftwareControl::Mirror => i64::from(settings.mirror),
            SoftwareControl::Vertical => i64::from(settings.aspect == Aspect::Vertical),
            SoftwareControl::Brightness => percent(settings.brightness),
            SoftwareControl::Contrast => percent(settings.contrast),
            SoftwareControl::Saturation => percent(settings.saturation),
            SoftwareControl::BackgroundBlur => percent(settings.background_blur),
            SoftwareControl::Lut => i64::from(settings.lut),
        }
    }

    /// Sets the control's value in `settings`.
    pub fn set(self, settings: &mut Settings, value: i64) {
        let fraction = value as f32 / 100.0;
        match self {
            SoftwareControl::Zoom => settings.zoom = fraction.clamp(1.0, 4.0),
            SoftwareControl::Pan => settings.center[0] = fraction.clamp(0.0, 1.0),
            SoftwareControl::Tilt => settings.center[1] = fraction.clamp(0.0, 1.0),
            SoftwareControl::Mirror => settings.mirror = value != 0,
            SoftwareControl::Vertical => {
                settings.aspect = if value != 0 {
                    Aspect::Vertical
                } else {
                    Aspect::Source
                }
            }
            SoftwareControl::Brightness => settings.brightness = fraction.clamp(-1.0, 1.0),
            SoftwareControl::Contrast => settings.contrast = fraction.clamp(0.0, 2.0),
            SoftwareControl::Saturation => settings.saturation = fraction.clamp(0.0, 2.0),
            SoftwareControl::BackgroundBlur => settings.background_blur = fraction.clamp(0.0, 1.0),
            // An ID that isn't a u32 can't name a LUT file, so it means none.
            SoftwareControl::Lut => settings.lut = u32::try_from(value).unwrap_or(0),
        }
    }
}

/// What values a control takes, independent of where it lives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    Range {
        minimum: i64,
        maximum: i64,
        step: i64,
    },
    Toggle,
    /// A whole number limited to these values, in increasing order, such as
    /// ISO speeds in third stops. Shown as a slider that snaps to them.
    Stops {
        values: Vec<i64>,
    },
    Menu {
        items: Vec<MenuItem>,
    },
    /// An action with no value.
    Button,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuItem {
    pub value: i64,
    pub label: String,
}

/// The groups from the control model in CLAUDE.md, in the order the GUI shows
/// them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Group {
    Image,
    Exposure,
    WhiteBalance,
    Focus,
    Framing,
    AiFraming,
    Audio,
    /// iris's own adjustments to the picture, after the camera.
    Software,
    Effects,
    Other,
}

impl Group {
    pub fn label(self) -> &'static str {
        match self {
            Group::Image => "Image",
            Group::Exposure => "Exposure",
            Group::WhiteBalance => "White balance",
            Group::Focus => "Focus",
            Group::Framing => "Framing",
            Group::AiFraming => "AI framing",
            Group::Effects => "Effects",
            Group::Audio => "Audio",
            Group::Software => "Adjustments by iris",
            Group::Other => "Other",
        }
    }

    /// A line to show under the group's title, if it needs one.
    pub fn description(self) -> Option<&'static str> {
        match self {
            Group::Software => Some(
                "Applied to the picture after the camera, in the preview and the virtual camera",
            ),
            Group::Effects => Some("Done by iris, in the preview and the virtual camera"),
            _ => None,
        }
    }

    /// Picks the group for a control by its key. Vendor keys follow the same
    /// names as V4L2's where they mean the same thing.
    fn for_key(key: &str) -> Group {
        match key {
            "brightness" | "contrast" | "saturation" | "hue" | "sharpness" | "gamma" => {
                Group::Image
            }
            "gain" | "iso" | "shutter" | "backlight_compensation" | "power_line_frequency" => {
                Group::Exposure
            }
            _ if key.contains("exposure") => Group::Exposure,
            _ if key.starts_with("white_balance") => Group::WhiteBalance,
            _ if key.starts_with("focus") => Group::Focus,
            _ if key.starts_with("pan") || key.starts_with("tilt") || key.starts_with("zoom") => {
                Group::Framing
            }
            "digital_pan" | "digital_tilt" => Group::Framing,
            "hdr" => Group::Exposure,
            "mirror" | "flip" | "horizontal_flip" | "vertical_flip" => Group::Framing,
            "gestures" => Group::AiFraming,
            "noise_reduction" => Group::Audio,
            _ => Group::Other,
        }
    }
}

/// Lists the controls a camera offers: standard ones first, then the vendor
/// ones from its backend, then iris's software controls. Vendor controls not
/// yet verified on this camera's model are left out, as are standard
/// controls the backend says the model ignores, read only and write only
/// controls, and V4L2 types we don't handle.
pub fn list(device: &VideoDevice, camera: &Camera) -> Result<Vec<CameraControl>> {
    let backend = backend::for_camera(camera);
    let mut controls = Vec::new();
    for control in device.controls()? {
        if control.is_read_only() || control.is_write_only() {
            continue;
        }
        if backend.is_some_and(|backend| backend.ignores_standard(camera, &control.key())) {
            continue;
        }
        let kind = match &control.kind {
            ControlKind::Integer {
                minimum,
                maximum,
                step,
            } => Kind::Range {
                minimum: i64::from(*minimum),
                maximum: i64::from(*maximum),
                step: i64::from(*step).max(1),
            },
            ControlKind::Boolean => Kind::Toggle,
            ControlKind::Menu { items } | ControlKind::IntegerMenu { items } => Kind::Menu {
                items: items
                    .iter()
                    .map(|item| MenuItem {
                        value: i64::from(item.index),
                        label: item.label.clone(),
                    })
                    .collect(),
            },
            ControlKind::Button => Kind::Button,
            ControlKind::Other { .. } => continue,
        };
        let key = control.key();
        let presented = presentation::present(&key, sentence_case(&control.name), kind);
        controls.push(CameraControl {
            label: presented.label,
            group: Group::for_key(&key),
            key,
            kind: presented.kind,
            format: presented.format,
            provider: Provider::Standard(control),
        });
    }

    if let Some(backend) = backend {
        for control in backend.controls {
            if !control.is_verified_on(camera) {
                continue;
            }
            controls.push(vendor_control(backend, control));
        }
    }
    controls.extend(SoftwareControl::ALL.map(SoftwareControl::control));
    controls.extend(SoftwareControl::lut_control());
    // A stable sort, so controls of the same rank keep the driver's order.
    controls.sort_by_key(|control| (control.group, presentation::rank(&control.key)));
    Ok(controls)
}

fn vendor_control(backend: &'static Backend, control: &'static VendorControl) -> CameraControl {
    let kind = match &control.value {
        ValueKind::Menu { items } | ValueKind::MenuBits { items, .. } => Kind::Menu {
            items: items
                .iter()
                .map(|item| MenuItem {
                    value: i64::from(item.value),
                    label: sentence_case(item.label),
                })
                .collect(),
        },
        ValueKind::U16 { minimum, maximum } => Kind::Range {
            minimum: i64::from(*minimum),
            maximum: i64::from(*maximum),
            step: 1,
        },
        ValueKind::I16 { minimum, maximum } => Kind::Range {
            minimum: i64::from(*minimum),
            maximum: i64::from(*maximum),
            step: 1,
        },
        ValueKind::Crop { .. } => Kind::Range {
            minimum: 0,
            maximum: 100,
            step: 1,
        },
        ValueKind::Switch { .. } | ValueKind::Flag { .. } => Kind::Toggle,
    };
    let presented = presentation::present(control.key, control.label.to_string(), kind);
    CameraControl {
        key: control.key.to_string(),
        label: presented.label,
        group: Group::for_key(control.key),
        kind: presented.kind,
        format: presented.format,
        provider: Provider::Vendor { backend, control },
    }
}

impl CameraControl {
    /// Reads the control's current value from the camera, or for a software
    /// control from `software`.
    pub fn read(&self, device: &VideoDevice, camera: &Camera, software: &Settings) -> Result<i64> {
        match &self.provider {
            Provider::Standard(standard) => {
                let value = device.control(standard.id).with_context(|| {
                    format!("couldn't read {} from {}", self.key, camera.name())
                })?;
                Ok(i64::from(value))
            }
            Provider::Vendor { control, .. } => backend::read(device, camera, control),
            Provider::Software(control) => Ok(control.get(software)),
        }
    }

    /// Returns whether the camera ignores this control at the moment, because
    /// of another setting: white balance temperature while automatic white
    /// balance is on, for example. `value_of` gives another control's current
    /// value by key, for vendor controls that depend on one.
    pub fn is_inactive(&self, value_of: impl Fn(&str) -> Option<i64>) -> bool {
        match &self.provider {
            // The driver tracks this, and we list the controls again to see
            // changes.
            Provider::Standard(standard) => standard.is_inactive(),
            Provider::Vendor { control, .. } => match &control.active_when {
                Some(condition) => !condition.holds(value_of),
                None => false,
            },
            Provider::Software(_) => false,
        }
    }
}

/// Turns a V4L2 control name such as "White Balance, Automatic" into "White
/// balance, automatic". Words in capitals, such as "ISO", are left as they
/// are.
fn sentence_case(text: &str) -> String {
    let mut out = String::new();
    for (index, word) in text.split(' ').enumerate() {
        if index > 0 {
            out.push(' ');
        }
        let is_acronym = word.len() > 1 && word.chars().all(|c| !c.is_lowercase());
        let mut chars = word.chars();
        if let Some(first) = chars.next() {
            if index == 0 {
                out.extend(first.to_uppercase());
            } else if is_acronym {
                out.push(first);
            } else {
                out.extend(first.to_lowercase());
            }
            out.push_str(chars.as_str());
        }
    }
    out
}

/// Writes controls on a thread of its own, keeping only the newest value
/// asked for each control and leaving the backend's spacing between vendor
/// writes. Stops when dropped.
pub struct Writer {
    shared: Arc<Shared>,
    software: Arc<Mutex<Settings>>,
    thread: Option<JoinHandle<()>>,
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
}

#[derive(Default)]
struct State {
    /// The newest value asked for each control, oldest request first, so
    /// a mode is written before the settings that depend on it.
    pending: VecDeque<(CameraControl, i64)>,
    stop: bool,
}

/// What the writer tells its owner after each write.
#[derive(Debug)]
pub enum WriteResult {
    Written { key: String },
    Failed { key: String, error: String },
}

impl Writer {
    /// Starts the writer thread. Software controls change `software`.
    /// `report` is called from the thread after each write to the camera.
    pub fn start(
        device: Arc<VideoDevice>,
        camera: Camera,
        software: Arc<Mutex<Settings>>,
        report: impl Fn(WriteResult) + Send + 'static,
    ) -> Writer {
        let shared = Arc::new(Shared {
            state: Mutex::new(State::default()),
            wake: Condvar::new(),
        });
        let thread = {
            let shared = shared.clone();
            thread::spawn(move || write_loop(&shared, &device, &camera, &report))
        };
        Writer {
            shared,
            software,
            thread: Some(thread),
        }
    }

    /// Asks for `control` to be set to `value`, replacing any value still
    /// waiting to be written for it. Software controls change at once.
    pub fn set(&self, control: &CameraControl, value: i64) {
        if let Provider::Software(software) = control.provider {
            // unwrap(): as for the writer's own lock below.
            software.set(&mut self.software.lock().unwrap(), value);
            return;
        }
        // unwrap(): the lock is only poisoned if the writer thread panicked
        // while holding it, which would be a bug.
        let mut state = self.shared.state.lock().unwrap();
        // A newer value for a control still waiting takes its place in the
        // queue.
        match state
            .pending
            .iter_mut()
            .find(|(waiting, _)| waiting.key == control.key)
        {
            Some(waiting) => waiting.1 = value,
            None => state.pending.push_back((control.clone(), value)),
        }
        self.shared.wake.notify_one();
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.shared.state.lock().unwrap().stop = true;
        self.shared.wake.notify_one();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn write_loop(
    shared: &Shared,
    device: &VideoDevice,
    camera: &Camera,
    report: &impl Fn(WriteResult),
) {
    // When each backend may next be written to, by backend name.
    let mut next_vendor_write: BTreeMap<&'static str, Instant> = BTreeMap::new();
    loop {
        let (control, value) = {
            let mut state = shared.state.lock().unwrap();
            loop {
                if state.stop {
                    return;
                }
                if let Some(next) = state.pending.pop_front() {
                    break next;
                }
                state = shared.wake.wait(state).unwrap();
            }
        };

        let result = match &control.provider {
            Provider::Standard(standard) => match device.set_control(standard.id, value as i32) {
                // A saved focus distance while autofocus is on, say: the
                // driver refuses it, and there's nothing to tell the user.
                Err(_) if is_inactive_now(device, standard.id) => Ok(()),
                result => result
                    .with_context(|| format!("couldn't set {} on {}", control.key, camera.name())),
            },
            Provider::Vendor {
                backend,
                control: vendor,
            } => {
                if let Some(next) = next_vendor_write.get(backend.name) {
                    thread::sleep(next.saturating_duration_since(Instant::now()));
                }
                let result = backend::write(device, camera, backend, vendor, value);
                next_vendor_write.insert(backend.name, Instant::now() + backend.write_spacing);
                result
            }
            // `Writer::set` handles these without the thread.
            Provider::Software(_) => continue,
        };
        let key = control.key;
        report(match result {
            Ok(()) => WriteResult::Written { key },
            Err(error) => WriteResult::Failed {
                key,
                error: format!("{error:#}"),
            },
        });
    }
}

/// Asks the driver whether a standard control is inactive at the moment.
fn is_inactive_now(device: &VideoDevice, id: u32) -> bool {
    device.controls().is_ok_and(|controls| {
        controls
            .iter()
            .any(|control| control.id == id && control.is_inactive())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sentence_case_lowers_later_words() {
        assert_eq!(
            sentence_case("White Balance Temperature"),
            "White balance temperature"
        );
    }

    #[test]
    fn sentence_case_keeps_acronyms() {
        assert_eq!(sentence_case("Auto ISO"), "Auto ISO");
    }

    #[test]
    fn software_controls_round_trip_through_settings() {
        let mut settings = Settings::default();
        for control in SoftwareControl::ALL {
            let CameraControl { kind, .. } = control.control();
            let value = match kind {
                Kind::Range { maximum, .. } => maximum,
                Kind::Toggle => 1,
                _ => panic!("{control:?} has an unexpected kind"),
            };
            control.set(&mut settings, value);
            assert_eq!(control.get(&settings), value, "{control:?}");
        }
    }

    #[test]
    fn software_controls_read_the_defaults_as_no_change() {
        let settings = Settings::default();
        assert_eq!(SoftwareControl::Zoom.get(&settings), 100);
        assert_eq!(SoftwareControl::Pan.get(&settings), 50);
        assert_eq!(SoftwareControl::Contrast.get(&settings), 100);
        assert_eq!(SoftwareControl::Mirror.get(&settings), 0);
    }

    #[test]
    fn groups_follow_the_control_model() {
        assert_eq!(Group::for_key("brightness"), Group::Image);
        assert_eq!(Group::for_key("exposure_time_absolute"), Group::Exposure);
        assert_eq!(Group::for_key("auto_exposure"), Group::Exposure);
        assert_eq!(Group::for_key("iso"), Group::Exposure);
        assert_eq!(
            Group::for_key("white_balance_automatic"),
            Group::WhiteBalance
        );
        assert_eq!(Group::for_key("focus_automatic_continuous"), Group::Focus);
        assert_eq!(Group::for_key("zoom_absolute"), Group::Framing);
        assert_eq!(Group::for_key("led1_mode"), Group::Other);
    }
}
