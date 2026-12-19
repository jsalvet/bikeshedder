use crate::feature_repo;
use crate::harness::Review;
use bikeshedder::cli::{ForgeKind, Target};
use bikeshedder::forge::local::LocalForge;
use bikeshedder::forge::{Discussion, Forge, NewComment, Note, ReviewOutcome, Snapshot};
use bikeshedder::ui::code_view::Row;
use bikeshedder::ui::threads;
use bikeshedder::util::TimedOut;
use std::sync::Arc;

/// Click the gutter "+" next to new-side `line` of `path` and type `body`.
fn start_comment(review: &mut Review, path: &str, line: u32, body: &str) {
    let row = review.line_row(path, line);
    review.click(&format!("add-comment:{row}"));
    assert!(
        review.read_view(|v| v.composer.is_some()),
        "the comment box opens"
    );
    review.type_text(body);
}

fn thread_rows(review: &Review) -> usize {
    review.read_view(|v| {
        v.rows
            .iter()
            .filter(|r| matches!(r, Row::Thread(_)))
            .count()
    })
}

#[test]
fn commenting_on_a_line_posts_it_and_shows_the_thread() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");
    assert_eq!(thread_rows(&review), 0);

    start_comment(&mut review, "src/lib.rs", 6, "Why 20?");
    review.click("comment-now");

    assert!(
        review.read_view(|v| v.composer.is_none()),
        "the comment box closes"
    );
    assert_eq!(
        thread_rows(&review),
        1,
        "the thread is shown under the line"
    );
    let db = review.local_db();
    let d = &db["discussions"][0];
    assert_eq!(d["anchor"]["new_path"], "src/lib.rs");
    assert_eq!(d["anchor"]["new_line"], 6);
    assert_eq!(d["notes"][0]["body"], "Why 20?");
    assert_eq!(d["notes"][0]["pending"], false);
}

#[test]
fn the_comment_box_stays_until_the_comment_shows() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");
    start_comment(&mut review, "src/lib.rs", 6, "Why 20?");
    // As a click on "Add comment now" does, without running what it starts.
    let view = review.view();
    review
        .cx
        .update(|window, cx| view.update(cx, |v, cx| threads::submit(v, false, window, cx)));
    assert!(
        review.read_view(|v| v.composer.as_ref().is_some_and(|c| c.submitting.is_some())),
        "the box shows it is being sent"
    );
    // Step through the post and the refresh after it: the box never goes before the comment
    // is there to take its place.
    let executor = review.cx.executor();
    while executor.tick() {
        let shown = review.read(|app| app.discussions().len());
        let open = review.read_view(|v| v.composer.is_some());
        assert!(
            open || shown == 1,
            "the comment box went before the comment showed"
        );
    }
    review.settle();
    assert!(review.read_view(|v| v.composer.is_none()));
    assert_eq!(thread_rows(&review), 1);
}

#[test]
fn comments_on_removed_lines_anchor_to_the_old_side() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");
    let row = review.read_view(|v| {
        v.rows.iter().position(
            |r| matches!(r, Row::Line(l) if l.new.is_none() && l.text.as_str().trim() == "2"),
        )
    });
    review.click(&format!(
        "add-comment:{}",
        row.expect("the removed `2` line is shown")
    ));
    review.type_text("Was 2 wrong?");
    review.click("comment-now");

    let db = review.local_db();
    let anchor = &db["discussions"][0]["anchor"];
    assert_eq!(anchor["old_path"], "src/lib.rs");
    assert_eq!(anchor["old_line"], 6);
    assert!(anchor["new_line"].is_null(), "{anchor}");
}

#[test]
fn adding_to_the_review_keeps_the_comment_pending() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");

    start_comment(&mut review, "src/new.rs", 1, "Should this be configurable?");
    review.click("comment-review");

    assert_eq!(review.read(|app| app.pending_count()), 1);
    assert_eq!(
        review.local_db()["discussions"][0]["notes"][0]["pending"],
        true
    );
}

#[test]
fn cancel_discards_the_comment() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");

    start_comment(&mut review, "src/new.rs", 1, "never mind");
    review.click("comment-cancel");

    assert!(review.read_view(|v| v.composer.is_none()));
    assert!(
        review.local_db()["discussions"]
            .as_array()
            .is_none_or(|d| d.is_empty())
    );
}

#[test]
fn comments_are_still_there_after_reopening() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");
    start_comment(&mut review, "src/lib.rs", 10, "Nice addition.");
    review.click("comment-now");

    let review = review.reopen(&repo, "main", "feature");
    assert_eq!(review.read(|app| app.discussions().len()), 1);
    assert_eq!(thread_rows(&review), 1);
}

#[test]
fn a_resolved_thread_opens_and_collapses_from_the_same_place() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");
    start_comment(&mut review, "src/lib.rs", 6, "Why 20?");
    review.click("comment-now");
    let id = review.read(|app| app.snap.as_ref().unwrap().discussions[0].id.clone());

    review.click(&format!("resolve:{id}"));
    let toggle = format!("thread-toggle:{id}");
    let collapsed = review
        .bounds(&toggle)
        .expect("a resolved thread collapses to its bar");
    review.click(&toggle);
    assert!(
        review.bounds(&format!("resolve:{id}")).is_some(),
        "clicking the bar opens the thread"
    );
    let open = review
        .bounds(&toggle)
        .expect("the bar stays at the top of the open thread");
    assert_eq!(
        open.origin, collapsed.origin,
        "the toggle doesn't move when the thread opens"
    );
    review.click(&toggle);
    assert!(
        review.bounds(&format!("resolve:{id}")).is_none(),
        "clicking it again collapses the thread"
    );
    assert_eq!(review.bounds(&toggle).unwrap().origin, collapsed.origin);
}

/// Scroll the Changes view back to the overview at the top.
fn scroll_to_top(review: &mut Review) {
    // Let a refresh after posting finish first: rebuilding the rows keeps the old scroll anchor.
    review.settle();
    let view = review.view();
    review.cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.scroll_to_offset(gpui::ListOffset::default());
            cx.notify();
        })
    });
    review.settle();
}

#[test]
fn the_general_comment_box_opens_in_view_under_many_comments() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");
    for i in 0..20 {
        scroll_to_top(&mut review);
        assert!(
            review.bounds("general-comment").is_some(),
            "the button is under the description before comment {i}"
        );
        review.click("general-comment");
        review.type_text(&format!("Comment {i}"));
        review.click("comment-now");
    }
    scroll_to_top(&mut review);
    assert_eq!(thread_rows(&review), 20);

    review.click("general-comment");
    assert!(
        review.bounds("comment-cancel").is_some(),
        "the comment box is scrolled into view"
    );
}

#[test]
fn an_outdated_thread_sits_on_the_line_it_became() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");
    start_comment(&mut review, "src/lib.rs", 10, "Why 3?");
    review.click("comment-now");

    // Two lines land above it and the line itself changes.
    repo.write("src/lib.rs", "// Numbers.\n\npub fn one() -> u32 {\n    1\n}\n\npub fn two() -> u32 {\n    20\n}\n\npub fn three() -> u32 {\n    30\n}\n");
    repo.commit("thirty");
    let mut review = review.reopen(&repo, "main", "feature");
    assert!(review.read(|a| a.discussions()[0].outdated));

    review.wait_until("the outdated thread is under the line it became", |r| {
        let at = r.line_row("src/lib.rs", 12);
        r.read_view(|v| matches!(v.rows.get(at + 1), Some(Row::Thread(_))))
    });
    assert!(
        review.read_view(|v| !v.rows.iter().any(|r| matches!(r, Row::ThreadGroup { .. }))),
        "no \"outdated threads\" group is left"
    );
}

/// Where the file under `src/lib.rs` starts: it follows the rows above as they grow or shrink.
fn next_file(review: &mut Review) -> gpui::Pixels {
    review
        .bounds("file-header:src/new.rs")
        .expect("the next file's header is on screen")
        .origin
        .y
}

#[test]
fn a_resolved_thread_slides_open_and_shut() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");
    start_comment(&mut review, "src/lib.rs", 6, "Why 20?");
    review.click("comment-now");
    let id = review.read(|app| app.snap.as_ref().unwrap().discussions[0].id.clone());
    review.click(&format!("resolve:{id}"));
    review.animate();
    let toggle = format!("thread-toggle:{id}");
    let shut = next_file(&mut review);

    review.click(&toggle);
    review.advance(100);
    let midway = next_file(&mut review);
    review.finish_animations();
    let open = next_file(&mut review);
    assert!(
        shut < midway && midway < open,
        "opens gradually: {shut:?} < {midway:?} < {open:?}"
    );

    review.click(&toggle);
    assert!(
        review.bounds(&format!("resolve:{id}")).is_some(),
        "the thread stays drawn while it shrinks"
    );
    review.advance(100);
    let midway = next_file(&mut review);
    assert!(
        shut < midway && midway < open,
        "shuts gradually: {shut:?} < {midway:?} < {open:?}"
    );
    review.finish_animations();
    assert!(
        review.bounds(&format!("resolve:{id}")).is_none(),
        "the thread ends shut"
    );
    assert_eq!(next_file(&mut review), shut);
}

#[test]
fn the_comment_box_slides_in_and_out() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");
    review.animate();
    let before = next_file(&mut review);

    let row = review.line_row("src/lib.rs", 6);
    review.click(&format!("add-comment:{row}"));
    review.advance(100);
    let midway = next_file(&mut review);
    review.finish_animations();
    let open = next_file(&mut review);
    assert!(
        before < midway && midway < open,
        "grows in: {before:?} < {midway:?} < {open:?}"
    );

    review.click("comment-cancel");
    assert!(
        review.read_view(|v| v.composer.is_some()),
        "the box stays while it shrinks"
    );
    review.advance(100);
    let midway = next_file(&mut review);
    assert!(
        before < midway && midway < open,
        "shrinks away: {before:?} < {midway:?} < {open:?}"
    );
    review.finish_animations();
    assert!(
        review.read_view(|v| v.composer.is_none()),
        "then it is gone"
    );
    assert_eq!(next_file(&mut review), before);
}

/// Start sending the open comment box, as a click on "Add comment now" does, without running
/// what it starts.
fn begin_submit(review: &mut Review) {
    let view = review.view();
    review
        .cx
        .update(|window, cx| view.update(cx, |v, cx| threads::submit(v, false, window, cx)));
}

#[test]
fn cancelling_while_sending_leaves_the_next_box_alone() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");
    start_comment(&mut review, "src/lib.rs", 6, "Why 20?");
    begin_submit(&mut review);
    review.click("comment-cancel");
    review.finish_animations();
    // Another box opens before the first one's comment lands.
    let view = review.view();
    review
        .cx
        .update(|window, cx| view.update(cx, |v, cx| v.open_general_comment(window, cx)));
    review.settle();
    assert_eq!(
        review.read(|app| app.discussions().len()),
        1,
        "the cancelled comment was sent all the same"
    );
    assert!(
        review.read_view(|v| v.composer.as_ref().is_some_and(|c| c.submitting.is_none())),
        "and the box opened since stays open"
    );
}

/// A platform whose comments land but whose answer never comes back in time.
struct SlowForge(LocalForge);

impl Forge for SlowForge {
    fn kind(&self) -> ForgeKind {
        self.0.kind()
    }
    fn is_local(&self) -> bool {
        true
    }
    fn target(&self) -> &Target {
        self.0.target()
    }
    fn load(&self) -> anyhow::Result<Snapshot> {
        self.0.load()
    }
    fn refresh(&self) -> anyhow::Result<Snapshot> {
        self.0.refresh()
    }
    fn post_comment(&self, c: &NewComment) -> anyhow::Result<()> {
        self.0.post_comment(c)?;
        Err(TimedOut {
            program: "glab".into(),
            limit: std::time::Duration::from_secs(60),
        }
        .into())
    }
    fn edit_note(&self, d: &Discussion, n: &Note, body: &str) -> anyhow::Result<()> {
        self.0.edit_note(d, n, body)
    }
    fn delete_note(&self, d: &Discussion, n: &Note) -> anyhow::Result<()> {
        self.0.delete_note(d, n)
    }
    fn set_resolved(&self, d: &Discussion, resolved: bool) -> anyhow::Result<()> {
        self.0.set_resolved(d, resolved)
    }
    fn submit_review(&self, o: ReviewOutcome, summary: &str, head: &str) -> anyhow::Result<()> {
        self.0.submit_review(o, summary, head)
    }
    fn unapprove(&self) -> anyhow::Result<()> {
        self.0.unapprove()
    }
    fn apply_suggestion(&self, id: u64) -> anyhow::Result<()> {
        self.0.apply_suggestion(id)
    }
    fn fetch_image(&self, url: &str) -> anyhow::Result<Vec<u8>> {
        self.0.fetch_image(url)
    }
    fn allows_comments_outside_hunks(&self) -> bool {
        self.0.allows_comments_outside_hunks()
    }
    fn clone_url(&self) -> anyhow::Result<String> {
        self.0.clone_url()
    }
    fn mr_state(&self) -> anyhow::Result<String> {
        self.0.mr_state()
    }
}

#[test]
fn a_comment_that_timed_out_but_landed_shows_up() {
    let repo = feature_repo();
    let mut review = Review::open_with(&repo, "main", "feature", |f| Arc::new(SlowForge(f)));
    start_comment(&mut review, "src/lib.rs", 6, "Why 20?");
    review.click("comment-now");
    assert_eq!(
        review.read(|app| app.discussions().len()),
        1,
        "the refresh after the timeout shows the comment that landed"
    );
    let view = review.view();
    let text = review.cx.update(|_, cx| {
        let v = view.read(cx);
        let c = v.composer.as_ref().expect("the box stays");
        assert!(c.submitting.is_none(), "ready to cancel or send again");
        c.input.read(cx).value().to_string()
    });
    assert_eq!(text, "Why 20?", "with its text");
}
