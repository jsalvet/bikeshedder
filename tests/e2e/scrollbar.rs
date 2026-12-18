use crate::harness::{Review, TestRepo};
use crate::long_files_repo;
use gpui::{Bounds, Modifiers, MouseButton, Pixels, point, px};

/// Drag the scrollbar at the right edge of `area` from its top to its bottom.
fn drag_to_bottom(review: &mut Review, area: Bounds<Pixels>) {
    let x = area.right() - px(7.);
    let (from, to) = (
        point(x, area.top() + px(20.)),
        point(x, area.bottom() - px(2.)),
    );
    review.cx.simulate_mouse_move(from, None, Modifiers::none());
    review.settle();
    review
        .cx
        .simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    review.settle();
    // In steps, as a hand would: the bar limits how often it follows.
    for i in 1..=10 {
        std::thread::sleep(std::time::Duration::from_millis(20));
        review.cx.simulate_mouse_move(
            from + (to - from) * (i as f32 / 10.),
            MouseButton::Left,
            Modifiers::none(),
        );
        review.advance(20);
    }
    review
        .cx
        .simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    review.settle();
}

#[test]
fn dragging_the_diffs_scrollbar_reaches_the_end() {
    // Many files: each one's header is taller than the line it is taken for until drawn.
    let repo = long_files_repo();
    for i in 0..40 {
        repo.write(&format!("b{i:02}.txt"), "one\ntwo\n");
    }
    repo.commit("small files");
    let mut review = Review::open(&repo, "main", "feature");
    let window = review.cx.update(|window, _| window.viewport_size());
    let header = px(44.);

    // Only the first screen has been drawn, yet the bar covers the whole diff.
    drag_to_bottom(
        &mut review,
        Bounds::from_corners(
            point(px(0.), header + px(34.)),
            point(window.width, window.height - px(24.)),
        ),
    );
    let last = review.line_row("c.txt", 120);
    assert!(
        review.bounds(&format!("add-comment:{last}")).is_some(),
        "the last line is on screen; top row is {}",
        review.read_view(|v| v.scroll_top().item_ix)
    );
}

#[test]
fn the_sidebar_has_a_scrollbar() {
    let repo = TestRepo::new();
    repo.write("README.md", "# Demo\n");
    repo.commit("base");
    repo.branch("feature");
    for i in 0..80 {
        repo.write(&format!("f{i:02}.txt"), "new\n");
    }
    repo.commit("many files");
    let mut review = Review::open(&repo, "main", "feature");
    assert!(review.bounds("sidebar-file:f79.txt").is_none());

    let (first, width) = (
        review.bounds("sidebar-changed:f00.txt").unwrap(),
        review.read(|app| app.sidebar_width),
    );
    let window = review.cx.update(|window, _| window.viewport_size());
    drag_to_bottom(
        &mut review,
        Bounds::from_corners(first.origin, point(width, window.height)),
    );
    assert!(
        review.bounds("sidebar-file:f79.txt").is_some(),
        "the repository's last file is on screen"
    );
}

#[test]
fn search_results_and_the_file_picker_have_scrollbars() {
    let repo = long_files_repo();
    let mut review = Review::open(&repo, "main", "feature");
    let bars = |review: &mut Review| review.bounds("scrollbar-overlay");
    let diff = bars(&mut review).expect("the diff has one");

    review.keys("secondary-p");
    let picker = bars(&mut review).expect("and the picker");
    assert!(
        picker.size.width < diff.size.width,
        "{picker:?} is the picker's, not the diff's {diff:?}"
    );
    review.keys("escape");

    review.keys("secondary-shift-f");
    let panel = bars(&mut review).expect("and the results");
    assert!(
        panel.top() > diff.top() + px(100.),
        "{panel:?} is at the bottom, not over the diff {diff:?}"
    );
}
