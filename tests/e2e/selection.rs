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

#[test]
fn dragging_past_the_bottom_scrolls_and_selects_on() {
    let repo = crate::long_files_repo();
    let mut review = Review::open(&repo, "main", "feature");
    let row = row_of(&review, "a.txt line 3");
    let b = review.bounds(&format!("code:{row}")).unwrap();
    let top = review.read_view(|v| v.scroll_top());
    review.cx.simulate_mouse_down(
        point(b.left() + px(1.), b.center().y),
        MouseButton::Left,
        Modifiers::none(),
    );
    // Below the list, at the bottom of the window, and held there.
    let low = point(b.left() + px(40.), px(918.));
    review
        .cx
        .simulate_mouse_move(low, Some(MouseButton::Left), Modifiers::none());
    review.advance(500);
    let scrolled = review.read_view(|v| v.scroll_top());
    assert!(
        scrolled.item_ix > top.item_ix,
        "still at {scrolled:?} from {top:?}"
    );
    let text = selected(&review).expect("a selection");
    assert!(text.starts_with("a.txt line 3\na.txt line 4\n"), "{text}");
    let lines = text.lines().count();
    assert!(lines > 40, "only {lines} lines selected");

    // Letting go stops it.
    review
        .cx
        .simulate_mouse_up(low, MouseButton::Left, Modifiers::none());
    review.settle();
    let at = review.read_view(|v| v.scroll_top());
    review.advance(500);
    assert_eq!(review.read_view(|v| v.scroll_top()), at);
    assert_eq!(selected(&review).map(|t| t.lines().count()), Some(lines));
}

#[test]
fn dragging_above_the_list_scrolls_back_up() {
    let repo = crate::long_files_repo();
    let mut review = Review::open(&repo, "main", "feature");
    review.scroll_over("code:3", 900.);
    // A line in the middle of what is now in view.
    let lines: Vec<_> = (40..100)
        .map(|n| (n, row_of(&review, &format!("a.txt line {n}"))))
        .collect();
    let (n, row) = lines
        .into_iter()
        .find(|(_, row)| {
            review
                .bounds(&format!("code:{row}"))
                .is_some_and(|b| b.top() > px(400.))
        })
        .expect("a line halfway down");
    let b = review.bounds(&format!("code:{row}")).unwrap();
    // Past the end of the line, short of the scrollbar.
    review.cx.simulate_mouse_down(
        point(b.right() - px(60.), b.center().y),
        MouseButton::Left,
        Modifiers::none(),
    );
    let high = point(b.left() + px(40.), px(2.));
    review
        .cx
        .simulate_mouse_move(high, Some(MouseButton::Left), Modifiers::none());
    review.advance(2000);
    review
        .cx
        .simulate_mouse_up(high, MouseButton::Left, Modifiers::none());
    review.settle();
    let text = selected(&review).expect("a selection");
    assert!(text.starts_with("a.txt line 1\n"), "{text}");
    assert!(text.ends_with(&format!("a.txt line {n}")), "{text}");
}

#[test]
fn right_click_opens_the_line_menu() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");
    let row = row_of(&review, "pub fn three() -> u32 {");
    let b = review.bounds(&format!("code:{row}")).unwrap();
    // On the word "fn".
    let at = point(b.left() + px(30.), b.center().y);
    review.cx.simulate_mouse_move(at, None, Modifiers::none());
    review.settle();
    review
        .cx
        .simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    review
        .cx
        .simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    review.settle();
    assert!(review.bounds("m-copy").is_some(), "no menu");
    review.click("m-copy");
    let copied = review.cx.read_from_clipboard().and_then(|c| c.text());
    assert_eq!(copied.as_deref(), Some("pub fn three() -> u32 {"));
}

#[test]
fn right_click_past_the_end_of_a_line_opens_its_menu() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");
    let row = row_of(&review, "    3");
    let b = review.bounds(&format!("code:{row}")).unwrap();
    let at = point(b.left() + px(300.), b.center().y);
    review.cx.simulate_mouse_move(at, None, Modifiers::none());
    review.settle();
    review
        .cx
        .simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    review
        .cx
        .simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    review.settle();
    assert!(
        review.bounds("m-def").is_none(),
        "no word, so no definition"
    );
    review.click("m-copy");
    let copied = review.cx.read_from_clipboard().and_then(|c| c.text());
    assert_eq!(copied.as_deref(), Some("    3"));
}
