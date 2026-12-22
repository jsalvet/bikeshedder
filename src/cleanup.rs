//! The disk space that reviews take, and giving it back once they are finished. Only touches
//! what the app made: the worktrees in its data folder.

use crate::cli::{self, LOCAL_HOST, Target};
use crate::forge::Forge;
use crate::store::Store;
use crate::{git, instance, util};
use anyhow::{Result, bail};
use std::path::{Path, PathBuf};

/// The worktree of a review.
#[derive(Clone, Debug, PartialEq)]
pub struct Worktree {
    pub dir: PathBuf,
    pub target: Target,
}

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    /// "merged" or "closed".
    Finished(String),
    /// Not merged or closed, or a `--local` review, which has no server to say so.
    Open,
    /// Its window is open.
    InUse,
}

impl Worktree {
    pub fn is_local(&self) -> bool {
        self.target.host == LOCAL_HOST
    }

    /// Asks the server, so it blocks for long.
    pub fn state(&self, forge: &dyn Forge) -> Result<State> {
        if instance::is_open(&instance::address(&self.target.key())) {
            return Ok(State::InUse);
        }
        if self.is_local() {
            return Ok(State::Open);
        }
        let state = forge.mr_state()?;
        Ok(if state == "merged" || state == "closed" {
            State::Finished(state)
        } else {
            State::Open
        })
    }

    /// Unless its window opened since `state` said otherwise.
    pub fn remove(&self) -> Result<()> {
        if instance::is_open(&instance::address(&self.target.key())) {
            bail!("its window is open");
        }
        match git::common_repo_root(&self.dir) {
            Some(main) => git::remove_worktree(&main, &self.dir)?,
            // The clone it belongs to is gone.
            None => std::fs::remove_dir_all(&self.dir)?,
        }
        // The folders for its project and host, if that was the last review there.
        let root = root();
        for parent in self
            .dir
            .ancestors()
            .skip(1)
            .take_while(|p| p.starts_with(&root) && **p != root)
        {
            if std::fs::remove_dir(parent).is_err() {
                break;
            }
        }
        Ok(())
    }
}

fn root() -> PathBuf {
    util::data_dir().join("worktrees")
}

/// The worktrees of all reviews.
pub fn worktrees() -> Vec<Worktree> {
    let root = root();
    let services = Store::load().services;
    let mut dirs = vec![];
    collect(&root, &mut dirs);
    let worktree = |dir: PathBuf| {
        let rel = util::slashes(dir.strip_prefix(&root).ok()?);
        let (project, number) = rel.rsplit_once('/')?;
        let (host, project) = project.split_once('/')?;
        let host = host.replace('_', ":");
        let kind = services
            .iter()
            .find(|(_, h)| *h == host)
            .map_or_else(|| cli::kind_for_host(&host), |(kind, _)| *kind);
        let target = Target {
            kind,
            host,
            project: project.into(),
            number: number.parse().ok()?,
        };
        Some(Worktree { dir, target })
    };
    dirs.into_iter().filter_map(worktree).collect()
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    if dir.join(".git").exists() {
        out.push(dir.to_path_buf());
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut dirs: Vec<_> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path())
        .collect();
    dirs.sort();
    for dir in dirs {
        collect(&dir, out);
    }
}

/// How much the clones the app made take.
pub fn clones_size() -> u64 {
    size(&util::data_dir().join("clones"))
}

/// How much a folder takes on the disk. Blocks: it looks at every file.
pub fn size(dir: &Path) -> u64 {
    let mut seen = std::collections::HashSet::new();
    let mut total = 0;
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            // Of a link itself, not of what it leads to: worktrees link to the packages of clones.
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                dirs.push(entry.path());
            } else {
                total += on_disk(&meta, &mut seen);
            }
        }
    }
    total
}

/// Cargo gives some files two names. They take their space once.
#[cfg(unix)]
fn on_disk(meta: &std::fs::Metadata, seen: &mut std::collections::HashSet<(u64, u64)>) -> u64 {
    use std::os::unix::fs::MetadataExt as _;
    if meta.nlink() > 1 && !seen.insert((meta.dev(), meta.ino())) {
        0
    } else {
        meta.blocks() * 512
    }
}

#[cfg(not(unix))]
fn on_disk(meta: &std::fs::Metadata, _: &mut std::collections::HashSet<(u64, u64)>) -> u64 {
    meta.len()
}

/// A size as people read it, in the units the system's file manager uses.
pub fn human_size(bytes: u64) -> String {
    let unit: f64 = if cfg!(windows) { 1024. } else { 1000. };
    let (mut size, mut name) = (bytes as f64 / unit / unit, "MB");
    if size >= unit {
        (size, name) = (size / unit, "GB");
    }
    match size {
        _ if bytes == 0 => "nothing".into(),
        s if s < 1. => "under 1 MB".into(),
        s if s < 10. && name == "GB" => format!("{s:.1} {name}"),
        s => format!("{s:.0} {name}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_read_well() {
        if !cfg!(windows) {
            assert_eq!(
                [0, 20_000, 979_600_000, 1_240_000_000, 31_000_000_000].map(human_size),
                ["nothing", "under 1 MB", "980 MB", "1.2 GB", "31 GB"]
            );
        }
    }

    #[test]
    fn a_file_with_two_names_counts_once() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("in")).unwrap();
        std::fs::write(dir.path().join("in/a"), vec![1; 100_000]).unwrap();
        let once = size(dir.path());
        assert!(once >= 100_000);
        if cfg!(unix) {
            std::fs::hard_link(dir.path().join("in/a"), dir.path().join("b")).unwrap();
            assert_eq!(size(dir.path()), once);
        }
    }
}
