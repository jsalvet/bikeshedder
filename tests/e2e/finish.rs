use crate::feature_repo;
use crate::harness::{Review, TestRepo};
use bikeshedder::ui::app::DiffMode;

fn draft_comment(review: &mut Review) {
    let row = review.line_row("src/new.rs", 1);
    review.click(&format!("add-comment:{row}"));
    review.type_text("Draft note");
    review.click("comment-review");
}

#[test]
fn approving_publishes_pending_comments() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");
    draft_comment(&mut review);
    assert_eq!(review.read(|app| app.pending_count()), 1);

    review.click("finish");
    assert!(
        review.read(|app| app.finish_open()),
        "the Finish review dialog opens"
    );
    review.click("o-approve");
    review.click("finish-submit");

    assert!(!review.read(|app| app.finish_open()), "the dialog closes");
    let db = review.local_db();
    assert_eq!(db["approved"], true);
    assert_eq!(db["discussions"][0]["notes"][0]["pending"], false);
    assert_eq!(review.read(|app| app.pending_count()), 0);
}

#[test]
fn cancel_closes_the_dialog_without_submitting() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");

    review.keys("secondary-shift-enter");
    assert!(
        review.read(|app| app.finish_open()),
        "cmd-shift-enter opens the dialog"
    );
    review.click("o-approve");
    review.click("finish-cancel");

    assert!(!review.read(|app| app.finish_open()));
    assert_ne!(review.local_db()["approved"], true);
}

#[test]
fn since_my_last_review_shows_only_newer_changes() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");

    // Nothing reviewed yet: the mode is unavailable.
    review.click("mode-since");
    assert_eq!(review.read(|app| app.mode), DiffMode::All);

    review.click("finish");
    review.click("o-approve");
    review.click("finish-submit");

    // New commits arrive; the next update offers to reload, without any button.
    repo.write("src/new.rs", "pub const NEW: bool = false;\n")
        .write("CHANGELOG.md", "- new stuff\n");
    let new_head = repo.commit("follow-up");
    review.advance(61_000);
    assert_eq!(review.read(|app| app.new_head.clone()), Some(new_head));
    assert_eq!(
        review.changed_files(),
        ["old.txt", "src/lib.rs", "src/new.rs"],
        "the reviewed diff stays until reload"
    );

    review.click("reload");
    assert_eq!(
        review.changed_files(),
        ["CHANGELOG.md", "old.txt", "src/lib.rs", "src/new.rs"]
    );

    review.click("mode-since");
    review.wait_until("the since-last-review diff", |r| {
        r.read(|app| app.mode) == DiffMode::Since
    });
    assert_eq!(review.changed_files(), ["CHANGELOG.md", "src/new.rs"]);
    assert_eq!(
        review.diff_lines("src/new.rs"),
        [
            "- pub const NEW: bool = true;",
            "+ pub const NEW: bool = false;"
        ]
    );

    review.keys("secondary-shift-m");
    assert_eq!(
        review.read(|app| app.mode),
        DiffMode::All,
        "cmd-shift-m toggles back"
    );
}

fn approve(review: &mut Review) {
    review.click("finish");
    review.click("o-approve");
    review.click("finish-submit");
}

/// Commit to `main` behind the feature branch's back, then return to `feature`.
fn commit_upstream(repo: &TestRepo, files: &[(&str, &str)]) {
    repo.git(&["checkout", "-q", "main"]);
    for (path, text) in files {
        repo.write(path, text);
    }
    repo.commit("upstream work");
    repo.git(&["checkout", "-q", "feature"]);
}

fn show_since(review: &mut Review) {
    review.click("mode-since");
    review.wait_until("the since-last-review diff", |r| {
        r.read(|app| app.mode) == DiffMode::Since
    });
}

#[test]
fn since_my_last_review_leaves_out_a_merge_from_the_target_branch() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");
    approve(&mut review);

    commit_upstream(
        &repo,
        &[
            ("src/upstream.rs", "pub fn upstream() {}\n"),
            ("README.md", "# Demo, upstream\n"),
        ],
    );
    repo.git(&["merge", "-q", "--no-edit", "main"]);
    repo.write("src/new.rs", "pub const NEW: bool = false;\n");
    repo.commit("follow-up");

    let mut review = review.reopen(&repo, "main", "feature");
    show_since(&mut review);
    assert_eq!(review.changed_files(), ["src/new.rs"]);
    assert_eq!(
        review.diff_lines("src/new.rs"),
        [
            "- pub const NEW: bool = true;",
            "+ pub const NEW: bool = false;"
        ]
    );
}

#[test]
fn since_my_last_review_is_empty_after_a_plain_rebase() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");
    approve(&mut review);

    // Upstream also edits a file the branch changes, elsewhere in it.
    commit_upstream(
        &repo,
        &[
            ("src/upstream.rs", "pub fn upstream() {}\n"),
            (
                "src/lib.rs",
                "//! Docs.\n\npub fn one() -> u32 {\n    1\n}\n\npub fn two() -> u32 {\n    2\n}\n",
            ),
        ],
    );
    repo.git(&["rebase", "-q", "main"]);

    let mut review = review.reopen(&repo, "main", "feature");
    show_since(&mut review);
    assert!(
        review.changed_files().is_empty(),
        "{:?}",
        review.changed_files()
    );
}

#[test]
fn since_my_last_review_shows_how_conflicts_were_resolved() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");
    approve(&mut review);

    // Upstream changes the line the branch changed, and edits the file the branch deleted.
    commit_upstream(
        &repo,
        &[
            ("src/upstream.rs", "pub fn upstream() {}\n"),
            (
                "src/lib.rs",
                "pub fn one() -> u32 {\n    1\n}\n\npub fn two() -> u32 {\n    200\n}\n",
            ),
            ("old.txt", "still here\n"),
        ],
    );
    repo.git(&["reset", "-q", "--hard", "main"]);
    repo.write("src/lib.rs", "pub fn one() -> u32 {\n    1\n}\n\npub fn two() -> u32 {\n    220\n}\n\npub fn three() -> u32 {\n    3\n}\n")
        .write("src/new.rs", "pub const NEW: bool = true;\n")
        .remove("old.txt");
    repo.commit("feature work, rebased");

    let mut review = review.reopen(&repo, "main", "feature");
    show_since(&mut review);
    assert_eq!(review.changed_files(), ["src/lib.rs"]);
    let changed: Vec<String> = review
        .diff_lines("src/lib.rs")
        .into_iter()
        .filter(|l| !l.starts_with(' '))
        .collect();
    assert_eq!(
        changed,
        ["-     20", "+     220"],
        "the reviewed line against its resolution, without conflict markers"
    );
}

#[test]
fn marking_reviewed_moves_the_starting_point_at_once() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");
    approve(&mut review);
    repo.write("src/new.rs", "pub const NEW: bool = false;\n");
    repo.commit("follow-up");
    let mut review = review.reopen(&repo, "main", "feature");
    show_since(&mut review);

    review.click("mark-reviewed");
    assert_eq!(
        review.read(|app| app.mode),
        DiffMode::All,
        "nothing is newer than the version just reviewed"
    );
    review.click("mode-since");
    review.keys("secondary-shift-m");
    assert_eq!(review.read(|app| app.mode), DiffMode::All);

    repo.write("CHANGELOG.md", "- new stuff\n");
    repo.commit("another follow-up");
    review.advance(61_000);
    review.click("reload");
    show_since(&mut review);
    assert_eq!(review.changed_files(), ["CHANGELOG.md"]);
}

#[test]
fn finishing_a_review_moves_the_starting_point_at_once() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");
    approve(&mut review);
    repo.write("src/new.rs", "pub const NEW: bool = false;\n");
    let head = repo.commit("follow-up");
    let mut review = review.reopen(&repo, "main", "feature");
    show_since(&mut review);

    approve(&mut review);
    assert_eq!(
        review.read(|app| (app.mode, app.baseline.clone())),
        (DiffMode::All, Some(head))
    );
    assert!(review.read(|app| app.since_baseline().is_none()));
}

#[test]
fn a_comparison_overtaken_by_a_reload_is_dropped() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");
    approve(&mut review);
    repo.write("src/new.rs", "pub const NEW: bool = false;\n");
    repo.commit("follow-up");
    let mut review = review.reopen(&repo, "main", "feature");
    repo.write("CHANGELOG.md", "- new stuff\n");
    let head = repo.commit("another follow-up");

    let app = review.app.clone();
    review.cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.set_mode(DiffMode::Since, window, cx);
            app.reload(window, cx);
            app.set_mode(DiffMode::Since, window, cx);
        })
    });
    review.settle();
    review.wait_until("the reload", |r| {
        r.read(|app| app.snap.as_ref().is_some_and(|s| s.info.head_sha == head))
    });
    review.advance(500);
    assert_eq!(review.read(|app| app.mode), DiffMode::All);
    assert!(review.read(|app| app.busy.is_none()));

    show_since(&mut review);
    assert_eq!(review.changed_files(), ["CHANGELOG.md", "src/new.rs"]);
}
