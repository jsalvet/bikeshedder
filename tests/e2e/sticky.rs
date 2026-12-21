//! The header of the file in view stays at the top while its lines scroll.

use crate::harness::Review;
use crate::long_files_repo;
use gpui::{ListOffset, px};

/// Scroll the Changes view to `offset` pixels into row `row`, and draw it twice: the second
/// frame knows where the rows the first one brought in are.
fn scroll_to(review: &mut Review, row: usize, offset: f32) {
    let view = review.view();
    for _ in 0..2 {
        review.cx.update(|_, cx| {
            view.update(cx, |v, cx| {
                v.scroll_to_offset(ListOffset {
                    item_ix: row,
                    offset_in_item: px(offset),
                });
                cx.notify();
            })
        });
        review.settle();
    }
}

#[test]
fn the_file_header_sticks_to_the_top_until_the_next_one_pushes_it_away() {
    let repo = long_files_repo();
    let mut review = Review::open(&repo, "main", "feature");
    let (a, b) = (review.header_row("a.txt"), review.header_row("b.txt"));

    // Its bar just at the top of the view, in its own row: nothing is held.
    scroll_to(&mut review, a, 12.);
    let top = review.bounds("file-header:a.txt").unwrap().origin.y;
    assert!(review.bounds("sticky-file-header:a.txt").is_none());

    // Scrolled into its lines, the header stays where its bar went out of sight.
    scroll_to(&mut review, a, 600.);
    let held = review
        .bounds("sticky-file-header:a.txt")
        .expect("a.txt's header is held at the top");
    assert_eq!(held.origin.y, top);
    assert_eq!(held.size.height, px(32.));

    // The next header comes up under it and pushes it out, the room above its bar between them
    // so their borders don't double up.
    scroll_to(&mut review, b, 0.);
    let view = review.view();
    review
        .cx
        .update(|_, cx| view.update(cx, |v, _| v.scroll_by(px(-10.))));
    review.settle();
    let next = review.bounds("file-header:b.txt").unwrap();
    let held = review.bounds("sticky-file-header:a.txt").unwrap();
    assert_eq!(held.origin.y + held.size.height + px(12.), next.origin.y);
    assert_eq!(held.origin.y, top - px(22.));
    scroll_to(&mut review, b, 0.);
    assert!(review.bounds("sticky-file-header:a.txt").is_none());
    scroll_to(&mut review, b, 12.);
    assert!(review.bounds("sticky-file-header:b.txt").is_none());
    scroll_to(&mut review, b, 13.);
    assert!(review.bounds("sticky-file-header:b.txt").is_some());
}

#[test]
fn the_find_bar_opens_below_the_held_header() {
    let repo = long_files_repo();
    let mut review = Review::open(&repo, "main", "feature");
    let a = review.header_row("a.txt");
    scroll_to(&mut review, a, 600.);
    review.keys("secondary-f");
    let held = review.bounds("sticky-file-header:a.txt").unwrap();
    let find = review.bounds("find-bar").expect("the find bar is open");
    assert!(
        find.origin.y >= held.origin.y + held.size.height,
        "the find bar ({find:?}) is clear of the header ({held:?})"
    );
}

#[test]
fn shutting_the_held_header_lands_on_its_file() {
    let repo = long_files_repo();
    let mut review = Review::open(&repo, "main", "feature");
    let a = review.header_row("a.txt");
    scroll_to(&mut review, a, 600.);
    review.click("sticky-file-header:a.txt");
    review.finish_animations();
    review.settle();
    assert!(review.bounds("sticky-file-header:a.txt").is_none());
    assert_eq!(review.read_view(|v| v.scroll_top().item_ix), a);
    assert!(
        review.bounds("file-header:b.txt").is_some(),
        "a.txt is shut, b.txt follows right under it"
    );
}

#[test]
fn a_file_shut_from_its_held_header_slides_shut() {
    let repo = long_files_repo();
    for how in ["sticky-file-header:a.txt", "sticky-viewed:a.txt"] {
        let mut review = Review::open(&repo, "main", "feature");
        review.animate();
        let a = review.header_row("a.txt");
        scroll_to(&mut review, a, 600.);
        let held = review.bounds("sticky-file-header:a.txt").unwrap();
        review.click(how);
        // The next file's header comes up from the bottom, frame by frame, to just under it.
        let mut places = vec![];
        for _ in 0..40 {
            let still = review
                .bounds("sticky-file-header:a.txt")
                .or_else(|| review.bounds("file-header:a.txt"))
                .expect("a.txt's header stays in view");
            assert_eq!(
                still.top(),
                held.top(),
                "{how}: a.txt's header stays where it is, whole"
            );
            if let Some(b) = review.bounds("file-header:b.txt") {
                places.push(f32::from(b.top()));
            }
            review.advance(10);
        }
        assert!(
            places
                .iter()
                .filter(|p| **p > places[places.len() - 1])
                .count()
                >= 5,
            "{how}: b.txt's header slides up: {places:?}"
        );
        assert!(
            places.windows(2).all(|w| w[1] <= w[0]),
            "{how}: one way only: {places:?}"
        );
        assert_eq!(
            *places.last().unwrap(),
            f32::from(held.bottom() + px(12.)),
            "{how}: ends right under a.txt's header: {places:?}"
        );
    }
}
