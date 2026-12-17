//! User preferences, saved as JSON in FontDropper/settings.json under the config folder
//! (%APPDATA% on Windows, ~/Library/Application Support on macOS).

use crate::engine::Options;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub delete_originals: bool,
    pub use_recycle_bin: bool,
    pub prefer_otf: bool,
    pub sweep_duplicates: bool,
    pub sample_text: String,
}

impl Default for Settings {
    fn default() -> Self {
        let o = Options::default();
        Self {
            delete_originals: o.delete_originals,
            use_recycle_bin: o.use_recycle_bin,
            prefer_otf: o.prefer_otf,
            sweep_duplicates: o.sweep_duplicates,
            sample_text: "The quick brown fox jumps over the lazy dog".to_string(),
        }
    }
}

impl Settings {
    fn path() -> Option<PathBuf> {
        Some(dirs::config_dir()?.join("FontDropper").join("settings.json"))
    }

    pub fn load() -> Self {
        Self::path()
            .and_then(|p| fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let Some(path) = Self::path() else { return };
        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = fs::write(path, json);
        }
    }

    pub fn options(&self) -> Options {
        Options {
            delete_originals: self.delete_originals,
            use_recycle_bin: self.use_recycle_bin,
            prefer_otf: self.prefer_otf,
            sweep_duplicates: self.sweep_duplicates,
        }
    }
}
