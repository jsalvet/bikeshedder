//! The user's projects: those cloned in the folders they named, and those they reviewed or added
//! one by one. The list is in `Store`; here is what changes it and keeps the windows up to date.

use crate::cli::{self, Target};
use crate::store::Store;
use crate::{git, util};
use anyhow::{Result, bail};
use gpui::{App, Global};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// What `Store` has about the projects.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Projects {
    /// Each project (host and path, as in `Target::project_key`) with its clone.
    pub clones: BTreeMap<String, PathBuf>,
    pub folders: Vec<PathBuf>,
    pub removed: BTreeMap<String, PathBuf>,
}

impl Global for Projects {}

impl Projects {
    pub fn load() -> Self {
        let store = Store::load();
        Self {
            clones: store.clones.into_iter().collect(),
            folders: store.folders,
            removed: store.removed,
        }
    }

    /// Host and path of each.
    pub fn names(&self) -> impl Iterator<Item = (&str, &str)> {
        self.clones.keys().filter_map(|key| key.split_once('/'))
    }

    pub fn contains(&self, target: &Target) -> bool {
        self.names()
            .any(|(host, project)| target.is_in(host, project))
    }

    /// Whether the user took the target's project off the list.
    pub fn is_removed(&self, target: &Target) -> bool {
        self.removed
            .keys()
            .filter_map(|key| key.split_once('/'))
            .any(|(host, project)| target.is_in(host, project))
    }

    /// How many of the projects are in a folder.
    pub fn count_in(&self, folder: &Path) -> usize {
        self.clones
            .values()
            .filter(|clone| clone.starts_with(folder))
            .count()
    }
}

pub fn init(cx: &mut App) {
    cx.set_global(Projects::load());
}

pub fn get(cx: &App) -> &Projects {
    cx.global()
}

/// Read the list again: a review that opened may have added to it, in another window too.
pub fn reload(cx: &mut App) {
    let projects = Projects::load();
    if *get(cx) != projects {
        cx.set_global(projects);
    }
}

/// Look for what is new or gone in the folders, in the background.
pub fn rescan(cx: &mut App) {
    let scan = cx.background_executor().spawn(async { scan() });
    cx.spawn(async move |cx| {
        scan.await;
        cx.update(reload);
    })
    .detach();
}

fn scan() {
    // A folder that isn't there may be on a disk that comes back.
    let folders = Store::load().folders.into_iter().filter(|f| f.is_dir());
    let found: Vec<Scanned> = folders
        .map(|f| {
            let projects = projects_of(clones_in(&f));
            (f, projects)
        })
        .collect();
    let mut store = Store::load();
    let before = store.clones.clone();
    refresh(&mut store, &found);
    if store.clones != before {
        Store::update(|s| refresh(s, &found));
    }
}

/// A folder, and the projects with a clone in it.
type Scanned = (PathBuf, Vec<(String, PathBuf)>);

/// Bring the list up to date with what is in the folders. Looking takes a while, so the user may
/// have taken some of them away since.
fn refresh(s: &mut Store, found: &[Scanned]) {
    let found: Vec<&Scanned> = found
        .iter()
        .filter(|(folder, _)| s.folders.contains(folder))
        .collect();
    s.clones
        .retain(|_, clone| clone.exists() || !found.iter().any(|(f, _)| clone.starts_with(f)));
    for (_, projects) in found {
        add_new(s, projects.clone());
    }
    let Store {
        clones, removed, ..
    } = &*s;
    let gone: Vec<String> = s
        .from_folders
        .iter()
        .filter(|key| !clones.contains_key(*key) && !removed.contains_key(*key))
        .cloned()
        .collect();
    for key in gone {
        s.from_folders.remove(&key);
    }
}

/// Add those that aren't on the list and weren't taken off it. Of several clones, the one in use
/// stays. Returns how many are new.
fn add_new(s: &mut Store, found: Vec<(String, PathBuf)>) -> usize {
    let mut added = 0;
    for (key, clone) in found {
        if s.taken_off(&key).is_some() {
            continue;
        }
        let known = s.listed(&key);
        if known.as_ref().is_none_or(|key| !s.clones[key].exists()) {
            added += known.is_none() as usize;
            let key = known.unwrap_or(key);
            s.from_folders.insert(key.clone());
            s.clones.insert(key, clone);
        }
    }
    added
}

fn projects_of(clones: Vec<PathBuf>) -> Vec<(String, PathBuf)> {
    clones
        .into_iter()
        .filter_map(|clone| Some((project_of(&clone)?, clone)))
        .collect()
}

/// Take a project off the list. Its clone stays.
pub fn remove(key: &str, cx: &mut App) {
    Store::update(|s| {
        let names: Vec<String> = s.clones.keys().cloned().collect();
        for name in names.into_iter().filter(|n| cli::same_project(n, key)) {
            if let Some(clone) = s.clones.remove(&name) {
                s.removed.insert(name, clone);
            }
        }
    });
    reload(cx);
}

/// Put a project back on the list.
pub fn restore(key: &str, cx: &mut App) {
    Store::update(|s| {
        if let Some(clone) = s.removed.get(key).cloned() {
            // As it was: a folder's still goes with the folder.
            let found = s.from_folders.contains(key);
            s.add_clone(key.into(), clone);
            if found {
                s.from_folders.insert(key.into());
            }
        }
    });
    reload(cx);
}

/// Stop looking in a folder, and take what it brought in off the list. Projects that were on the
/// list anyway stay, and so do all the clones.
pub fn remove_folder(folder: &Path, cx: &mut App) {
    Store::update(|s| forget_folder(s, folder));
    reload(cx);
}

fn forget_folder(s: &mut Store, folder: &Path) {
    s.folders.retain(|f| f != folder);
    let (others, found) = (s.folders.clone(), std::mem::take(&mut s.from_folders));
    let keep = |key: &String, clone: &PathBuf| {
        !found.contains(key)
            || !clone.starts_with(folder)
            || others.iter().any(|f| clone.starts_with(f))
    };
    s.clones.retain(|key, clone| keep(key, clone));
    s.removed.retain(|key, clone| keep(key, clone));
    s.from_folders = found
        .into_iter()
        .filter(|key| s.clones.contains_key(key) || s.removed.contains_key(key))
        .collect();
}

/// Add the clone at `folder`, or else the folder and the clones in it. Returns how many projects
/// are new on the list. Blocks; `reload` afterwards.
pub fn add(folder: &Path) -> Result<usize> {
    let folder = util::canonicalize(folder).unwrap_or_else(|_| folder.into());
    let clones = clones_at(&folder);
    // One that isn't just somewhere in the folder.
    let is_clone = matches!(&clones[..], [clone] if folder.starts_with(clone));
    let mut found = projects_of(clones);
    if found.is_empty() {
        bail!(
            "There are no clones of GitHub or GitLab projects in {}",
            crate::config::shorten(&folder)
        );
    }
    let mut added = 0;
    Store::update(|s| {
        if is_clone {
            let (key, clone) = found.remove(0);
            added = s.listed(&key).is_none() as usize;
            s.add_clone(key, clone);
        } else {
            added = add_new(s, found);
            if !s.folders.contains(&folder) {
                s.folders.push(folder);
            }
        }
    });
    Ok(added)
}

/// Use the clone of `target`'s project at `folder` or in it. Blocks.
pub fn add_for(target: &Target, folder: &Path) -> Result<PathBuf> {
    let Some(clone) = clones_at(folder)
        .into_iter()
        .find(|clone| git::remote_for(clone, &target.host, &target.project).is_some())
    else {
        bail!(
            "There is no clone of {} in {}",
            target.project,
            crate::config::shorten(folder)
        );
    };
    Store::update(|s| s.add_clone(target.project_key(), clone.clone()));
    Ok(clone)
}

/// What the remotes of the clones at `folder` or in it call the projects on `host`. Blocks.
pub fn names_at(folder: &Path, host: &str) -> Vec<String> {
    let mut names: Vec<String> = clones_at(folder)
        .iter()
        .flat_map(|clone| git::remotes(clone))
        .filter_map(|(_, url)| cli::parse_remote(&url))
        .filter(|(h, project)| cli::same_host(h, host) && project.contains('/'))
        .map(|(_, project)| project)
        .collect();
    names.sort();
    names.dedup();
    names
}

/// The repository at `folder`, the main one if that is a worktree. Otherwise those in it, or else
/// the one it is in.
fn clones_at(folder: &Path) -> Vec<PathBuf> {
    let root = git::repo_root(folder);
    if !folder.join(".git").exists() {
        // Before the one it is in: some people's home folder is a repository.
        let inside = clones_in(folder);
        if !inside.is_empty() {
            return inside;
        }
    }
    root.map(|root| git::common_repo_root(&root).unwrap_or(root))
        .into_iter()
        .collect()
}

/// How deep to look: groups on GitLab have groups, and people sort their projects into folders.
const DEPTH: usize = 5;

/// The repositories in a folder. Doesn't look inside them, so their submodules don't count, and
/// neither do worktrees, whose `.git` is a file.
fn clones_in(folder: &Path) -> Vec<PathBuf> {
    fn look(folder: &Path, depth: usize, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(folder) else {
            return;
        };
        // Not through links, which can lead back up.
        let mut folders: Vec<_> = entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| e.path())
            .collect();
        folders.sort();
        for path in folders {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            if path.join(".git").is_dir() {
                out.push(path);
            } else if depth > 1
                && !path.join(".git").exists()
                && !name.starts_with('.')
                && name != "node_modules"
                && name != "target"
            {
                look(&path, depth - 1, out);
            }
        }
    }
    let mut out = vec![];
    look(
        &util::canonicalize(folder).unwrap_or_else(|_| folder.into()),
        DEPTH,
        &mut out,
    );
    out
}

/// The project a clone is of. For a clone of a fork, that is the one it was forked from, where
/// its changes are reviewed, if there is an `upstream`.
fn project_of(clone: &Path) -> Option<String> {
    let remotes = git::remotes(clone);
    let upstream = remotes.iter().find(|(name, _)| name == "upstream");
    upstream.into_iter().chain(&remotes).find_map(|(_, url)| {
        let (host, project) = cli::parse_remote(url)?;
        // A name without a dot is an alias from the SSH configuration, or a drive on Windows.
        (host.contains('.') && project.contains('/') && !cli::is_other_service(&host))
            .then(|| format!("{host}/{project}"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clone(path: &Path, remotes: &[(&str, &str)]) {
        std::fs::create_dir_all(path).unwrap();
        git::git(path, &["init", "-q"]).unwrap();
        for (name, url) in remotes {
            git::git(path, &["remote", "add", name, url]).unwrap();
        }
    }

    #[test]
    fn finds_clones_in_folders_but_not_in_clones() {
        let dir = tempfile::tempdir().unwrap();
        let root = util::canonicalize(dir.path()).unwrap();
        for name in [
            "app",
            "app/vendor/lib",
            "group/sub/api",
            ".cache/tool",
            "web/node_modules/pkg",
        ] {
            clone(&root.join(name), &[]);
        }
        std::fs::create_dir_all(root.join("worktree/inner")).unwrap();
        std::fs::write(root.join("worktree/.git"), "gitdir: elsewhere").unwrap();
        assert_eq!(
            clones_in(&root),
            [root.join("app"), root.join("group/sub/api")]
        );
    }

    #[test]
    fn a_fork_is_reviewed_where_it_came_from() {
        let dir = tempfile::tempdir().unwrap();
        let project = |name: &str, remotes: &[(&str, &str)]| {
            clone(&dir.path().join(name), remotes);
            project_of(&dir.path().join(name))
        };
        assert_eq!(
            project(
                "a",
                &[
                    ("origin", "git@github.com:me/app.git"),
                    ("upstream", "https://github.com/acme/app")
                ]
            )
            .as_deref(),
            Some("github.com/acme/app")
        );
        assert_eq!(
            project(
                "b",
                &[("origin", "git@gitlab.example.com:group/sub/api.git")]
            )
            .as_deref(),
            Some("gitlab.example.com/group/sub/api")
        );
        assert_eq!(
            project("c", &[("origin", "work:acme/app.git")]),
            None,
            "an SSH alias"
        );
        assert_eq!(project("d", &[]), None);
        assert_eq!(
            project("e", &[("origin", "git@bitbucket.org:acme/app.git")]),
            None,
            "neither GitHub nor GitLab"
        );
    }

    #[test]
    fn what_was_taken_off_or_is_in_use_stays_so() {
        let dir = tempfile::tempdir().unwrap();
        let here = dir.path().to_path_buf();
        let mut s = Store::default();
        s.clones.insert("h/used".into(), here.clone());
        s.clones.insert("h/gone".into(), here.join("gone"));
        s.removed.insert("h/off".into(), here.clone());
        let other = here.join("other");
        let found =
            ["h/used", "h/gone", "h/off", "h/new"].map(|key| (key.to_string(), other.clone()));
        assert_eq!(add_new(&mut s, found.into()), 1);
        assert_eq!(
            (&s.clones["h/used"], &s.clones["h/gone"], &s.clones["h/new"]),
            (&here, &other, &other)
        );
        assert!(!s.clones.contains_key("h/off"));
        s.add_clone("h/off".into(), here);
        assert!(s.clones.contains_key("h/off") && s.removed.is_empty());
    }

    #[test]
    fn a_folder_taken_away_while_it_is_looked_through_stays_away() {
        let dir = tempfile::tempdir().unwrap();
        let folder = |name: &str| {
            let folder = dir.path().join(name);
            std::fs::create_dir_all(folder.join("app")).unwrap();
            let clone = folder.join("app");
            (folder, vec![(format!("h.org/{name}/app"), clone)])
        };
        let found = [folder("kept"), folder("gone")];
        let mut s = Store {
            folders: vec![found[0].0.clone(), found[1].0.clone()],
            ..Default::default()
        };
        refresh(&mut s, &found);
        assert_eq!(s.clones.len(), 2);
        forget_folder(&mut s, &found[1].0);
        refresh(&mut s, &found);
        assert_eq!(s.clones.keys().collect::<Vec<_>>(), ["h.org/kept/app"]);
    }

    #[test]
    fn a_folder_takes_away_only_what_it_brought() {
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path().join("work");
        for name in ["reviewed", "found", "off"] {
            std::fs::create_dir_all(work.join(name)).unwrap();
        }
        let mut s = Store::default();
        // Reviewed before the folder was added.
        s.add_clone("h/reviewed".into(), work.join("reviewed"));
        s.folders.push(work.clone());
        add_new(
            &mut s,
            vec![
                ("h/reviewed".into(), work.join("reviewed")),
                ("h/found".into(), work.join("found")),
                ("h/off".into(), work.join("off")),
            ],
        );
        // Reviewing one the folder brought doesn't make it stay without the folder.
        s.add_clone("h/found".into(), work.join("found"));
        s.clones
            .remove("h/off")
            .map(|clone| s.removed.insert("h/off".into(), clone));
        forget_folder(&mut s, &work);
        assert_eq!(s.clones.keys().collect::<Vec<_>>(), ["h/reviewed"]);
        assert!(s.removed.is_empty() && s.from_folders.is_empty() && s.folders.is_empty());
    }
}
