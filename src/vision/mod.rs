//! Inference on the CPU with tract: person segmentation for background
//! effects, and later face detection for software framing.
//!
//! Models aren't in the repository or the package yet. They're looked for
//! in `$XDG_DATA_HOME/iris/models/`, then in `models/` under the current
//! directory.

use std::env;
use std::path::PathBuf;

use anyhow::{Context, Result};

pub mod segmentation;

/// Finds a model file by name.
pub fn model_path(name: &str) -> Result<PathBuf> {
    let mut candidates = Vec::new();
    let data = match env::var_os("XDG_DATA_HOME") {
        Some(path) if !path.is_empty() => Some(PathBuf::from(path)),
        _ => env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")),
    };
    if let Some(data) = data {
        candidates.push(data.join("iris").join("models").join(name));
    }
    candidates.push(PathBuf::from("models").join(name));
    candidates
        .iter()
        .find(|path| path.is_file())
        .cloned()
        .with_context(|| {
            let places: Vec<String> = candidates
                .iter()
                .map(|path| path.display().to_string())
                .collect();
            format!("couldn't find the model {name} in {}", places.join(" or "))
        })
}
