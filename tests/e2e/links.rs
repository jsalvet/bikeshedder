//! Copying a link to a line, or to selected lines, of the change on its forge's website.

use crate::feature_repo;
use crate::harness::Review;
use bikeshedder::cli::{ForgeKind, Target};
use bikeshedder::forge::local::LocalForge;
use bikeshedder::forge::{Discussion, Forge, NewComment, Note, ReviewOutcome, Snapshot};
use bikeshedder::ui::code_view::Row;
use gpui::{Modifiers, MouseButton, point, px};
use sha2::{Digest, Sha256};
use std::sync::Arc;

const GITHUB: &str = "https://github.com/o/r/pull/1";
const GITLAB: &str = "https://gitlab.example.com/g/p/-/merge_requests/1";

/// The local review, standing in for a change on GitHub or GitLab at `url`.
struct WebForge {
    inner: LocalForge,
    kind: ForgeKind,
    url: &'static str,
}

impl WebForge {
    fn wrap(kind: ForgeKind, url: &'static str) -> impl FnOnce(LocalForge) -> Arc<dyn Forge> {
        move |inner| Arc::new(WebForge { inner, kind, url })
    }

    fn on_web(&self, mut s: Snapshot) -> Snapshot {
        s.info.web_url = self.url.into();
        s
    }
}

impl Forge for WebForge {
    fn kind(&self) -> ForgeKind {
        self.kind
    }
    fn is_local(&self) -> bool {
        true
    }
    fn target(&self) -> &Target {
        self.inner.target()
    }
    fn load(&self) -> anyhow::Result<Snapshot> {
        self.inner.load().map(|s| self.on_web(s))
    }
    fn refresh(&self) -> anyhow::Result<Snapshot> {
        self.inner.refresh().map(|s| self.on_web(s))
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
    fn submit_review(&self, o: ReviewOutcome, summary: &str, head: &str) -> anyhow::Result<()> {
        self.inner.submit_review(o, summary, head)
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
        self.inner.mr_state()
    }
}

fn open(kind: ForgeKind, url: &'static str) -> (crate::harness::TestRepo, Review) {
    let repo = feature_repo();
    let review = Review::open_with(&repo, "main", "feature", WebForge::wrap(kind, url));
    (repo, review)
}

/// The row showing `text` in the active view.
fn row_of(review: &Review, text: &str) -> usize {
    review.read_view(|v| {
        v.rows
            .iter()
            .position(|r| matches!(r, Row::Line(l) if l.text.as_str() == text))
            .unwrap_or_else(|| panic!("no line {text:?}"))
    })
}

fn copied(review: &Review) -> Option<String> {
    review.cx.read_from_clipboard().and_then(|c| c.text())
}

fn right_click(review: &mut Review, row: usize) {
    let b = review.bounds(&format!("code:{row}")).unwrap();
    let at = point(b.left() + px(4.), b.center().y);
    review
        .cx
        .simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    review
        .cx
        .simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    review.settle();
}

/// Drag from the start of row `from` to the end of row `to`.
fn select(review: &mut Review, from: usize, to: usize) {
    let start = review.bounds(&format!("code:{from}")).unwrap();
    let end = review.bounds(&format!("code:{to}")).unwrap();
    let (a, b) = (
        point(start.left() + px(1.), start.center().y),
        point(end.right() - px(1.), end.center().y),
    );
    review
        .cx
        .simulate_mouse_down(a, MouseButton::Left, Modifiers::none());
    review
        .cx
        .simulate_mouse_move(b, Some(MouseButton::Left), Modifiers::none());
    review
        .cx
        .simulate_mouse_up(b, MouseButton::Left, Modifiers::none());
    review.settle();
}

fn sha256(s: &str) -> String {
    Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[test]
fn the_line_menu_copies_a_github_link_to_the_line() {
    let (_repo, mut review) = open(ForgeKind::GitHub, GITHUB);
    let row = row_of(&review, "    20");
    right_click(&mut review, row);
    review.click("m-copy-link");
    let hash = sha256("src/lib.rs");
    assert_eq!(
        copied(&review),
        Some(format!("{GITHUB}/files#diff-{hash}R6"))
    );

    // A removed line is on the left.
    let row = row_of(&review, "    2");
    right_click(&mut review, row);
    review.click("m-copy-link");
    assert_eq!(
        copied(&review),
        Some(format!("{GITHUB}/files#diff-{hash}L6"))
    );
}

#[test]
fn selected_lines_get_a_github_link_to_the_range() {
    let (_repo, mut review) = open(ForgeKind::GitHub, GITHUB);
    let (from, to) = (
        row_of(&review, "pub fn three() -> u32 {"),
        row_of(&review, "    3"),
    );
    select(&mut review, from, to);
    review.keys("secondary-alt-shift-c");
    let hash = sha256("src/lib.rs");
    assert_eq!(
        copied(&review),
        Some(format!("{GITHUB}/files#diff-{hash}R9-R10"))
    );

    // The menu of a selected line offers the range too.
    right_click(&mut review, to);
    review.click("m-copy-link");
    assert_eq!(
        copied(&review),
        Some(format!("{GITHUB}/files#diff-{hash}R9-R10"))
    );

    // A line outside the selection gets a link of its own.
    let other = row_of(&review, "    20");
    right_click(&mut review, other);
    review.click("m-copy-link");
    assert_eq!(
        copied(&review),
        Some(format!("{GITHUB}/files#diff-{hash}R6"))
    );
}

#[test]
fn gitlab_links_go_to_the_line_as_gitlab_names_it() {
    let (_repo, mut review) = open(ForgeKind::GitLab, GITLAB);
    let row = row_of(&review, "    20");
    right_click(&mut review, row);
    review.click("m-copy-link");
    let hash = sha1_smol::Sha1::from("src/lib.rs").digest().to_string();
    // The removed "    2" (old line 6) comes before it, so GitLab's old counter is at 7.
    assert_eq!(copied(&review), Some(format!("{GITLAB}/diffs#{hash}_7_6")));
}

#[test]
fn a_file_gets_a_permalink_at_the_head_commit() {
    let (_repo, mut review) = open(ForgeKind::GitHub, GITHUB);
    let abs = review.read(|a| a.worktree().unwrap().join("src/lib.rs"));
    let app = review.app.clone();
    review.cx.update(|window, cx| {
        app.update(cx, |a, cx| {
            a.open_file(abs, Some(9), None, false, None, None, window, cx)
        })
    });
    review.settle();
    let head = review.read(|a| a.snap.as_ref().unwrap().info.head_sha.clone());
    let (from, to) = (
        row_of(&review, "pub fn three() -> u32 {"),
        row_of(&review, "    3"),
    );
    select(&mut review, from, to);
    review.keys("secondary-alt-shift-c");
    assert_eq!(
        copied(&review),
        Some(format!(
            "https://github.com/o/r/blob/{head}/src/lib.rs#L9-L10"
        ))
    );
}

#[test]
fn a_local_review_has_no_link_to_copy() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");
    let row = row_of(&review, "    20");
    right_click(&mut review, row);
    assert!(review.bounds("m-copy").is_some(), "no menu");
    assert!(review.bounds("m-copy-link").is_none());
}
