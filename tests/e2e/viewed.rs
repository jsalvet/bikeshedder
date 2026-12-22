use crate::feature_repo;
use crate::harness::Review;
use bikeshedder::ui::app::DiffMode;

fn is_viewed(review: &Review, path: &str) -> bool {
    review.read(|app| {
        let f = app
            .diff()
            .unwrap()
            .files
            .iter()
            .find(|f| f.diff.path() == path)
            .unwrap();
        app.is_viewed(path, &f.fingerprint)
    })
}

#[test]
fn marking_a_file_viewed_collapses_it_and_persists() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");
    assert!(!is_viewed(&review, "src/new.rs"));

    review.click("viewed:src/new.rs");
    assert!(is_viewed(&review, "src/new.rs"));
    review.finish_animations();
    assert!(
        review.diff_lines("src/new.rs").is_empty(),
        "a viewed file is collapsed"
    );

    let review = review.reopen(&repo, "main", "feature");
    assert!(
        is_viewed(&review, "src/new.rs"),
        "still viewed after reopening"
    );
    assert!(!is_viewed(&review, "src/lib.rs"));
}

#[test]
fn clicking_viewed_again_unmarks_it() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");
    review.click("viewed:src/new.rs");
    assert!(is_viewed(&review, "src/new.rs"));
    review.click("viewed:src/new.rs");
    assert!(!is_viewed(&review, "src/new.rs"));
    assert_eq!(
        review.diff_lines("src/new.rs"),
        ["+ pub const NEW: bool = true;"]
    );
}

#[test]
fn a_viewed_file_that_changes_again_needs_review_again() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");
    review.click("viewed:src/new.rs");
    review.click("viewed:src/lib.rs");

    repo.write("src/new.rs", "pub const NEW: bool = false;\n");
    repo.commit("tweak");
    let review = review.reopen(&repo, "main", "feature");

    assert!(
        !is_viewed(&review, "src/new.rs"),
        "changed since it was viewed"
    );
    assert!(
        is_viewed(&review, "src/lib.rs"),
        "unchanged, so still viewed"
    );
}

// ------------------------------------------------------------------ platform sync

use bikeshedder::cli::{ForgeKind, Target};
use bikeshedder::forge::local::LocalForge;
use bikeshedder::forge::{Discussion, Forge, NewComment, Note, ReviewOutcome, Snapshot};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// The platform's side of the viewed marks, shared with a test.
#[derive(Clone, Default)]
pub struct Platform {
    viewed: Arc<Mutex<HashMap<String, bool>>>,
    saves: Arc<Mutex<Vec<(String, bool)>>>,
    /// Marks the next load or refresh answers with instead, as if read before a save.
    stale: Arc<Mutex<Option<HashMap<String, bool>>>>,
    /// Who opened the change from their fork, if it comes from one.
    fork_of: Option<String>,
    /// What has become of the change, or why the platform doesn't say.
    state: Option<Result<&'static str, &'static str>>,
}

impl Platform {
    fn with(viewed: &[(&str, bool)]) -> Self {
        let p = Self::default();
        p.viewed
            .lock()
            .unwrap()
            .extend(viewed.iter().map(|(k, v)| (k.to_string(), *v)));
        p
    }
    fn set(&self, path: &str, viewed: bool) {
        self.viewed.lock().unwrap().insert(path.into(), viewed);
    }
    /// A change that `author` opened from their fork.
    pub fn fork_of(author: &str) -> Self {
        Self {
            fork_of: Some(author.into()),
            ..Self::default()
        }
    }
    /// A change that was merged or closed, say.
    pub fn in_state(state: Result<&'static str, &'static str>) -> Self {
        Self {
            state: Some(state),
            ..Self::default()
        }
    }
    pub fn forge(&self) -> impl FnOnce(LocalForge) -> Arc<dyn Forge> + use<> {
        let p = self.clone();
        move |inner| Arc::new(SyncingForge { inner, platform: p })
    }
}

/// A local review that keeps viewed marks on its "platform", as GitHub does.
struct SyncingForge {
    inner: LocalForge,
    platform: Platform,
}

impl SyncingForge {
    fn with_viewed(&self, mut snap: Snapshot) -> Snapshot {
        let stale = self.platform.stale.lock().unwrap().take();
        if let Some(author) = &self.platform.fork_of {
            snap.info.fork = true;
            snap.info.author.username = author.clone();
        }
        snap.viewed = Some(stale.unwrap_or_else(|| self.platform.viewed.lock().unwrap().clone()));
        snap
    }
}

impl Forge for SyncingForge {
    fn kind(&self) -> ForgeKind {
        self.inner.kind()
    }
    fn is_local(&self) -> bool {
        true
    }
    fn target(&self) -> &Target {
        self.inner.target()
    }
    fn load(&self) -> anyhow::Result<Snapshot> {
        self.inner.load().map(|s| self.with_viewed(s))
    }
    fn refresh(&self) -> anyhow::Result<Snapshot> {
        self.inner.refresh().map(|s| self.with_viewed(s))
    }
    fn set_viewed(&self, path: &str, viewed: bool) -> anyhow::Result<()> {
        self.platform.set(path, viewed);
        self.platform
            .saves
            .lock()
            .unwrap()
            .push((path.into(), viewed));
        Ok(())
    }
    fn post_comment(&self, c: &NewComment) -> anyhow::Result<()> {
        self.inner.post_comment(c)
    }
    fn edit_note(&self, d: &Discussion, n: &Note, body: &str) -> anyhow::Result<()> {
        self.inner.edit_note(d, n, body)
    }
    fn delete_note(&self, d: &Discussion, n: &Note) -> anyhow::Result<()> {
        self.inner.delete_note(d, n)
    }
    fn set_resolved(&self, d: &Discussion, resolved: bool) -> anyhow::Result<()> {
        self.inner.set_resolved(d, resolved)
    }
    fn submit_review(
        &self,
        outcome: ReviewOutcome,
        summary: &str,
        head_sha: &str,
    ) -> anyhow::Result<()> {
        self.inner.submit_review(outcome, summary, head_sha)
    }
    fn unapprove(&self) -> anyhow::Result<()> {
        self.inner.unapprove()
    }
    fn apply_suggestion(&self, id: u64) -> anyhow::Result<()> {
        self.inner.apply_suggestion(id)
    }
    fn fetch_image(&self, url: &str) -> anyhow::Result<Vec<u8>> {
        self.inner.fetch_image(url)
    }
    fn allows_comments_outside_hunks(&self) -> bool {
        self.inner.allows_comments_outside_hunks()
    }
    fn clone_url(&self) -> anyhow::Result<String> {
        self.inner.clone_url()
    }
    fn mr_state(&self) -> anyhow::Result<String> {
        match self.platform.state {
            Some(state) => state.map(str::to_string).map_err(anyhow::Error::msg),
            None => self.inner.mr_state(),
        }
    }
}

#[test]
fn files_viewed_on_the_platform_open_as_viewed() {
    let repo = feature_repo();
    let platform = Platform::with(&[("src/new.rs", true), ("src/lib.rs", false)]);
    let review = Review::open_with(&repo, "main", "feature", platform.forge());
    assert!(is_viewed(&review, "src/new.rs"));
    assert!(
        review.diff_lines("src/new.rs").is_empty(),
        "collapsed like a file viewed here"
    );
    assert!(!is_viewed(&review, "src/lib.rs"));
}

#[test]
fn toggling_viewed_saves_it_on_the_platform() {
    let repo = feature_repo();
    let platform = Platform::default();
    let mut review = Review::open_with(&repo, "main", "feature", platform.forge());
    review.click("viewed:src/lib.rs");
    review.click("viewed:src/new.rs");
    review.click("viewed:src/new.rs");
    assert_eq!(
        *platform.saves.lock().unwrap(),
        [
            ("src/lib.rs".to_string(), true),
            ("src/new.rs".to_string(), true),
            ("src/new.rs".to_string(), false)
        ]
    );
    review.refresh();
    assert!(
        is_viewed(&review, "src/lib.rs"),
        "the platform agrees after a refresh"
    );
    assert!(!is_viewed(&review, "src/new.rs"));
}

#[test]
fn changes_on_the_platform_show_after_a_refresh() {
    let repo = feature_repo();
    let platform = Platform::with(&[("src/new.rs", true)]);
    let mut review = Review::open_with(&repo, "main", "feature", platform.forge());
    assert!(is_viewed(&review, "src/new.rs"));

    // Unmarked and marked in the web UI.
    platform.set("src/new.rs", false);
    platform.set("src/lib.rs", true);
    review.refresh();
    assert!(!is_viewed(&review, "src/new.rs"));
    assert!(is_viewed(&review, "src/lib.rs"));
    assert!(
        platform.saves.lock().unwrap().is_empty(),
        "taking the platform's marks saves nothing back"
    );
}

#[test]
fn a_refresh_fetched_before_a_toggle_was_saved_does_not_undo_it() {
    let repo = feature_repo();
    let platform = Platform::default();
    let mut review = Review::open_with(&repo, "main", "feature", platform.forge());
    // A refresh reads the marks, then the user marks a file before its answer is applied.
    *platform.stale.lock().unwrap() = Some(HashMap::from([("src/lib.rs".to_string(), false)]));
    review.app.update(&mut review.cx, |app, cx| {
        app.refresh(true, cx);
        app.toggle_viewed("src/lib.rs", cx);
    });
    review.settle();
    assert!(
        platform.stale.lock().unwrap().is_none(),
        "the refresh got the stale answer"
    );
    assert!(is_viewed(&review, "src/lib.rs"));
    review.refresh();
    assert!(
        is_viewed(&review, "src/lib.rs"),
        "and a later refresh agrees"
    );
}

#[test]
fn files_can_be_marked_viewed_since_the_last_review() {
    let repo = feature_repo();
    let platform = Platform::with(&[]);
    let mut review = Review::open_with(&repo, "main", "feature", platform.forge());
    review.click("finish");
    review.click("o-approve");
    review.click("finish-submit");

    // One file goes back to how `main` has it, one the branch had edited is deleted.
    repo.write("old.txt", "going away\n").remove("src/lib.rs");
    repo.commit("revert and delete");
    review.advance(61_000);
    review.click("reload");
    review.click("mode-since");
    review.wait_until("the since-last-review diff", |r| {
        r.read(|app| app.mode) == DiffMode::Since
    });
    assert_eq!(review.changed_files(), ["old.txt", "src/lib.rs"]);

    for path in ["old.txt", "src/lib.rs"] {
        review.click(&format!("viewed:{path}"));
        review.settle();
        assert!(is_viewed(&review, path), "{path}");
    }
    assert_eq!(
        *platform.saves.lock().unwrap(),
        [("src/lib.rs".to_string(), true)],
        "old.txt is not among the files the platform knows"
    );
    review.keys("secondary-shift-m");
    assert!(is_viewed(&review, "src/lib.rs"), "in the whole change too");

    review.keys("secondary-shift-m");
    review.click("viewed:old.txt");
    assert!(!is_viewed(&review, "old.txt"), "and unmarked again");
}
