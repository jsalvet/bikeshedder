//! Selecting code with the mouse and copying it.

use crate::feature_repo;
use crate::harness::Review;
use bikeshedder::ui::code_view::Row;
use gpui::{Modifiers, MouseButton, MouseDownEvent, point, px};

/// The row showing `text` in the active view.
fn row_of(review: &Review, text: &str) -> usize {
    review.read_view(|v| {
        v.rows
            .iter()
            .position(|r| matches!(r, Row::Line(l) if l.text.as_str() == text))
            .unwrap_or_else(|| panic!("no line {text:?}"))
    })
}

fn selected(review: &Review) -> Option<String> {
    review.read_view(|v| v.selected_text())
}

#[test]
fn dragging_across_lines_selects_and_copies_them() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");
    let (from, to) = (
        row_of(&review, "pub fn three() -> u32 {"),
        row_of(&review, "    3"),
    );
    let start = review.bounds(&format!("code:{from}")).unwrap();
    let end = review.bounds(&format!("code:{to}")).unwrap();
    // From the start of one line to past the end of the next.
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
    assert_eq!(
        selected(&review).as_deref(),
        Some("pub fn three() -> u32 {\n    3")
    );

    review.keys("secondary-c");
    let copied = review.cx.read_from_clipboard().and_then(|c| c.text());
    assert_eq!(copied.as_deref(), Some("pub fn three() -> u32 {\n    3"));

    // Moving without the button down no longer selects.
    review.cx.simulate_mouse_move(a, None, Modifiers::none());
    review.settle();
    assert_eq!(
        selected(&review).as_deref(),
        Some("pub fn three() -> u32 {\n    3")
    );

    // A plain click drops it, and Escape too.
    review.cx.simulate_click(a, Modifiers::none());
    review.settle();
    assert_eq!(selected(&review), None);
}

#[test]
fn a_double_click_selects_a_word_and_shift_extends() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");
    let row = row_of(&review, "pub const NEW: bool = true;");
    let b = review.bounds(&format!("code:{row}")).unwrap();
    // On the first word.
    let at = point(b.left() + px(1.), b.center().y);
    review.cx.simulate_event(MouseDownEvent {
        button: MouseButton::Left,
        position: at,
        modifiers: Modifiers::none(),
        click_count: 2,
        first_mouse: false,
    });
    review
        .cx
        .simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    review.settle();
    assert_eq!(selected(&review).as_deref(), Some("pub"));

    let end = point(b.right() - px(1.), b.center().y);
    review
        .cx
        .simulate_mouse_down(end, MouseButton::Left, Modifiers::shift());
    review
        .cx
        .simulate_mouse_up(end, MouseButton::Left, Modifiers::shift());
    review.settle();
    assert_eq!(
        selected(&review).as_deref(),
        Some("pub const NEW: bool = true;")
    );

    review.keys("escape");
    assert_eq!(selected(&review), None);
}

#[test]
fn select_all_takes_every_line() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");
    review.keys("secondary-a");
    let all = selected(&review).expect("a selection");
    assert!(all.contains("pub fn three() -> u32 {"), "{all}");
    assert!(all.contains("going away"), "{all}");
}
