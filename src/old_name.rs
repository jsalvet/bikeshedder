//! The app was called review-tool once, and so was its data folder. This moves that folder to
//! the new name, and repairs what had its path written down.

use crate::store::Store;
use crate::{git, util};
use anyhow::{Context as _, Result, ensure};
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

const OLD: &str = "review-tool";
const NEW: &str = "bikeshedder";

/// In the data folder while it moves: where it was. It goes once the repairs are done, so that
/// the next start makes up for one that was interrupted: `git worktree prune`, which each new
/// worktree runs, would forget the worktrees that aren't repaired.
const MOVING: &str = "moved-from";

/// The data folder, among the applications' in `home`: the old one for as long as it is there.
pub fn data_dir_in(home: &Path) -> PathBuf {
    let old = home.join(OLD);
    if old.is_dir() { old } else { home.join(NEW) }
}

/// Moves the data folder to its new name if it still has the old one, unless the user chose
/// where it is. Whatever goes wrong, `util::data_dir` tells where the data is.
pub fn move_data() {
    if util::env_var(util::DATA_DIR).is_none() {
        move_data_in(&util::data_home(), has_local_window());
    }
}

fn move_data_in(home: &Path, in_use: bool) {
    let (old, new) = (home.join(OLD), home.join(NEW));
    if old.is_dir() && new.symlink_metadata().is_err() && !in_use && !has_open_window(&old) {
        match rename(&old, &new) {
            Ok(()) => eprintln!("Moved the app's data from {} to {}.", old.display(), new.display()),
            Err(e) => log::warn!("could not move {} to {}: {e}", old.display(), new.display()),
        }
    }
    // Also when an earlier start was interrupted, or another one is at it right now.
    if let Ok(was) = std::fs::read(new.join(MOVING)) {
        repair(&old, Path::new(&OsString::from_vec(was)), &new);
        let _ = std::fs::remove_file(new.join(MOVING));
    }
}

/// Whether a review is open in a window, with its worktree in `data`. Windows that crashed
/// leave their socket behind, but nothing answers there.
fn has_open_window(data: &Path) -> bool {
    std::fs::read_dir(data.join("sockets")).into_iter().flatten().flatten().any(|e| UnixStream::connect(e.path()).is_ok())
}

/// Whether another process shows a `--local` review. Those have no socket, and 0.1.2 would go on
/// to save comments at the old path, which brings back an old folder with nothing else in it.
fn has_local_window() -> bool {
    let found = util::run_output("pgrep", ["-f", "^([^ ]*/)?bs --local "]).map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
    let own = std::process::id().to_string();
    found.is_ok_and(|pids| pids.lines().any(|pid| pid.trim() != own))
}

fn rename(old: &Path, new: &Path) -> std::io::Result<()> {
    let moving = old.join(MOVING);
    std::fs::write(&moving, old.canonicalize()?.as_os_str().as_bytes())?;
    std::fs::rename(old, new).inspect_err(|_| {
        let _ = std::fs::remove_file(&moving);
    })
}

/// Points Git and the app's state at `new`, where the data folder is now. It was at `old`, or
/// `was` with symlinks resolved, which is what Git writes down.
fn repair(old: &Path, was: &Path, new: &Path) {
    // The same as `was` if only a symlink to the folder was renamed. Then nothing in it moved.
    let is = new.canonicalize().unwrap_or_else(|_| new.to_path_buf());
    let moved = |path: &Path| path.strip_prefix(was).map(|p| is.join(p)).or_else(|_| path.strip_prefix(old).map(|p| new.join(p))).ok();
    Store::move_clones(new, moved);
    for worktree in git::worktrees_in(&new.join("worktrees")) {
        if let Err(e) = repair_worktree(&worktree, moved) {
            log::warn!("could not repair the worktree {}: {e:#}", worktree.display());
        }
    }
}

/// A worktree and its repository point at each other. Both moved if the repository is a clone
/// the app made, so ask neither where the other is, but work out where the repository is now.
fn repair_worktree(worktree: &Path, moved: impl Fn(&Path) -> Option<PathBuf>) -> Result<()> {
    let link = std::fs::read(worktree.join(".git")).context("not a worktree")?;
    let link = link.strip_prefix(b"gitdir: ").context("not a worktree")?.trim_ascii_end();
    // `<repository>/.git/worktrees/<id>`, relative to the worktree with `worktree.useRelativePaths`.
    let admin = worktree.join(OsStr::from_bytes(link));
    let admin = moved(&admin).unwrap_or(admin);
    let repo = git::repo_with(admin.ancestors().nth(2).context("not a worktree")?);
    ensure!(repo.is_dir(), "its repository {} is gone", repo.display());
    util::run("git", ["worktree".as_ref(), "repair".as_ref(), worktree.as_os_str()], Some(&repo))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::git;
    use std::os::unix::net::UnixListener;
    use tempfile::TempDir;

    /// A folder for applications' data, with the old data folder in it. Its path is as macOS
    /// gives it, with a symlink that Git resolves.
    fn home() -> (TempDir, PathBuf, PathBuf) {
        let home = tempfile::tempdir().unwrap();
        let (old, new) = (home.path().join(OLD), home.path().join(NEW));
        std::fs::create_dir(&old).unwrap();
        (home, old, new)
    }

    /// A repository with a commit. Git before 2.48 ignores `relative`, whether it links
    /// worktrees by relative paths.
    fn repo(path: &Path, relative: bool) {
        std::fs::create_dir_all(path).unwrap();
        git(path, &["init", "-q"]).unwrap();
        git(path, &["config", "worktree.useRelativePaths", if relative { "true" } else { "false" }]).unwrap();
        std::fs::write(path.join("a.txt"), "one\n").unwrap();
        git(path, &["add", "-A"]).unwrap();
        git(path, &["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false", "commit", "-qm", "x"]).unwrap();
    }

    /// A review of `repo` in the data folder, with a file that isn't committed.
    fn worktree(repo: &Path, data: &Path, name: &str) {
        let path = data.join("worktrees").join(name);
        git::ensure_worktree(repo, &path, git(repo, &["rev-parse", "HEAD"]).unwrap().trim()).unwrap();
        std::fs::write(path.join("new.txt"), "").unwrap();
    }

    /// Both ends of the link between `repo` and the worktree work.
    fn assert_linked(repo: &Path, data: &Path, name: &str) {
        let path = data.join("worktrees").join(name);
        assert_eq!(git(&path, &["status", "--porcelain"]).unwrap(), "?? new.txt\n");
        assert_eq!(git::common_repo_root(&path).unwrap().canonicalize().unwrap(), repo.canonicalize().unwrap());
        git(repo, &["worktree", "prune"]).unwrap();
        let listed = git(repo, &["worktree", "list", "--porcelain"]).unwrap();
        assert!(listed.contains(&format!("worktree {}\n", path.canonicalize().unwrap().display())), "{listed}");
        assert!(!listed.contains(OLD), "{listed}");
    }

    #[test]
    fn worktrees_of_the_users_repositories_move() {
        for relative in [false, true] {
            let (home, old, new) = home();
            let repo_path = home.path().join("code/app");
            repo(&repo_path, relative);
            worktree(&repo_path, &old, "host/group/app/1");
            worktree(&repo_path, &old, "host/group/app/2");
            move_data_in(home.path(), false);
            assert!(!old.exists() && !new.join(MOVING).exists());
            assert_eq!(data_dir_in(home.path()), new);
            assert_linked(&repo_path, &new, "host/group/app/1");
            assert_linked(&repo_path, &new, "host/group/app/2");
        }
    }

    #[test]
    fn clones_the_app_made_move_with_their_worktrees() {
        for relative in [false, true] {
            let (home, old, new) = home();
            let clone = |data: &Path| data.join("clones/host/group/app");
            repo(&clone(&old), relative);
            worktree(&clone(&old), &old, "host/group/app/1");
            // Paths as the app wrote them and as Git prints them.
            let state = serde_json::json!({
                "clones": { "host/group/app": clone(&old), "host/real": clone(&old.canonicalize().unwrap()), "host/mine": "/code/mine" },
                "sidebar_width": 300.0,
            });
            std::fs::write(old.join("state.json"), state.to_string()).unwrap();

            move_data_in(home.path(), false);
            assert_linked(&clone(&new), &new, "host/group/app/1");
            let state: Store = serde_json::from_slice(&std::fs::read(new.join("state.json")).unwrap()).unwrap();
            assert_eq!(state.clones["host/group/app"], clone(&new));
            assert_eq!(state.clones["host/real"], clone(&new.canonicalize().unwrap()));
            assert_eq!(state.clones["host/mine"], Path::new("/code/mine"));
            assert_eq!(state.sidebar_width, Some(300.0));
        }
    }

    #[test]
    fn a_missing_repository_does_not_stop_the_rest() {
        let (home, old, new) = home();
        let repos = ["a", "gone", "z"].map(|name| home.path().join("code").join(name));
        for repo_path in &repos {
            repo(repo_path, false);
            worktree(repo_path, &old, &format!("host/{}/1", repo_path.file_name().unwrap().display()));
        }
        std::fs::remove_dir_all(&repos[1]).unwrap();
        std::fs::create_dir_all(old.join("worktrees/host/odd/1/.git")).unwrap();
        move_data_in(home.path(), false);
        assert_linked(&repos[0], &new, "host/a/1");
        assert_linked(&repos[2], &new, "host/z/1");
        assert!(new.join("worktrees/host/gone/1/new.txt").is_file());
    }

    #[test]
    fn a_folder_with_the_new_name_is_left_alone() {
        let (home, old, new) = home();
        std::fs::write(old.join("state.json"), "{}").unwrap();
        std::fs::create_dir(&new).unwrap();
        move_data_in(home.path(), false);
        assert!(old.join("state.json").is_file() && std::fs::read_dir(&new).unwrap().next().is_none());
        assert_eq!(data_dir_in(home.path()), old);
    }

    #[test]
    fn nothing_moves_under_an_open_window() {
        let (home, old, new) = home();
        std::fs::create_dir(old.join("sockets")).unwrap();
        drop(UnixListener::bind(old.join("sockets/a.sock")).unwrap());
        let window = UnixListener::bind(old.join("sockets/b.sock")).unwrap();
        move_data_in(home.path(), false);
        assert!(old.is_dir() && !new.exists());
        assert_eq!(data_dir_in(home.path()), old);

        // Both sockets are stale now, or soon: a process that another test is starting has a copy
        // of every open file until it runs its program, so the window may answer a bit longer.
        drop(window);
        let start = std::time::Instant::now();
        while has_open_window(&old) {
            assert!(start.elapsed().as_secs() < 10, "the window still answers");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        move_data_in(home.path(), true);
        assert!(old.is_dir() && !new.exists(), "a local review is open");
        move_data_in(home.path(), false);
        assert!(!old.exists() && new.join("sockets/b.sock").exists());
    }

    #[test]
    fn an_interrupted_move_is_finished() {
        let (home, old, new) = home();
        let repo_path = home.path().join("code/app");
        repo(&repo_path, false);
        worktree(&repo_path, &old, "host/app/1");
        rename(&old, &new).unwrap();
        move_data_in(home.path(), false);
        assert_linked(&repo_path, &new, "host/app/1");
        assert!(!new.join(MOVING).exists());
    }

    /// The user may have put the data on another disk.
    #[test]
    fn a_symlink_to_the_data_moves_alone() {
        let (home, old, new) = home();
        let disk = home.path().join("disk").join(OLD);
        std::fs::create_dir_all(disk.parent().unwrap()).unwrap();
        std::fs::rename(&old, &disk).unwrap();
        std::os::unix::fs::symlink(&disk, &old).unwrap();
        repo(&old.join("clones/host/app"), false);
        worktree(&old.join("clones/host/app"), &old, "host/app/1");
        move_data_in(home.path(), false);
        assert!(old.symlink_metadata().is_err() && disk.is_dir());
        assert_eq!(git(&new.join("worktrees/host/app/1"), &["status", "--porcelain"]).unwrap(), "?? new.txt\n");
    }

    #[test]
    fn a_fresh_start_moves_nothing() {
        let home = tempfile::tempdir().unwrap();
        move_data_in(home.path(), false);
        assert_eq!(data_dir_in(home.path()), home.path().join(NEW));
        assert!(std::fs::read_dir(home.path()).unwrap().next().is_none());
    }
}
