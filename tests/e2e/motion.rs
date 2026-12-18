//! Everything that moves goes one way, smoothly: never back, never past where it ends up, and
//! never with a jump. Each test runs a motion 10 ms at a time on the app's clock and follows
//! something it moves.

use crate::harness::Review;
use crate::noise::noisy_repo;
use crate::{feature_repo, harness::TestRepo};
use gpui::{ScrollDelta, ScrollEvent, TouchPhase, point, px};

/// How a motion sets off.
#[derive(Clone, Copy, PartialEq)]
enum Start {
    /// From rest, like everything that eases in and out.
    Slow,
    /// At speed: it eases out only, or turns back mid-way.
    Fast,
}

fn open(repo: &TestRepo) -> Review {
    let mut review = Review::open(repo, "main", "feature");
    review.animate();
    review
}

/// Do `act`, then follow `place` until everything has come to rest (or it is gone).
fn follow(
    review: &mut Review,
    act: impl FnOnce(&mut Review),
    place: impl Fn(&mut Review) -> Option<f32>,
) -> Vec<f32> {
    let mut places = vec![place(review).expect("what is followed is on screen")];
    act(review);
    for _ in 0..40 {
        let Some(at) = place(review) else { break };
        places.push(at);
        review.advance(10);
    }
    places
}

/// Check that what `place` follows moves one way and without a jump once `act` is done.
/// Returns where it started and ended.
fn assert_smooth(
    review: &mut Review,
    what: &str,
    start: Start,
    act: impl FnOnce(&mut Review),
    place: impl Fn(&mut Review) -> Option<f32>,
) -> (f32, f32) {
    let places = follow(review, act, place);
    let (first, last) = (places[0], *places.last().unwrap());
    let distance = (last - first).abs();
    assert!(distance > 5., "{what}: it moves: {places:?}");
    let steps: Vec<f32> = places
        .windows(2)
        .map(|w| (w[1] - w[0]) * (last - first).signum())
        .collect();
    assert!(
        steps.iter().all(|s| *s >= -0.01),
        "{what}: moves one way only: {places:?}"
    );
    // Speed builds up and dies down gradually. A jump, even the right way, is a sudden change;
    // positions are rounded to half a pixel, so allow for that.
    let slack = distance * 0.04 + 1.5;
    let mut before = 0.;
    let mut set_off = start == Start::Slow;
    for s in &steps {
        assert!(
            !set_off || (s - before).abs() <= slack,
            "{what}: jumps by {s} after {before} (of {distance}): {places:?}"
        );
        // At speed, only the first move may be sudden.
        set_off |= *s > 0.;
        before = *s;
    }
    (first, last)
}

/// Check `act` and then `undo`: each is smooth, and undoing it ends where it began.
fn assert_smooth_both_ways(
    review: &mut Review,
    what: &str,
    start: Start,
    act: impl FnOnce(&mut Review),
    undo: impl FnOnce(&mut Review),
    place: impl Fn(&mut Review) -> Option<f32>,
) {
    let (from, to) = assert_smooth(review, what, start, act, &place);
    let (back_from, back_to) =
        assert_smooth(review, &format!("{what}, undone"), start, undo, &place);
    assert_eq!(
        (back_from, back_to),
        (to, from),
        "{what}: undoing it leads back"
    );
}

fn top(selector: &str) -> impl Fn(&mut Review) -> Option<f32> {
    move |r| r.bounds(selector).map(|b| b.top().into())
}

fn left(selector: &str) -> impl Fn(&mut Review) -> Option<f32> {
    move |r| r.bounds(selector).map(|b| b.left().into())
}

fn click(selector: &str) -> impl FnOnce(&mut Review) {
    move |r| r.click(selector)
}

/// Post a comment on a line of src/lib.rs at once, without animation; returns its thread.
fn thread(review: &mut Review, line: u32) -> String {
    let row = review.line_row("src/lib.rs", line);
    review.click(&format!("add-comment:{row}"));
    review.finish_animations();
    review.type_text("Why?");
    review.click("comment-now");
    review.finish_animations();
    review.read(|a| a.discussions().last().unwrap().id.clone())
}

#[test]
fn a_file() {
    let repo = noisy_repo();
    let mut review = open(&repo);
    review.keys("secondary-shift-h");
    review.finish_animations();
    let header = "file-header:src/lib.rs";
    assert_smooth_both_ways(
        &mut review,
        "shutting a file",
        Start::Slow,
        click(header),
        click(header),
        top("file-header:tests/it.rs"),
    );
    let viewed = "viewed:src/lib.rs";
    assert_smooth_both_ways(
        &mut review,
        "marking a file viewed",
        Start::Slow,
        click(viewed),
        click(viewed),
        top("file-header:tests/it.rs"),
    );
}

#[test]
fn a_file_turned_back_midway() {
    let repo = noisy_repo();
    let mut review = open(&repo);
    review.keys("secondary-shift-h");
    review.finish_animations();
    let header = "file-header:src/lib.rs";
    for what in ["shutting", "opening"] {
        review.click(header);
        review.advance(90);
        assert_smooth(
            &mut review,
            &format!("a file turned back while {what}"),
            Start::Fast,
            click(header),
            top("file-header:tests/it.rs"),
        );
        // Settle it the other way for the next round.
        review.click(header);
        review.finish_animations();
    }
}

#[test]
fn files_at_a_noise_level() {
    let repo = noisy_repo();
    let mut review = open(&repo);
    let toggle = |r: &mut Review| r.keys("secondary-shift-h");
    assert_smooth_both_ways(
        &mut review,
        "a level opening files",
        Start::Slow,
        toggle,
        toggle,
        top("file-header:src/lib.rs"),
    );
}

#[test]
fn lines_folding_at_a_noise_level() {
    let repo = noisy_repo();
    let mut review = open(&repo);
    // src/lib.rs stays open and folds its imports; the file under it feels every row above.
    let below = top("file-header:tests/it.rs");
    let toggle = |r: &mut Review| r.keys("secondary-shift-h");
    assert_smooth_both_ways(
        &mut review,
        "a level unfolding lines",
        Start::Slow,
        toggle,
        toggle,
        &below,
    );
    review.keys("secondary-shift-h");
    review.advance(90);
    assert_smooth(
        &mut review,
        "a level turned back",
        Start::Fast,
        toggle,
        &below,
    );
    assert!(
        review.bounds("fold:src/lib.rs:0:0").is_some(),
        "it ends folded"
    );
}

#[test]
fn lines_folding_with_no_file_opening_or_shutting() {
    let repo = TestRepo::new();
    repo.write("a.rs", "use std::fmt;\n\nfn a() -> u32 {\n    1\n}\n")
        .write("b.rs", "fn b() -> u32 {\n    1\n}\n");
    repo.commit("base");
    repo.branch("feature")
        .write("a.rs", "use std::collections::HashMap;\nuse std::fmt;\nuse std::io;\nuse std::sync::Arc;\n\nfn a() -> u32 {\n    2\n}\n")
        .write("b.rs", "fn b() -> u32 {\n    2\n}\n");
    repo.commit("two");
    let mut review = open(&repo);
    let toggle = |r: &mut Review| r.keys("secondary-shift-h");
    assert_smooth_both_ways(
        &mut review,
        "a level unfolding lines only",
        Start::Slow,
        toggle,
        toggle,
        top("file-header:b.rs"),
    );
}

#[test]
fn stepping_through_noise_levels_quickly() {
    let repo = noisy_repo();
    let mut review = open(&repo);
    review.keys("secondary-shift-h");
    review.finish_animations();
    review.click("noise-level");
    let below = top("file-header:tests/it.rs");
    // Each level arrives before the last one has settled.
    review.keys("right");
    review.advance(50);
    review.keys("right");
    review.advance(50);
    assert_smooth(
        &mut review,
        "the next level coming early",
        Start::Fast,
        |r| r.keys("right"),
        &below,
    );
}

#[test]
fn a_fold_opened() {
    let repo = noisy_repo();
    let mut review = open(&repo);
    let lines = review.diff_lines("src/lib.rs").len();
    assert_smooth(
        &mut review,
        "opening a fold",
        Start::Slow,
        click("fold:src/lib.rs:0:0"),
        top("file-header:tests/it.rs"),
    );
    assert!(
        review.bounds("fold:src/lib.rs:0:0").is_none(),
        "the fold is gone"
    );
    assert!(
        review.diff_lines("src/lib.rs").len() > lines,
        "its lines are there"
    );
}

/// A change with 26 unchanged lines above and below it, and a file under it.
fn gaps_repo() -> TestRepo {
    let repo = TestRepo::new();
    let body = |changed: &str| {
        (1..=59)
            .map(|i| {
                if i == 30 {
                    format!("{changed}\n")
                } else {
                    format!("line {i}\n")
                }
            })
            .collect::<String>()
    };
    repo.write("a.txt", &body("old")).write("b.txt", "b\n");
    repo.commit("base");
    repo.branch("feature")
        .write("a.txt", &body("new"))
        .write("b.txt", "changed\n");
    repo.commit("change");
    repo
}

#[test]
fn unchanged_lines_opened() {
    let repo = gaps_repo();
    let below = top("file-header:b.txt");
    for (what, gap) in [
        ("lines above the change", "gap-up:a.txt:0"),
        ("lines below the change", "gap-down:a.txt:1"),
        ("a whole gap", "gap-all:a.txt:0"),
    ] {
        let mut review = open(&repo);
        assert_smooth(&mut review, what, Start::Slow, click(gap), &below);
    }
    // The rest of a gap, asked for before the first lines have settled.
    let mut review = open(&repo);
    review.click("gap-down:a.txt:1");
    review.advance(90);
    assert_smooth(
        &mut review,
        "a gap opened twice",
        Start::Fast,
        click("gap-all:a.txt:1"),
        &below,
    );
}

/// Opened lines stay with the code they continue: those above a change move along with it, those
/// below stay put under it.
#[test]
fn unchanged_lines_stay_next_to_their_code() {
    let repo = gaps_repo();
    // The change is on line 30, with lines 27 to 33 around it.
    for (gap, near, code) in [
        ("gap-up:a.txt:0", 26, 27),
        ("gap-all:a.txt:0", 26, 27),
        ("gap-down:a.txt:1", 34, 33),
    ] {
        let mut review = open(&repo);
        review.click(gap);
        let line = |r: &mut Review, n| {
            let row = r.line_row("a.txt", n);
            f32::from(r.bounds(&format!("add-comment:{row}")).unwrap().center().y)
        };
        let mut apart = vec![];
        for _ in 0..25 {
            review.advance(10);
            apart.push(line(&mut review, code) - line(&mut review, near));
        }
        let want = 20. * (code as f32 - near as f32);
        assert!(
            apart.iter().all(|a| (a - want).abs() <= 1.),
            "{gap}: line {near} stays next to line {code}: {apart:?}"
        );
    }
}

/// A few hidden lines between code: they take the place of the row that stood for them and stay
/// there; only the code below moves.
#[test]
fn hidden_lines_between_code_open_in_place() {
    let repo = TestRepo::new();
    let body = |x: &str| {
        (1..=30)
            .map(|i| {
                if i == 10 || i == 20 {
                    format!("{x}\n")
                } else {
                    format!("line {i}\n")
                }
            })
            .collect::<String>()
    };
    repo.write("a.txt", &body("old"))
        .write("b.rs", "use std::fmt;\n\nfn b() -> u32 {\n    1\n}\n");
    repo.commit("base");
    repo.branch("feature")
        .write("a.txt", &body("new"))
        .write("b.rs", "const TOP: u32 = 1;\nuse std::collections::HashMap;\nuse std::fmt;\nuse std::io;\nuse std::sync::Arc;\n\nfn b() -> u32 {\n    2\n}\n");
    repo.commit("change");
    for (hidden, path, first, after) in [
        ("gap-all:a.txt:1", "a.txt", 14, 17),
        ("fold:b.rs:0:1", "b.rs", 2, 6),
    ] {
        let mut review = open(&repo);
        let line = |r: &mut Review, n| {
            let row = r.line_row(path, n);
            f32::from(r.bounds(&format!("add-comment:{row}")).unwrap().center().y)
        };
        let above = line(&mut review, first - 1);
        let (from, to) = assert_smooth(&mut review, hidden, Start::Slow, click(hidden), |r| {
            Some(line(r, after))
        });
        assert_eq!(
            to - from,
            (after - first) as f32 * 20. - 24.,
            "the code below makes room for the lines, less the row they replace"
        );
        drop(review);

        let mut review = open(&repo);
        review.click(hidden);
        for _ in 0..25 {
            assert!(
                (line(&mut review, first) - above - 20.).abs() <= 1.,
                "{hidden}: line {first} is in place from the start"
            );
            review.advance(10);
        }
        assert!(
            review.bounds(hidden).is_none(),
            "nothing is left between continuous code"
        );
    }
}

#[test]
fn a_group_of_threads() {
    let repo = gaps_repo();
    let mut review = open(&repo);
    review.click("gap-all:a.txt:0");
    review.finish_animations();
    let row = review.line_row("a.txt", 5);
    review.click(&format!("add-comment:{row}"));
    review.finish_animations();
    review.type_text("Why?");
    review.click("comment-now");
    // Opened anew, that line is out of sight and its thread is in a group.
    let mut review = review.reopen(&repo, "main", "feature");
    review.animate();
    let group = "thread-group:unplaced:a.txt";
    assert_smooth_both_ways(
        &mut review,
        "a group of threads",
        Start::Slow,
        click(group),
        click(group),
        top("file-header:b.txt"),
    );
    review.click(group);
    review.advance(90);
    assert_smooth(
        &mut review,
        "a group turned back",
        Start::Fast,
        click(group),
        top("file-header:b.txt"),
    );
}

#[test]
fn noise_files_in_the_sidebar() {
    let repo = noisy_repo();
    let mut review = open(&repo);
    let toggle = |r: &mut Review| r.keys("secondary-shift-h");
    assert_smooth_both_ways(
        &mut review,
        "files returning to the sidebar",
        Start::Slow,
        toggle,
        toggle,
        top("sidebar-changed:src/lib.rs"),
    );
}

#[test]
fn a_resolved_thread() {
    let repo = feature_repo();
    let mut review = open(&repo);
    let id = thread(&mut review, 6);
    review.click(&format!("resolve:{id}"));
    review.finish_animations();
    let bar = format!("thread-toggle:{id}");
    let below = top("file-header:src/new.rs");
    assert_smooth_both_ways(
        &mut review,
        "opening a resolved thread",
        Start::Slow,
        click(&bar),
        click(&bar),
        &below,
    );

    review.click(&bar);
    review.advance(90);
    assert_smooth(
        &mut review,
        "a thread turned back while opening",
        Start::Fast,
        click(&bar),
        &below,
    );
    review.click(&bar);
    review.finish_animations();
    review.click(&bar);
    review.advance(90);
    assert_smooth(
        &mut review,
        "a thread turned back while shutting",
        Start::Fast,
        click(&bar),
        &below,
    );
}

#[test]
fn the_comment_box_under_a_line() {
    let repo = feature_repo();
    let mut review = open(&repo);
    let add = format!("add-comment:{}", review.line_row("src/lib.rs", 6));
    assert_smooth_both_ways(
        &mut review,
        "commenting on a line",
        Start::Slow,
        click(&add),
        click("comment-cancel"),
        top("file-header:src/new.rs"),
    );
}

#[test]
fn the_comment_box_in_a_thread() {
    let repo = feature_repo();
    let mut review = open(&repo);
    let id = thread(&mut review, 6);
    for what in ["reply", "edit"] {
        assert_smooth_both_ways(
            &mut review,
            what,
            Start::Slow,
            click(&format!("{what}:{id}")),
            click("comment-cancel"),
            top("file-header:src/new.rs"),
        );
    }
}

#[test]
fn the_general_comment_box() {
    let repo = feature_repo();
    let mut review = open(&repo);
    // Alone, and then above other general comments.
    for comments in 0..3 {
        assert_eq!(review.read(|a| a.discussions().len()), comments);
        let what = format!("a general comment above {comments}");
        assert_smooth_both_ways(
            &mut review,
            &what,
            Start::Slow,
            click("general-comment"),
            click("comment-cancel"),
            top("file-header:old.txt"),
        );
        review.click("general-comment");
        review.finish_animations();
        review.type_text("Hello");
        review.click("comment-now");
        review.finish_animations();
    }
}

#[test]
fn a_switch() {
    let repo = feature_repo();
    let mut review = open(&repo);
    review.keys("secondary-shift-f");
    assert_smooth_both_ways(
        &mut review,
        "a switch",
        Start::Fast,
        click("s-mr"),
        click("s-repo"),
        left("switch-block:scope"),
    );
}

#[test]
fn the_noise_slider() {
    let repo = noisy_repo();
    let mut review = open(&repo);
    review.click("noise-level");
    // Pressed, the knob goes straight to the pointer; by key or reset it glides.
    assert_smooth(
        &mut review,
        "the noise slider by key",
        Start::Fast,
        |r| r.keys("left left"),
        left("noise-knob"),
    );
    assert_smooth(
        &mut review,
        "the noise slider reset",
        Start::Fast,
        click("noise-reset"),
        left("noise-knob"),
    );
}

#[test]
fn a_swipe_let_go() {
    let repo = feature_repo();
    let mut review = open(&repo);
    let abs = repo.path().join("src/lib.rs");
    for line in [2, 9] {
        let (app, abs) = (review.app.clone(), abs.clone());
        review.cx.update(|window, cx| {
            app.update(cx, |a, cx| {
                a.open_file(abs, Some(line), None, false, None, None, window, cx)
            })
        });
        review.settle();
    }
    let event = |phase, dx: f32| ScrollEvent {
        position: point(px(700.), px(400.)),
        delta: ScrollDelta::Pixels(point(px(dx), px(0.))),
        touch_phase: phase,
        ..Default::default()
    };
    // A short swipe springs back; a long one goes through.
    for (what, moves) in [("a swipe springing back", 3), ("a swipe going through", 10)] {
        review.cx.simulate_event(event(TouchPhase::Started, 0.));
        for _ in 0..moves {
            review.cx.simulate_event(event(TouchPhase::Moved, 40.));
        }
        review.settle();
        let let_go = |r: &mut Review| {
            r.cx.simulate_event(event(TouchPhase::Ended, 0.));
            r.settle();
        };
        assert_smooth(
            &mut review,
            what,
            Start::Fast,
            let_go,
            left("swipe-current"),
        );
        review.finish_animations();
    }
}
