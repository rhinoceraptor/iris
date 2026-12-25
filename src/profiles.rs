//! Settings per camera, saved as TOML in `$XDG_CONFIG_HOME/iris/cameras/` and
//! applied again whenever iris opens the camera.
//!
//! A profile holds only the controls the user changed, by key, so everything
//! else stays as the camera has it.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::controls::{CameraControl, Writer};
use crate::device::Camera;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    /// Control values by key, such as `brightness = 60`.
    #[serde(default)]
    pub controls: BTreeMap<String, i64>,
}

/// The directory profiles live in: `$XDG_CONFIG_HOME/iris/cameras`, or
/// `~/.config/iris/cameras` when `XDG_CONFIG_HOME` isn't set.
pub fn directory() -> Result<PathBuf> {
    Ok(config_directory()?.join("cameras"))
}

/// Returns iris's configuration directory, `$XDG_CONFIG_HOME/iris`.
pub fn config_directory() -> Result<PathBuf> {
    let config = match env::var_os("XDG_CONFIG_HOME") {
        Some(path) if !path.is_empty() => PathBuf::from(path),
        _ => {
            let home = env::var_os("HOME").context("neither XDG_CONFIG_HOME nor HOME is set")?;
            PathBuf::from(home).join(".config")
        }
    };
    Ok(config.join("iris"))
}

/// The profile file's name for a camera: its serial number if it reports
/// one, otherwise its USB ID, which two cameras of the same model share.
pub fn file_name(camera: &Camera) -> String {
    let id = camera.usb.id;
    let name = match &camera.usb.serial {
        Some(serial) => format!("{:04x}-{:04x}-{serial}", id.vendor, id.product),
        None => format!("{:04x}-{:04x}", id.vendor, id.product),
    };
    // Serial numbers come from the device, so keep only characters that are
    // safe in a file name.
    let name: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("{name}.toml")
}

impl Profile {
    /// Loads the camera's profile from `directory`, or an empty one if it has
    /// none yet.
    pub fn load(directory: &Path, camera: &Camera) -> Result<Profile> {
        let path = directory.join(file_name(camera));
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(Profile::default());
            }
            Err(error) => {
                return Err(error).with_context(|| format!("couldn't read {}", path.display()));
            }
        };
        toml::from_str(&text).with_context(|| format!("couldn't parse {}", path.display()))
    }

    /// Saves the camera's profile in `directory`, creating it if needed.
    pub fn save(&self, directory: &Path, camera: &Camera) -> Result<()> {
        fs::create_dir_all(directory)
            .with_context(|| format!("couldn't create {}", directory.display()))?;
        let path = directory.join(file_name(camera));
        let mut text = format!(
            "# iris settings for the {} ({}), applied whenever iris opens it.\n\n",
            camera.name(),
            camera.usb.id
        );
        // unwrap(): a map of strings to integers always serialises.
        text.push_str(&toml::to_string(self).unwrap());
        // Write a temporary file and rename it, so a crash never leaves half
        // a profile.
        let temporary = path.with_extension("toml.tmp");
        fs::write(&temporary, text)
            .with_context(|| format!("couldn't write {}", temporary.display()))?;
        fs::rename(&temporary, &path)
            .with_context(|| format!("couldn't replace {}", path.display()))
    }

    /// Asks `writer` to apply the profile's values, in the order of
    /// `controls`, so a mode such as manual exposure is set before the values
    /// that depend on it. Returns the keys in the profile that the camera
    /// doesn't have.
    pub fn apply(&self, controls: &[CameraControl], writer: &Writer) -> Vec<String> {
        for control in controls {
            if let Some(value) = self.controls.get(&control.key) {
                writer.set(control, *value);
            }
        }
        self.controls
            .keys()
            .filter(|key| !controls.iter().any(|control| &control.key == *key))
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::{UsbDevice, UsbId};

    fn camera(serial: Option<&str>) -> Camera {
        Camera {
            usb: UsbDevice {
                id: UsbId {
                    vendor: 0x046d,
                    product: 0x082d,
                },
                bcd_device: 0x0011,
                manufacturer: None,
                product: Some("HD Pro Webcam C920".to_string()),
                serial: serial.map(str::to_string),
                sysfs_path: PathBuf::from("/sys/fake"),
            },
            video_control: None,
            nodes: Vec::new(),
        }
    }

    #[test]
    fn file_name_uses_the_serial_number() {
        assert_eq!(file_name(&camera(Some("ABC123"))), "046d-082d-ABC123.toml");
        assert_eq!(file_name(&camera(None)), "046d-082d.toml");
    }

    #[test]
    fn file_name_replaces_unsafe_characters() {
        assert_eq!(file_name(&camera(Some("../x y"))), "046d-082d-___x_y.toml");
    }

    #[test]
    fn a_saved_profile_loads_back() {
        let directory = tempfile::tempdir().unwrap();
        let camera = camera(Some("ABC123"));
        let mut profile = Profile::default();
        profile.controls.insert("brightness".to_string(), 60);
        profile
            .controls
            .insert("exposure_compensation".to_string(), -100);
        profile.save(directory.path(), &camera).unwrap();

        assert_eq!(Profile::load(directory.path(), &camera).unwrap(), profile);
        let text = fs::read_to_string(directory.path().join("046d-082d-ABC123.toml")).unwrap();
        assert!(text.contains("brightness = 60"), "{text}");
    }

    #[test]
    fn a_missing_profile_is_empty() {
        let directory = tempfile::tempdir().unwrap();
        let profile = Profile::load(directory.path(), &camera(None)).unwrap();
        assert!(profile.controls.is_empty());
    }
}
