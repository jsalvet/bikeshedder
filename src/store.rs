//! Small persistent state: remembered clones, viewed files, review baselines.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Default, Serialize, Deserialize)]
pub struct Store {
    /// project key (host/path) -> local clone path
    #[serde(default)]
    pub clones: HashMap<String, PathBuf>,
    /// MR key -> per-MR state
    #[serde(default)]
    pub mrs: HashMap<String, MrState>,
    /// Sidebar width in pixels, as last dragged (all windows share it).
    #[serde(default)]
    pub sidebar_width: Option<f32>,
    /// Search panel height in pixels, as last dragged (all windows share it).
    #[serde(default)]
    pub panel_height: Option<f32>,
    /// The old Hide noise switch: read only to carry an "off" over to `noise_level`.
    #[serde(default)]
    pub hide_noise: Option<bool>,
    /// The noise level, as last set (all windows share it), and the last one other than Off,
    /// which ⌘⇧H switches back to.
    #[serde(default)]
    pub noise_level: Option<u8>,
    #[serde(default)]
    pub last_noise_level: Option<u8>,
}

impl Store {
    /// The saved noise level and the last one other than Off, with their defaults.
    pub fn noise(&self) -> (crate::classify::Level, crate::classify::Level) {
        use crate::classify::Level;
        let level = match (self.noise_level, self.hide_noise) {
            (Some(i), _) => Level::from_index(i as usize),
            (None, Some(false)) => Level::Off,
            _ => Level::default(),
        };
        let last = self.last_noise_level.map(|i| Level::from_index(i as usize)).filter(|l| *l != Level::Off).unwrap_or_default();
        (level, last)
    }
}

#[derive(Default, Clone, Serialize, Deserialize)]
pub struct MrState {
    /// path -> fingerprint of the file's diff when it was marked viewed
    #[serde(default)]
    pub viewed: HashMap<String, String>,
    /// Head SHA the user explicitly marked as reviewed in this tool, and when.
    #[serde(default)]
    pub reviewed: Option<(String, DateTime<Utc>)>,
}

const FILE: &str = "state.json";

fn path() -> PathBuf {
    crate::util::data_dir().join(FILE)
}

impl Store {
    pub fn load() -> Store {
        Store::load_from(&path())
    }

    fn load_from(path: &Path) -> Store {
        std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    /// Re-read, apply `f`, write back atomically. Keeps concurrent windows from clobbering each other.
    pub fn update(f: impl FnOnce(&mut Store)) {
        Store::update_at(&path(), f);
    }

    fn update_at(p: &Path, f: impl FnOnce(&mut Store)) {
        let mut s = Store::load_from(p);
        f(&mut s);
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = p.with_extension(format!("json.{}", std::process::id()));
        if let Ok(bytes) = serde_json::to_vec_pretty(&s) {
            if std::fs::write(&tmp, bytes).is_ok() {
                let _ = std::fs::rename(&tmp, p);
            }
        }
    }

    /// The data folder is now `data`: `moved` says where the clones that were in it are.
    pub fn move_clones(data: &Path, moved: impl Fn(&Path) -> Option<PathBuf>) {
        let path = data.join(FILE);
        if Store::load_from(&path).clones.values().any(|clone| moved(clone).is_some()) {
            Store::update_at(&path, |s| {
                for clone in s.clones.values_mut() {
                    *clone = moved(clone).unwrap_or_else(|| clone.clone());
                }
            });
        }
    }

    pub fn mr(key: &str) -> MrState {
        Store::load().mrs.get(key).cloned().unwrap_or_default()
    }
}
