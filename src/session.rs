//! Loading an MR into a local worktree and building the diff the UI shows.

use crate::cli::Target;
use crate::diff_model::{self, FileDiff, FileStatus};
use crate::forge::{Forge, Snapshot};
use crate::{classify, generated, git, store::Store, util, words};
use anyhow::{Context as _, Result, bail};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

/// A text file split into lines, cheap to clone.
#[derive(Debug)]
pub struct TextFile {
    pub text: Arc<str>,
    line_starts: Vec<usize>,
}

impl TextFile {
    pub fn new(bytes: &[u8]) -> Self {
        let text: Arc<str> = String::from_utf8_lossy(bytes).into();
        let mut line_starts = vec![0];
        for (i, b) in text.bytes().enumerate() {
            if b == b'\n' {
                line_starts.push(i + 1);
            }
        }
        if line_starts.last() == Some(&text.len()) && !text.is_empty() {
            line_starts.pop();
        }
        Self { text, line_starts }
    }
    pub fn line_count(&self) -> usize {
        if self.text.is_empty() {
            0
        } else {
            self.line_starts.len()
        }
    }
    /// Byte range of 1-based line `n`, without the newline.
    pub fn line_range(&self, n: u32) -> Option<std::ops::Range<usize>> {
        let ix = (n as usize).checked_sub(1)?;
        let start = *self.line_starts.get(ix)?;
        let end = self
            .line_starts
            .get(ix + 1)
            .map(|e| e - 1)
            .unwrap_or(self.text.len());
        let end = if end > start && self.text.as_bytes()[end - 1] == b'\r' {
            end - 1
        } else {
            end
        };
        Some(start..end.max(start))
    }
    pub fn line(&self, n: u32) -> Option<&str> {
        self.line_range(n).map(|r| &self.text[r])
    }
    /// Line number (1-based) containing byte `offset`.
    pub fn line_of_offset(&self, offset: usize) -> u32 {
        match self.line_starts.binary_search(&offset) {
            Ok(i) => i as u32 + 1,
            Err(i) => i as u32,
        }
    }
}

pub struct ChangedFile {
    pub diff: FileDiff,
    pub generated: bool,
    /// Whether the file needs reading, and why each changed line may not.
    pub class: classify::FileClass,
    /// The words that changed within its changed lines.
    pub words: words::FileWords,
    pub old_text: Option<Arc<TextFile>>,
    pub new_text: Option<Arc<TextFile>>,
    /// Identity of the file's final content, for "viewed" tracking.
    pub fingerprint: String,
}

impl ChangedFile {
    pub fn path(&self) -> &str {
        self.diff.path()
    }
    pub fn is_large(&self) -> bool {
        self.diff.line_count() > 3000
    }
}

pub struct DiffSet {
    pub from: String,
    pub to: String,
    pub files: Vec<ChangedFile>,
    /// Whether any file needs reading. When none does, nothing is hidden: the noise is the change.
    pub has_core: bool,
}

impl DiffSet {
    /// Identify files as `full`, the whole change, does, so that "viewed" means the same in
    /// both. They differ for a deleted file, known by the content it had in the older version.
    pub fn share_fingerprints(&mut self, full: &DiffSet) {
        for f in &mut self.files {
            if let Some(same) = full.files.iter().find(|x| x.path() == f.path()) {
                f.fingerprint = same.fingerprint.clone();
            }
        }
    }
}

pub struct Repo {
    pub main: PathBuf,
    pub remote: String,
    pub worktree: PathBuf,
}

/// The local clone to work from, if there is one. Its project joins the user's list, also if it was
/// taken off.
pub fn use_known_clone(target: &Target, cwd: &Path) -> Option<PathBuf> {
    if let Some(root) = git::repo_root(cwd).and_then(|r| git::common_repo_root(&r).or(Some(r)))
        && git::remote_for(&root, &target.host, &target.project).is_some()
    {
        Store::update(|s| {
            s.add_clone(target.project_key(), root.clone());
        });
        return Some(root);
    }
    let store = Store::load();
    let removed = store.removed.keys().cloned().collect::<Vec<_>>();
    for (key, clone) in store.clones.into_iter().chain(store.removed) {
        let is_it = key
            .split_once('/')
            .is_some_and(|(host, project)| target.is_in(host, project));
        if is_it
            && clone.exists()
            && git::remote_for(&clone, &target.host, &target.project).is_some()
        {
            // Reviewing it puts it back on the list.
            if removed.contains(&key) {
                Store::update(|s| s.add_clone(key, clone.clone()));
            }
            return Some(clone);
        }
    }
    let dest = own_clone(target)?;
    Store::update(|s| {
        s.add_clone(target.project_key(), dest.clone());
    });
    Some(dest)
}

/// The clone the app made of the project, if it did.
pub fn own_clone(target: &Target) -> Option<PathBuf> {
    let dest = clone_dest(target);
    (dest.join(".git").exists() || dest.join("HEAD").exists()).then_some(dest)
}

/// Where a project without a local clone is cloned to.
pub fn clone_dest(target: &Target) -> PathBuf {
    util::data_dir()
        .join("clones")
        .join(target.host.replace(':', "_"))
        .join(&target.project)
}

/// Clone the project, without the contents of its files, unless `stop` is set before it is done.
pub fn clone_project(target: &Target, forge: &dyn Forge, stop: &AtomicBool) -> Result<PathBuf> {
    let dest = clone_dest(target);
    let url = forge.clone_url()?;
    eprintln!("Cloning {url} …");
    git::clone_partial(&url, &dest, stop)?;
    Store::update(|s| {
        s.add_clone(target.project_key(), dest.clone());
    });
    Ok(dest)
}

/// Find the local clone to work from, asking on the terminal before cloning.
pub fn resolve_clone(target: &Target, cwd: &Path, forge: &dyn Forge) -> Result<PathBuf> {
    if let Some(clone) = use_known_clone(target, cwd) {
        return Ok(clone);
    }
    eprint!(
        "No local clone of {} found.\nClone it into {} (partial clone, file contents fetched on demand)? [Y/n] ",
        target.project,
        clone_dest(target).display()
    );
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    if answer.trim().eq_ignore_ascii_case("n") {
        bail!(
            "no local clone; run `bs` from inside a clone of {}",
            target.project
        );
    }
    clone_project(target, forge, &AtomicBool::new(false))
}

pub fn worktree_path(target: &Target) -> PathBuf {
    util::data_dir()
        .join("worktrees")
        .join(target.host.replace(':', "_"))
        .join(&target.project)
        .join(target.number.to_string())
}

/// Fetch the MR head before its details are known, so the fetch overlaps the API calls.
/// It usually brings the merge base too, letting `prepare_repo` skip its own fetch.
pub fn prefetch_head(main: &Path, target: &Target) -> Result<()> {
    let remote =
        git::remote_for(main, &target.host, &target.project).context("no matching git remote")?;
    git::fetch(
        main,
        &remote,
        &[&format!(
            "+{}:refs/review/{}/head",
            target.head_ref(),
            target.number
        )],
    )
}

/// Fetch the MR head and target branch, and check out the worktree. `prefetched`: whether
/// `prefetch_head` succeeded; then the fetch is skipped when the commits are already here.
pub fn prepare_repo(
    main: &Path,
    target: &Target,
    snap: &mut Snapshot,
    local: bool,
    prefetched: bool,
) -> Result<Repo> {
    if local {
        let worktree = worktree_path(target);
        git::ensure_worktree(main, &worktree, &snap.info.head_sha)?;
        return Ok(Repo {
            main: main.to_path_buf(),
            remote: ".".into(),
            worktree,
        });
    }
    let remote = git::remote_for(main, &target.host, &target.project).with_context(|| {
        format!(
            "no git remote in {} points at {}",
            main.display(),
            target.project
        )
    })?;
    let n = target.number;
    let head_spec = format!("+{}:refs/review/{n}/head", snap.info.head_ref);
    let target_spec = format!(
        "+refs/heads/{}:refs/review/{n}/target",
        snap.info.target_branch
    );
    // GitLab's base is the merge base, an ancestor of the head; GitHub's is the target tip,
    // which the clone may lack until the target branch is fetched.
    let have_all = prefetched
        && git::has_commit(main, &snap.info.head_sha)
        && git::has_commit(main, &snap.info.base_sha);
    if !have_all {
        git::fetch(main, &remote, &[&head_spec, &target_spec])
            .or_else(|_| git::fetch(main, &remote, &[&head_spec]))?;
    }
    git::ensure_commit(main, &remote, &snap.info.head_sha)?;
    if git::ensure_commit(main, &remote, &snap.info.base_sha).is_err() {
        git::ensure_commit(main, &remote, &snap.info.start_sha)?;
    }
    if target.kind == crate::cli::ForgeKind::GitHub {
        snap.info.base_sha = git::merge_base(main, &snap.info.start_sha, &snap.info.head_sha)?;
    }
    let worktree = worktree_path(target);
    git::ensure_worktree(main, &worktree, &snap.info.head_sha)?;
    Ok(Repo {
        main: main.to_path_buf(),
        remote,
        worktree,
    })
}

/// Build the set of changed files between two commits, with contents for highlighting.
pub fn build_diff(
    repo: &Repo,
    from: &str,
    to: &str,
    forge_generated: &[String],
) -> Result<DiffSet> {
    git::ensure_commit(&repo.main, &repo.remote, from)?;
    git::ensure_commit(&repo.main, &repo.remote, to)?;
    diff_trees(repo, from, to, forge_generated)
}

/// What the author changed since `reviewed`, the head at the last review. After a rebase or
/// a merge from the target branch, that version is first brought onto the current base, so
/// the target branch's own commits don't show up as changes.
pub fn build_since(repo: &Repo, snap: &Snapshot, reviewed: &str) -> Result<DiffSet> {
    let (base, head) = (&snap.info.base_sha, &snap.info.head_sha);
    git::ensure_commit(&repo.main, &repo.remote, reviewed)?;
    git::ensure_commit(&repo.main, &repo.remote, head)?;
    if !git::is_ancestor(&repo.main, base, reviewed) {
        match git::tree_on_base(&repo.main, reviewed, base) {
            Ok(tree) => return diff_trees(repo, &tree, head, &snap.generated),
            // Too old a Git, or no common history: show more rather than nothing.
            Err(e) => log::warn!(
                "comparing with the reviewed version as it was, target branch changes included: {e:#}"
            ),
        }
    }
    diff_trees(repo, reviewed, head, &snap.generated)
}

/// `build_diff` for commits or trees that are known to be here.
fn diff_trees(repo: &Repo, from: &str, to: &str, forge_generated: &[String]) -> Result<DiffSet> {
    let patch = git::diff(&repo.main, from, to)?;
    let diffs = diff_model::parse(&patch);
    let paths: Vec<String> = diffs.iter().map(|d| d.path().to_string()).collect();
    let attr = git::generated_by_attributes(&repo.worktree, &paths);

    // Read old and new contents in one batch each.
    let mut specs = Vec::new();
    for d in &diffs {
        if d.binary {
            continue;
        }
        if d.status != FileStatus::Added {
            specs.push(format!("{from}:{}", d.old_path));
        }
        if d.status != FileStatus::Deleted {
            specs.push(format!("{to}:{}", d.new_path));
        }
    }
    let blobs = git::read_blobs(&repo.main, &specs).unwrap_or_default();
    let mut blob_iter = blobs.into_iter();
    let mut files = Vec::with_capacity(diffs.len());
    for (i, d) in diffs.into_iter().enumerate() {
        let (mut old_text, mut new_text) = (None, None);
        if !d.binary {
            if d.status != FileStatus::Added {
                old_text = blob_iter
                    .next()
                    .flatten()
                    .map(|b| Arc::new(TextFile::new(&b)));
            }
            if d.status != FileStatus::Deleted {
                new_text = blob_iter
                    .next()
                    .flatten()
                    .map(|b| Arc::new(TextFile::new(&b)));
            }
        }
        let path = d.path().to_string();
        // An explicit attribute either way beats the forge flag, path rules and markers,
        // so `-linguist-generated` shows a file a rule would hide, and `linguist-generated` hides
        // one no rule knows (a generated openapi.json).
        let generated = attr.get(i).copied().flatten().unwrap_or_else(|| {
            forge_generated.contains(&path)
                || generated::is_generated_path(&path)
                || new_text
                    .as_ref()
                    .or(old_text.as_ref())
                    .is_some_and(|t| generated::has_generated_marker(t.text.as_bytes()))
        });
        let fingerprint = d
            .new_blob
            .clone()
            .or_else(|| d.old_blob.clone().map(|b| format!("deleted:{b}")))
            .unwrap_or_else(|| {
                util::short_hash(&format!(
                    "{:?}",
                    d.hunks.iter().map(|h| h.lines.len()).collect::<Vec<_>>()
                ))
            });
        files.push(ChangedFile {
            diff: d,
            generated,
            class: Default::default(),
            words: Default::default(),
            old_text,
            new_text,
            fingerprint,
        });
    }
    let classes = {
        let inputs: Vec<classify::Input> = files
            .iter()
            .map(|f| classify::Input {
                diff: &f.diff,
                old: f.old_text.as_deref().map(|t| &*t.text),
                new: f.new_text.as_deref().map(|t| &*t.text),
                generated: f.generated,
            })
            .collect();
        classify::classify(&inputs, &|names| {
            git::grep_words(&repo.worktree, None, names)
        })
    };
    for (f, c) in files.iter_mut().zip(classes) {
        f.class = c;
    }
    for i in 0..files.len() {
        files[i].words = changed_words(&files, &files[i]);
    }
    let has_core = files
        .iter()
        .any(|f| f.class.category == classify::Category::Core);
    Ok(DiffSet {
        from: from.to_string(),
        to: to.to_string(),
        files,
        has_core,
    })
}

/// The changed words of `file`, also in the lines that came from others of `files` with edits.
fn changed_words(files: &[ChangedFile], file: &ChangedFile) -> words::FileWords {
    words::FileWords {
        hunks: file
            .diff
            .hunks
            .iter()
            .map(|h| words::in_hunk(&h.lines))
            .collect(),
        moved: (file.class.moved_edits.iter())
            .map(|e| {
                words::between(
                    &files[e.from_file].diff.hunks[e.from_hunk].lines[e.lines.clone()],
                    &file.diff.hunks[e.hunk].lines[e.became.clone()],
                )
            })
            .collect(),
    }
}

/// The head SHA of the user's last review, if any, preferring the most recent signal.
pub fn review_baseline(snap: &Snapshot, target: &Target) -> Option<String> {
    let mut candidates: Vec<(chrono::DateTime<chrono::Utc>, String)> = vec![];
    if let (Some(t), Some(sha)) = (snap.my_last_review, snap.my_last_review_sha.clone()) {
        candidates.push((t, sha));
    } else if let Some(t) = snap.my_last_review {
        // GitLab: the version that was current at that time.
        if let Some(v) = snap
            .versions
            .iter()
            .filter(|v| v.created_at <= t)
            .max_by_key(|v| v.created_at)
        {
            candidates.push((t, v.head_sha.clone()));
        }
    }
    if let Some((sha, t)) = Store::mr(&target.key()).reviewed {
        candidates.push((t, sha));
    }
    candidates
        .into_iter()
        .max_by_key(|(t, _)| *t)
        .map(|(_, sha)| sha)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn text_file_lines() {
        let t = TextFile::new(b"a\nbc\r\n\nd");
        assert_eq!(t.line_count(), 4);
        assert_eq!(t.line(1), Some("a"));
        assert_eq!(t.line(2), Some("bc"));
        assert_eq!(t.line(3), Some(""));
        assert_eq!(t.line(4), Some("d"));
        assert_eq!(t.line(5), None);
        assert_eq!(t.line_of_offset(0), 1);
        assert_eq!(t.line_of_offset(2), 2);
        let t = TextFile::new(b"x\n");
        assert_eq!(t.line_count(), 1);
    }
}
