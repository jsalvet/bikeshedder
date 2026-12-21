//! Thin wrappers around the `git` CLI. All functions block; call them off the UI thread.

use crate::util::{native, run, run_bytes, run_env, run_output, run_until};
use anyhow::{Context as _, Result, bail};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

pub fn git(repo: &Path, args: &[&str]) -> Result<String> {
    // Git for Windows refuses paths over 260 characters unless told otherwise.
    let long_paths: &[&str] = if cfg!(windows) {
        &["-c", "core.longpaths=true"]
    } else {
        &[]
    };
    run("git", long_paths.iter().chain(args), Some(repo))
}

pub fn repo_root(dir: &Path) -> Option<PathBuf> {
    run("git", ["rev-parse", "--show-toplevel"], Some(dir))
        .ok()
        .map(|s| native(s.trim()))
}

/// The main repository (not a worktree) that `dir` belongs to.
pub fn common_repo_root(dir: &Path) -> Option<PathBuf> {
    let common = run(
        "git",
        ["rev-parse", "--path-format=absolute", "--git-common-dir"],
        Some(dir),
    )
    .ok()?;
    let common = native(common.trim());
    if common.file_name().is_some_and(|n| n == ".git") {
        common.parent().map(Path::to_path_buf)
    } else {
        Some(common) // bare repo
    }
}

pub fn remotes(repo: &Path) -> Vec<(String, String)> {
    let Ok(out) = git(repo, &["remote", "-v"]) else {
        return vec![];
    };
    let mut seen = HashMap::new();
    for line in out.lines() {
        let mut parts = line.split_whitespace();
        if let (Some(name), Some(url)) = (parts.next(), parts.next()) {
            seen.entry(name.to_string())
                .or_insert_with(|| url.to_string());
        }
    }
    let mut v: Vec<_> = seen.into_iter().collect();
    // Prefer `origin`, then `upstream`, then the rest alphabetically.
    v.sort_by_key(|(n, _)| (n != "origin", n != "upstream", n.clone()));
    v
}

/// Find the remote of `repo` that points at `host`/`project`.
pub fn remote_for(repo: &Path, host: &str, project: &str) -> Option<String> {
    remotes(repo).into_iter().find_map(|(name, url)| {
        let (h, p) = crate::cli::parse_remote(&url)?;
        (crate::cli::same_host(&h, host) && p.eq_ignore_ascii_case(project)).then_some(name)
    })
}

pub fn fetch(repo: &Path, remote: &str, refspecs: &[&str]) -> Result<()> {
    let mut args = vec!["fetch", "--no-tags", "--quiet", remote];
    args.extend_from_slice(refspecs);
    git(repo, &args).map(|_| ())
}

pub fn has_commit(repo: &Path, sha: &str) -> bool {
    git(repo, &["cat-file", "-e", &format!("{sha}^{{commit}}")]).is_ok()
}

/// Make sure `sha` exists locally, fetching it by id when it does not.
pub fn ensure_commit(repo: &Path, remote: &str, sha: &str) -> Result<()> {
    if has_commit(repo, sha) {
        return Ok(());
    }
    fetch(repo, remote, &[sha]).with_context(|| {
        format!("commit {sha} is not available locally and could not be fetched")
    })?;
    if !has_commit(repo, sha) {
        bail!("commit {sha} is not available");
    }
    Ok(())
}

pub fn merge_base(repo: &Path, a: &str, b: &str) -> Result<String> {
    Ok(git(repo, &["merge-base", a, b])?.trim().to_string())
}

pub fn is_ancestor(repo: &Path, ancestor: &str, of: &str) -> bool {
    git(repo, &["merge-base", "--is-ancestor", ancestor, of]).is_ok()
}

/// The tree `reviewed` would have if `base` were merged into it: what it looks like once
/// the target branch's newer commits are there too. Where the two conflict, `reviewed` wins.
/// Writes only loose objects; no ref, index or working tree changes. Needs Git 2.38.
pub fn tree_on_base(repo: &Path, reviewed: &str, base: &str) -> Result<String> {
    let dir = repo.to_string_lossy();
    // Follow files into directories the other side renamed, instead of calling it a conflict.
    let merge = |options: &[&str]| {
        let mut args = vec![
            "-C",
            &*dir,
            "-c",
            "merge.directoryRenames=true",
            "merge-tree",
            "--write-tree",
            "-z",
            "--name-only",
            "--no-messages",
        ];
        args.extend_from_slice(options);
        args.extend_from_slice(&[reviewed, base]);
        run_output("git", args)
    };
    // 0 is a clean merge, 1 one with conflicts. Before Git 2.43 there is no `-X`; then every
    // file with a conflict is handled as a whole below.
    let merged =
        |o: &std::process::Output| matches!(o.status.code(), Some(0 | 1)) && !o.stdout.is_empty();
    let mut out = merge(&["-X", "ours"])?;
    if !merged(&out) {
        out = merge(&[])?;
    }
    if !merged(&out) {
        bail!(
            "git merge-tree failed ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let mut fields = out
        .stdout
        .split(|&b| b == 0)
        .filter(|f| !f.is_empty())
        .map(|f| String::from_utf8_lossy(f).into_owned());
    let tree = fields
        .next()
        .context("git merge-tree printed no tree")?
        .trim()
        .to_string();
    let conflicts: Vec<String> = fields.collect();
    if conflicts.is_empty() {
        Ok(tree)
    } else {
        restore_paths(repo, &tree, reviewed, &conflicts)
    }
}

/// `tree` with `paths` as they are in `from` (absent where `from` lacks them).
fn restore_paths(repo: &Path, tree: &str, from: &str, paths: &[String]) -> Result<String> {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let index = std::env::temp_dir().join(format!("bikeshedder-index-{}-{n}", std::process::id()));
    let git = |args: &[&str], stdin: Option<&[u8]>| {
        run_env(
            "git",
            args,
            &[("GIT_INDEX_FILE", index.as_os_str())],
            Some(repo),
            stdin,
        )
    };
    let restore = || -> Result<String> {
        git(&["read-tree", tree], None)?;
        let mut entries = Vec::new();
        for p in paths {
            entries.extend_from_slice(format!("0 {}\t{p}\0", "0".repeat(tree.len())).as_bytes());
        }
        let mut ls = vec![
            "--literal-pathspecs",
            "ls-tree",
            "-r",
            "-z",
            "--full-tree",
            from,
            "--",
        ];
        ls.extend(paths.iter().map(String::as_str));
        entries.extend(git(&ls, None)?);
        git(&["update-index", "-z", "--index-info"], Some(&entries))?;
        Ok(String::from_utf8_lossy(&git(&["write-tree"], None)?)
            .trim()
            .to_string())
    };
    let res = restore();
    let _ = std::fs::remove_file(&index);
    res
}

/// Create (or reuse) a detached worktree at `path` checked out at `sha`.
pub fn ensure_worktree(repo: &Path, path: &Path, sha: &str) -> Result<()> {
    let path_str = path.to_string_lossy().to_string();
    if path.join(".git").exists() {
        let head = git(path, &["rev-parse", "HEAD"]).unwrap_or_default();
        if head.trim() != sha {
            git(path, &["checkout", "--quiet", "--detach", "--force", sha])?;
        }
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // A stale registration (directory deleted by hand) blocks `worktree add`.
    let _ = git(repo, &["worktree", "prune"]);
    git(
        repo,
        &["worktree", "add", "--quiet", "--detach", &path_str, sha],
    )?;
    Ok(())
}

pub fn remove_worktree(repo: &Path, path: &Path) -> Result<()> {
    git(
        repo,
        &["worktree", "remove", "--force", &path.to_string_lossy()],
    )
    .map(|_| ())
}

/// Unified diff between two commits (or trees), with rename detection and full blob ids.
pub fn diff(repo: &Path, from: &str, to: &str) -> Result<String> {
    git(
        repo,
        &[
            "-c",
            "core.quotePath=false",
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--find-renames",
            "--full-index",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "-U3",
            from,
            to,
        ],
    )
}

/// Read many blobs at once (`<rev>:<path>` specs). Missing entries map to `None`.
pub fn read_blobs(repo: &Path, specs: &[String]) -> Result<Vec<Option<Vec<u8>>>> {
    if specs.is_empty() {
        return Ok(vec![]);
    }
    let mut input = Vec::new();
    for s in specs {
        input.extend_from_slice(s.as_bytes());
        input.push(b'\n');
    }
    let out = run_bytes("git", ["cat-file", "--batch"], Some(repo), Some(&input))?;
    let mut result = Vec::with_capacity(specs.len());
    let mut pos = 0;
    for _ in specs {
        let Some(nl) = out[pos..].iter().position(|&b| b == b'\n') else {
            break;
        };
        let header = String::from_utf8_lossy(&out[pos..pos + nl]).to_string();
        pos += nl + 1;
        if header.ends_with(" missing") || header.ends_with(" ambiguous") {
            result.push(None);
            continue;
        }
        let size: usize = header
            .rsplit(' ')
            .next()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let kind = header.split(' ').nth(1).unwrap_or("");
        let body = out.get(pos..pos + size).map(|b| b.to_vec());
        pos += size + 1; // trailing newline
        result.push(if kind == "blob" { body } else { None });
    }
    while result.len() < specs.len() {
        result.push(None);
    }
    Ok(result)
}

/// All tracked files of a worktree, relative paths.
pub fn ls_files(worktree: &Path) -> Result<Vec<String>> {
    let out = git(worktree, &["-c", "core.quotePath=false", "ls-files"])?;
    Ok(out.lines().map(str::to_string).collect())
}

/// What .gitattributes says about each path being generated: `Some(true)` for
/// `gitlab-generated` / `linguist-generated`, `Some(false)` for `-gitlab-generated` or
/// `linguist-generated=false` (an explicit "review this", which beats every other rule),
/// `None` when neither is specified. `gitlab-generated` wins over `linguist-generated`.
pub fn generated_by_attributes(worktree: &Path, paths: &[String]) -> Vec<Option<bool>> {
    if paths.is_empty() {
        return vec![];
    }
    let mut input = Vec::new();
    for p in paths {
        input.extend_from_slice(p.as_bytes());
        input.push(0);
    }
    let out = run_bytes(
        "git",
        [
            "check-attr",
            "-z",
            "--stdin",
            "linguist-generated",
            "gitlab-generated",
        ],
        Some(worktree),
        Some(&input),
    )
    .unwrap_or_default();
    parse_generated_attrs(&out, paths)
}

/// Parses `git check-attr -z` output: `path NUL attribute NUL value NUL`, repeated.
fn parse_generated_attrs(out: &[u8], paths: &[String]) -> Vec<Option<bool>> {
    let mut linguist: HashMap<String, bool> = HashMap::new();
    let mut gitlab: HashMap<String, bool> = HashMap::new();
    let fields: Vec<&[u8]> = out.split(|&b| b == 0).collect();
    for chunk in fields.chunks(3) {
        if chunk.len() < 3 {
            break;
        }
        let value = match &*String::from_utf8_lossy(chunk[2]) {
            "set" | "true" => true,
            "unset" | "false" => false,
            _ => continue,
        };
        let path = String::from_utf8_lossy(chunk[0]).to_string();
        match &*String::from_utf8_lossy(chunk[1]) {
            "gitlab-generated" => gitlab.insert(path, value),
            _ => linguist.insert(path, value),
        };
    }
    paths
        .iter()
        .map(|p| gitlab.get(p).or_else(|| linguist.get(p)).copied())
        .collect()
}

/// The changed ranges of a file between two commits, as `(old_start, old_count, new_start,
/// new_count)`, from a diff without context.
pub fn changed_ranges(
    repo: &Path,
    from: &str,
    to: &str,
    old_path: &str,
    new_path: &str,
) -> Result<Vec<(u32, u32, u32, u32)>> {
    let out = git(
        repo,
        &[
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--find-renames",
            "-U0",
            from,
            to,
            "--",
            old_path,
            new_path,
        ],
    )?;
    let range = |r: &str| -> Option<(u32, u32)> {
        let (start, count) = r.split_once(',').unwrap_or((r, "1"));
        Some((start.parse().ok()?, count.parse().ok()?))
    };
    Ok(out
        .lines()
        .filter_map(|l| {
            let mut parts = l.strip_prefix("@@ ")?.split(' ');
            let (os, oc) = range(parts.next()?.strip_prefix('-')?)?;
            let (ns, nc) = range(parts.next()?.strip_prefix('+')?)?;
            Some((os, oc, ns, nc))
        })
        .collect())
}

/// Where `line` of a file's old version is in its new version, given the changes between
/// them. A line that was itself changed lands on what replaced it, or next to where it was
/// removed.
pub fn follow_line(changes: &[(u32, u32, u32, u32)], line: u32) -> u32 {
    let mut shift: i64 = 0;
    for &(old_start, old_count, new_start, new_count) in changes {
        // Lines inserted after `old_start` leave it and everything above in place.
        let first_moved = if old_count == 0 {
            old_start + 1
        } else {
            old_start
        };
        if line < first_moved {
            break;
        }
        if line < old_start + old_count {
            return if new_count > 0 {
                new_start + (line - old_start).min(new_count - 1)
            } else {
                new_start.max(1)
            };
        }
        shift += new_count as i64 - old_count as i64;
    }
    (line as i64 + shift).max(1) as u32
}

/// Where whole-word `names` occur in the checked-out tree: (path, name) per occurrence.
/// The files (in the working tree, or at `rev`) that contain each of `names` as a whole word,
/// as (path, name) pairs. One files-only grep per name, a few at a time: listing every
/// occurrence instead takes minutes when a name is a common word like `state`.
pub fn grep_words(repo: &Path, rev: Option<&str>, names: &[String]) -> Vec<(String, String)> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let threads = names.len().min(8);
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let mut found = vec![];
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(name) = names.get(i) else { break };
                        let mut args = vec![
                            "-c",
                            "core.quotePath=false",
                            "grep",
                            "-l",
                            "-w",
                            "-F",
                            "-I",
                            "--no-color",
                            "-e",
                            name,
                        ];
                        args.extend(rev);
                        // Exit status 1 means no match.
                        let Ok(out) = git(repo, &args) else { continue };
                        for line in out.lines() {
                            let path = rev
                                .and_then(|r| {
                                    line.strip_prefix(r).and_then(|l| l.strip_prefix(':'))
                                })
                                .unwrap_or(line);
                            found.push((path.to_string(), name.clone()));
                        }
                    }
                    found
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|w| w.join().unwrap_or_default())
            .collect()
    })
}

/// Clone without the contents of files, which Git fetches as they are needed.
///
/// It is made next to `dest` and moved there once complete, so half a clone, as when `stop` is set
/// or the app quits, is never taken for one.
pub fn clone_partial(url: &str, dest: &Path, stop: &AtomicBool) -> Result<()> {
    let (Some(parent), Some(name)) = (dest.parent(), dest.file_name()) else {
        bail!("{} is no place for a clone", dest.display());
    };
    std::fs::create_dir_all(parent)?;
    let name = format!(".{}.cloning-{}", name.to_string_lossy(), std::process::id());
    let part = parent.join(name);
    let _ = std::fs::remove_dir_all(&part);
    let path = part.to_string_lossy();
    let args = [
        "clone",
        "--quiet",
        "--filter=blob:none",
        "--no-checkout",
        url,
        &path,
    ];
    let cloned = run_until(stop, "git", args).and_then(|()| {
        std::fs::rename(&part, dest)
            .with_context(|| format!("could not move the clone to {}", dest.display()))
    });
    if cloned.is_err() {
        let _ = std::fs::remove_dir_all(&part);
        // Another window may have made it meanwhile.
        if dest.join(".git").exists() && !stop.load(Ordering::Relaxed) {
            return Ok(());
        }
    }
    cloned
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stopped_clone_leaves_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("app");
        // A server that takes the connection and never says anything.
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("git://{}/app", server.local_addr().unwrap());
        let stop = AtomicBool::new(false);
        let start = std::time::Instant::now();
        std::thread::scope(|sc| {
            sc.spawn(|| {
                std::thread::sleep(std::time::Duration::from_millis(300));
                stop.store(true, Ordering::Relaxed);
            });
            assert!(clone_partial(&url, &dest, &stop).is_err());
        });
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn lines_follow_the_changes_above_them() {
        // Two lines inserted after line 2, line 10 replaced by three, lines 20-21 removed.
        let changes = [(2, 0, 3, 2), (10, 1, 12, 3), (20, 2, 23, 0)];
        assert_eq!(follow_line(&changes, 1), 1);
        assert_eq!(
            follow_line(&changes, 2),
            2,
            "the line the insertion follows stays"
        );
        assert_eq!(follow_line(&changes, 3), 5);
        assert_eq!(
            follow_line(&changes, 10),
            12,
            "a changed line lands on its replacement"
        );
        assert_eq!(follow_line(&changes, 11), 15);
        assert_eq!(
            follow_line(&changes, 20),
            23,
            "a removed line lands next to where it was"
        );
        assert_eq!(follow_line(&changes, 21), 23);
        assert_eq!(follow_line(&changes, 30), 32);
    }

    #[test]
    fn changed_ranges_of_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let w = dir.path();
        let git = |args: &[&str]| run("git", args.iter().copied(), Some(w)).unwrap();
        git(&["init", "-q"]);
        git(&["config", "user.email", "t@t"]);
        git(&["config", "user.name", "t"]);
        std::fs::write(w.join("a.rs"), "1\n2\n3\n4\n5\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "a"]);
        std::fs::write(w.join("a.rs"), "0\n1\n2\nthree\n4\n").unwrap();
        git(&["commit", "-qam", "b"]);
        let changes = changed_ranges(w, "HEAD~1", "HEAD", "a.rs", "a.rs").unwrap();
        assert_eq!(changes, [(0, 0, 1, 1), (3, 1, 4, 1), (5, 1, 5, 0)]);
        assert_eq!(follow_line(&changes, 2), 3);
        assert_eq!(follow_line(&changes, 3), 4);
    }

    #[test]
    fn generated_attributes() {
        let dir = tempfile::tempdir().unwrap();
        let w = dir.path();
        run("git", ["init", "-q"], Some(w)).unwrap();
        std::fs::write(
            w.join(".gitattributes"),
            "api/openapi.json -gitlab-generated\n\
             gen/** linguist-generated\n\
             gen/keep.rs linguist-generated=false\n\
             both.rs linguist-generated -gitlab-generated\n",
        )
        .unwrap();
        let paths: Vec<String> = [
            "api/openapi.json",
            "gen/a.rs",
            "gen/keep.rs",
            "both.rs",
            "src/main.rs",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(
            generated_by_attributes(w, &paths),
            vec![Some(false), Some(true), Some(false), Some(false), None]
        );
    }

    #[test]
    fn grep_words_finds_whole_words_per_file() {
        let dir = tempfile::tempdir().unwrap();
        let w = dir.path();
        run("git", ["init", "-q"], Some(w)).unwrap();
        std::fs::create_dir_all(w.join("src")).unwrap();
        std::fs::write(w.join("src/a.rs"), "let state = 1; let state2 = state;\n").unwrap();
        std::fs::write(w.join("src/b.rs"), "fn role() {}\n").unwrap();
        run("git", ["add", "."], Some(w)).unwrap();
        let names: Vec<String> = ["state", "role", "missing"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let mut found = grep_words(w, None, &names);
        found.sort();
        assert_eq!(
            found,
            [
                ("src/a.rs".to_string(), "state".to_string()),
                ("src/b.rs".to_string(), "role".to_string())
            ]
        );
    }
}
