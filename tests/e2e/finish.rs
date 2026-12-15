use crate::feature_repo;
use crate::harness::Review;
use review::ui::app::DiffMode;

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
    assert!(review.read(|app| app.finish_open()), "the Finish review dialog opens");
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

    review.keys("cmd-shift-enter");
    assert!(review.read(|app| app.finish_open()), "cmd-shift-enter opens the dialog");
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
    repo.write("src/new.rs", "pub const NEW: bool = false;\n").write("CHANGELOG.md", "- new stuff\n");
    let new_head = repo.commit("follow-up");
    review.advance(61_000);
    assert_eq!(review.read(|app| app.new_head.clone()), Some(new_head));
    assert_eq!(review.changed_files(), ["old.txt", "src/lib.rs", "src/new.rs"], "the reviewed diff stays until reload");

    review.click("reload");
    assert_eq!(review.changed_files(), ["CHANGELOG.md", "old.txt", "src/lib.rs", "src/new.rs"]);

    review.click("mode-since");
    review.wait_until("the since-last-review diff", |r| r.read(|app| app.mode) == DiffMode::Since);
    assert_eq!(review.changed_files(), ["CHANGELOG.md", "src/new.rs"]);
    assert_eq!(review.diff_lines("src/new.rs"), ["- pub const NEW: bool = true;", "+ pub const NEW: bool = false;"]);

    review.keys("cmd-shift-m");
    assert_eq!(review.read(|app| app.mode), DiffMode::All, "cmd-shift-m toggles back");
}
