//! The generic control model: every setting a camera offers, whether it's a
//! standard V4L2 control or a vendor extension unit control, as one list
//! grouped the way the GUI shows it.
//!
//! Writes go through a `Writer`, which runs on its own thread, keeps only the
//! newest value for each control, and leaves each backend's write spacing
//! between vendor writes. A slider dragged across its range therefore sends a
//! handful of writes rather than hundreds.

use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use anyhow::{Context, Result};

use crate::backend::{self, Backend, ValueKind, VendorControl};
use crate::device::Camera;
use crate::device::v4l2::{self, ControlKind, VideoDevice};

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
            Group::Audio => "Audio",
            Group::Other => "Other",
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
            "gestures" => Group::AiFraming,
            "noise_reduction" => Group::Audio,
            _ => Group::Other,
        }
    }
}

/// Lists the controls a camera offers, standard ones first, then the vendor
/// ones from its backend. Vendor controls not yet verified on this camera's
/// model are left out, as are read only and write only controls and V4L2
/// types we don't handle.
pub fn list(device: &VideoDevice, camera: &Camera) -> Result<Vec<CameraControl>> {
    let mut controls = Vec::new();
    for control in device.controls()? {
        if control.is_read_only() || control.is_write_only() {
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
        controls.push(CameraControl {
            label: sentence_case(&control.name),
            group: Group::for_key(&key),
            key,
            kind,
            provider: Provider::Standard(control),
        });
    }

    if let Some(backend) = backend::for_camera(camera) {
        for control in backend.controls {
            if !control.is_verified_on(camera) {
                continue;
            }
            controls.push(vendor_control(backend, control));
        }
    }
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
        ValueKind::Switch { .. } => Kind::Toggle,
    };
    CameraControl {
        key: control.key.to_string(),
        label: control.label.to_string(),
        group: Group::for_key(control.key),
        kind,
        provider: Provider::Vendor { backend, control },
    }
}

impl CameraControl {
    /// Reads the control's current value from the camera.
    pub fn read(&self, device: &VideoDevice, camera: &Camera) -> Result<i64> {
        match &self.provider {
            Provider::Standard(standard) => {
                let value = device.control(standard.id).with_context(|| {
                    format!("couldn't read {} from {}", self.key, camera.name())
                })?;
                Ok(i64::from(value))
            }
            Provider::Vendor { control, .. } => backend::read(device, camera, control),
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
                Some(condition) => value_of(condition.key) != Some(condition.value),
                None => false,
            },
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
    thread: Option<JoinHandle<()>>,
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
}

#[derive(Default)]
struct State {
    /// The newest value asked for each control, by key.
    pending: BTreeMap<String, (CameraControl, i64)>,
    stop: bool,
}

/// What the writer tells its owner after each write.
#[derive(Debug)]
pub enum WriteResult {
    Written { key: String },
    Failed { key: String, error: String },
}

impl Writer {
    /// Starts the writer thread. `report` is called from that thread after
    /// each write.
    pub fn start(
        device: Arc<VideoDevice>,
        camera: Camera,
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
            thread: Some(thread),
        }
    }

    /// Asks for `control` to be set to `value`, replacing any value still
    /// waiting to be written for it.
    pub fn set(&self, control: &CameraControl, value: i64) {
        // unwrap(): the lock is only poisoned if the writer thread panicked
        // while holding it, which would be a bug.
        let mut state = self.shared.state.lock().unwrap();
        state
            .pending
            .insert(control.key.clone(), (control.clone(), value));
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
                if let Some(key) = state.pending.keys().next().cloned() {
                    break state.pending.remove(&key).unwrap();
                }
                state = shared.wake.wait(state).unwrap();
            }
        };

        let result = match &control.provider {
            Provider::Standard(standard) => device
                .set_control(standard.id, value as i32)
                .with_context(|| format!("couldn't set {} on {}", control.key, camera.name())),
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
