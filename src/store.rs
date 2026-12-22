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
    pub from_folders: BTreeSet<String>,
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
    /// Put a project on the list, also one that was taken off. It keeps the name it had there: a
    /// remote and the service may spell it differently.
    pub fn add_clone(&mut self, project: String, clone: PathBuf) {
        let project = self
            .listed(&project)
            .or_else(|| self.taken_off(&project))
            .unwrap_or(project);
        // A clone a folder brought in stays one, also once reviewed.
        if self.clones.get(&project) != Some(&clone) {
            self.from_folders.remove(&project);
        }
        self.removed
            .retain(|key, _| !crate::cli::same_project(key, &project));
        self.clones.insert(project, clone);
    }

    /// The name that a project has on the list, if it is there.
    pub fn listed(&self, project: &str) -> Option<String> {
        if self.clones.contains_key(project) {
            return Some(project.into());
        }
        let mut names = self.clones.keys();
        names
            .find(|key| crate::cli::same_project(key, project))
            .cloned()
    }

    /// The name that a project had on the list, if it was taken off.
    pub fn taken_off(&self, project: &str) -> Option<String> {
        let mut names = self.removed.keys();
        names
            .find(|key| crate::cli::same_project(key, project))
            .cloned()
    }

    /// The service that a remote's host belongs to. Its name can have a port, which a remote for
    /// SSH doesn't say.
    pub fn service_of(&self, host: &str) -> Option<&(crate::cli::ForgeKind, String)> {
        let exact = self
            .services
            .iter()
            .find(|(_, h)| h.eq_ignore_ascii_case(host));
        exact.or_else(|| {
            // One that does say another port is another service.
            let mut services = self.services.iter().filter(|_| !host.contains(':'));
            services.find(|(_, h)| crate::cli::same_host(h, host))
        })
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
        let mut store: Store = std::fs::read(path())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        store.unify_keys();
        store
    }

    /// Bring the reviews saved before the case of their keys stopped to count under the ones they
    /// have now.
    fn unify_keys(&mut self) {
        let old: Vec<String> = self
            .mrs
            .keys()
            .filter(|key| crate::cli::review_key(key) != **key)
            .cloned()
            .collect();
        for key in old {
            let Some(state) = self.mrs.remove(&key) else {
                continue;
            };
            let known = self.mrs.entry(crate::cli::review_key(&key)).or_default();
            for (path, seen) in state.viewed {
                known.viewed.entry(path).or_insert(seen);
            }
            let at = |r: &Option<(String, DateTime<Utc>)>| r.as_ref().map(|(_, at)| *at);
            if at(&state.reviewed) > at(&known.reviewed) {
                known.reviewed = state.reviewed;
            }
        }
    }

    /// Re-read, apply `f`, write back atomically. Keeps concurrent windows from clobbering each other.
    pub fn update(f: impl FnOnce(&mut Store)) {
        // Threads of this process would lose each other's changes, and share the temporary file.
        static WRITING: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _writing = WRITING.lock().unwrap_or_else(|e| e.into_inner());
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::ForgeKind;

    #[test]
    fn a_project_is_on_the_list_once_however_it_is_spelled() {
        let mut s = Store::default();
        s.add_clone("github.com/acme/app".into(), "/app".into());
        s.from_folders.insert("github.com/acme/app".into());
        s.add_clone("github.com/Acme/App".into(), "/app".into());
        assert_eq!(s.clones.keys().collect::<Vec<_>>(), ["github.com/acme/app"]);
        assert!(s.from_folders.contains("github.com/acme/app"));

        // Taken off and reviewed again, under the service's name for it.
        let clone = s.clones.remove("github.com/acme/app").unwrap();
        s.removed.insert("github.com/acme/app".into(), clone);
        s.add_clone("github.com/Acme/App".into(), "/app".into());
        assert!(s.removed.is_empty());
        assert_eq!(s.clones.keys().collect::<Vec<_>>(), ["github.com/acme/app"]);
    }

    #[test]
    fn reviews_saved_in_another_case_are_kept() {
        let at = |day| format!("2026-12-0{day}T10:00:00Z").parse().unwrap();
        let state = |path: &str, sha: &str, day| MrState {
            viewed: [(path.to_string(), "seen".to_string())].into(),
            reviewed: Some((sha.into(), at(day))),
        };
        let mrs = [
            ("github.com/Acme/App!1".into(), state("a", "new", 2)),
            ("github.com/acme/app!1".into(), state("b", "old", 1)),
            ("local/App!1".into(), state("c", "x", 1)),
        ];
        let mut s = Store {
            mrs: mrs.into(),
            ..Default::default()
        };
        s.unify_keys();
        assert_eq!(s.mrs.len(), 2);
        let merged = &s.mrs["github.com/acme/app!1"];
        assert_eq!(merged.viewed.len(), 2);
        assert_eq!(merged.reviewed.as_ref().unwrap().0, "new");
        assert!(s.mrs.contains_key("local/App!1"));
    }

    #[test]
    fn a_remote_for_ssh_belongs_to_the_service_with_a_port() {
        let s = Store {
            services: vec![
                (ForgeKind::GitLab, "git.example.org:8443".into()),
                (ForgeKind::GitHub, "github.com".into()),
            ],
            ..Default::default()
        };
        let of = |host| s.service_of(host).map(|(_, name)| name.as_str());
        assert_eq!(of("git.example.org"), Some("git.example.org:8443"));
        assert_eq!(of("GitHub.com"), Some("github.com"));
        assert_eq!(of("git.example.org:9000"), None);
        assert_eq!(of("gitlab.com"), None);
    }
}
