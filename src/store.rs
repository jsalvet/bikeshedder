//! Small persistent state: remembered clones, viewed files, review baselines.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;

#[derive(Default, Serialize, Deserialize)]
pub struct Store {
    /// project key (host/path) -> local clone path. These are the user's projects, which the
    /// settings list (see `projects`).
    #[serde(default)]
    pub clones: HashMap<String, PathBuf>,
    /// Folders the user keeps clones in. What is cloned there joins the projects.
    #[serde(default)]
    pub folders: Vec<PathBuf>,
    /// Projects the user took off the list, with their clones, so `folders` don't bring them back.
    #[serde(default)]
    pub removed: BTreeMap<String, PathBuf>,
    /// Projects that are on the list, or were taken off it, only because one of `folders` had
    /// them. Taking the folder away takes them too, and only them.
    #[serde(default)]
    pub found: BTreeSet<String>,
    /// MR key -> per-MR state
    #[serde(default)]
    pub mrs: HashMap<String, MrState>,
    /// The services asked for reviews the last time, so the next time needn't wait for
    /// `gh` and `glab` to say where the user is signed in.
    #[serde(default)]
    pub services: Vec<(crate::cli::ForgeKind, String)>,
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
    /// Put a project on the list, also one that was taken off.
    pub fn add_clone(&mut self, project: String, clone: PathBuf) {
        // A clone a folder brought in stays one, also once reviewed.
        if self.clones.get(&project) != Some(&clone) {
            self.found.remove(&project);
        }
        self.removed.remove(&project);
        self.clones.insert(project, clone);
    }

    /// The saved noise level and the last one other than Off, with their defaults.
    pub fn noise(&self) -> (crate::classify::Level, crate::classify::Level) {
        use crate::classify::Level;
        let level = match (self.noise_level, self.hide_noise) {
            (Some(i), _) => Level::from_index(i as usize),
            (None, Some(false)) => Level::Off,
            _ => Level::default(),
        };
        let last = self
            .last_noise_level
            .map(|i| Level::from_index(i as usize))
            .filter(|l| *l != Level::Off)
            .unwrap_or_default();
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

pub fn path() -> PathBuf {
    crate::util::data_dir().join("state.json")
}

impl Store {
    pub fn load() -> Store {
        std::fs::read(path())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    /// Re-read, apply `f`, write back atomically. Keeps concurrent windows from clobbering each other.
    pub fn update(f: impl FnOnce(&mut Store)) {
        let mut s = Store::load();
        f(&mut s);
        let p = path();
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = p.with_extension(format!("json.{}", std::process::id()));
        if let Ok(bytes) = serde_json::to_vec_pretty(&s)
            && std::fs::write(&tmp, bytes).is_ok()
        {
            let _ = std::fs::rename(&tmp, &p);
        }
    }

    pub fn mr(key: &str) -> MrState {
        Store::load().mrs.get(key).cloned().unwrap_or_default()
    }
}
