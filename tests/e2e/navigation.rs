use crate::harness::{Review, TestRepo};
use crate::{feature_repo, long_files_repo};
use bikeshedder::ui::code_view::{Row, ViewKind};

fn top_row(review: &Review) -> usize {
    review.read_view(|v| v.scroll_top().item_ix)
}

#[test]
fn next_and_previous_file_keys_move_between_files() {
    let repo = long_files_repo();
    let mut review = Review::open(&repo, "main", "feature");
    assert_eq!(top_row(&review), 0);

    review.keys("alt-down");
    assert_eq!(top_row(&review), review.header_row("a.txt"));
    review.keys("alt-down");
    assert_eq!(top_row(&review), review.header_row("b.txt"));
    review.keys("alt-down");
    assert_eq!(top_row(&review), review.header_row("c.txt"));
    review.keys("alt-up");
    assert_eq!(top_row(&review), review.header_row("b.txt"));
}

#[test]
fn clicking_a_changed_file_in_the_sidebar_scrolls_to_it() {
    let repo = long_files_repo();
    let mut review = Review::open(&repo, "main", "feature");

    review.click("sidebar-changed:c.txt");
    assert_eq!(top_row(&review), review.header_row("c.txt"));
    review.click("sidebar-changed:a.txt");
    assert_eq!(top_row(&review), review.header_row("a.txt"));
}

#[test]
fn sidebar_rows_span_the_whole_sidebar() {
    let repo = long_files_repo();
    let mut review = Review::open(&repo, "main", "feature");

    // Short names must not shrink the clickable row to the text.
    let row = review
        .bounds("sidebar-changed:a.txt")
        .expect("row is drawn");
    assert!(
        row.size.width > gpui::px(250.),
        "row is only {:?} wide",
        row.size.width
    );
}

#[test]
fn sidebar_names_come_first_and_line_up_with_their_folder_after() {
    let repo = TestRepo::new();
    repo.write("README.md", "# Demo\n");
    repo.commit("base");
    let path = "crates/a-rather-long-crate-name/src/deeply/nested/module/handlers/transaction_monitoring.rs";
    repo.branch("feature")
        .write(path, "fn main() {}\n")
        .write("README.md", "# Demo, changed\n");
    repo.commit("add a deeply nested file");
    let mut review = Review::open(&repo, "main", "feature");
    assert_eq!(
        review.changed_files(),
        vec!["README.md".to_string(), path.to_string()]
    );

    let row = review
        .bounds(&format!("sidebar-changed:{path}"))
        .expect("row is drawn");
    let name = review
        .bounds(&format!("sidebar-name:{path}"))
        .expect("name is drawn");
    assert!(
        name.right() <= row.right(),
        "file name runs past the row: {name:?} in {row:?}"
    );
    assert!(
        name.size.width > gpui::px(100.),
        "file name is squeezed: {:?}",
        name.size.width
    );
    let short = review
        .bounds("sidebar-name:README.md")
        .expect("README.md is drawn");
    assert_eq!(
        name.left(),
        short.left(),
        "names start at the same place whatever their folder"
    );
}

#[test]
fn dragging_the_sidebar_edge_resizes_it_and_remembers_the_width() {
    let repo = long_files_repo();
    let mut review = Review::open(&repo, "main", "feature");
    let before = review.read(|app| app.sidebar_width);

    review.drag("sidebar-resize", gpui::px(120.));
    let after = review.read(|app| app.sidebar_width);
    assert!(
        (after - before - gpui::px(120.)).abs() < gpui::px(4.),
        "{before:?} -> {after:?}"
    );
    let row = review
        .bounds("sidebar-changed:a.txt")
        .expect("row is drawn");
    assert!(row.size.width > before, "rows follow the new width");
    assert_eq!(
        bikeshedder::store::Store::load().sidebar_width,
        Some(f32::from(after))
    );
}

#[test]
fn file_finder_opens_a_file_in_the_current_tab_and_back_returns() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");

    review.keys("secondary-p");
    assert!(
        review.read(|app| app.picker().is_some()),
        "cmd-p opens the file finder"
    );
    review.type_text("new.rs");
    review.wait_until("file finder results", |r| {
        let picker = r.read(|app| app.picker().cloned()).unwrap();
        r.cx.read(|cx| picker.read(cx).entries())
            .first()
            .map(String::as_str)
            == Some("src/new.rs")
    });
    review.keys("enter");

    assert!(
        review.read(|app| app.picker().is_none()),
        "enter closes the finder"
    );
    assert!(
        review.read_view(|v| matches!(&v.kind, ViewKind::File(p) if p.ends_with("src/new.rs"))),
        "enter opens src/new.rs"
    );
    assert_eq!(
        review.read(|app| app.tabs.len()),
        1,
        "opens in the current tab"
    );

    review.keys("secondary-[");
    assert!(
        review.read_view(|v| matches!(v.kind, ViewKind::Changes)),
        "cmd-[ goes back to the changes"
    );
    review.keys("secondary-]");
    assert!(
        review.read_view(|v| matches!(v.kind, ViewKind::File(_))),
        "cmd-] goes forward again"
    );

    review.keys("ctrl--");
    assert!(
        review.read_view(|v| matches!(v.kind, ViewKind::Changes)),
        "ctrl-- goes back too"
    );
    // How Linux reports Ctrl+Shift+-.
    review.keys("ctrl-_");
    assert!(
        review.read_view(|v| matches!(v.kind, ViewKind::File(_))),
        "ctrl-shift-- goes forward"
    );

    let pairs = if cfg!(target_os = "macos") {
        vec![("cmd-left", "cmd-right")]
    } else {
        vec![("alt-left", "alt-right"), ("ctrl-alt--", "ctrl-_")]
    };
    for (back, forward) in pairs {
        review.keys(back);
        assert!(
            review.read_view(|v| matches!(v.kind, ViewKind::Changes)),
            "{back} goes back"
        );
        review.keys(forward);
        assert!(
            review.read_view(|v| matches!(v.kind, ViewKind::File(_))),
            "{forward} goes forward"
        );
    }

    // In a text field they move the cursor.
    review.keys("secondary-f");
    review.type_text("true");
    review.keys("secondary-left");
    assert!(
        review.read_view(|v| matches!(v.kind, ViewKind::File(_))),
        "stays while typing"
    );
}

#[test]
fn the_window_buttons_show_where_the_desktop_leaves_them_to_the_app() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");
    let window = review.cx.update(|window, _| window.window_handle());
    let decorate = |r: &mut Review, decorations| {
        r.cx.simulate_window_decorations_change(window, decorations);
        r.settle();
    };
    decorate(&mut review, gpui::Decorations::Server);
    assert_eq!(
        review.bounds("window-close").is_some(),
        cfg!(windows),
        "other desktops draw their own"
    );

    decorate(
        &mut review,
        gpui::Decorations::Client {
            tiling: gpui::Tiling::default(),
        },
    );
    let (close, finish) = (
        review.bounds("window-close").unwrap(),
        review.bounds("finish").unwrap(),
    );
    assert!(
        review.bounds("window-minimize").is_some() && review.bounds("window-maximize").is_some()
    );
    assert!(close.left() > finish.right(), "they end the header");
}

#[test]
fn sidebar_and_panel_toggle_with_their_shortcuts() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");
    assert!(review.read(|app| app.sidebar_open));
    assert!(review.bounds("sidebar-changed:src/new.rs").is_some());

    review.keys("secondary-b");
    assert!(!review.read(|app| app.sidebar_open));
    assert!(
        review.bounds("sidebar-changed:src/new.rs").is_none(),
        "sidebar is no longer drawn"
    );
    review.keys("secondary-b");
    assert!(review.read(|app| app.sidebar_open));

    assert!(!review.read(|app| app.panel_open));
    review.keys("secondary-j");
    assert!(review.read(|app| app.panel_open));
}

#[test]
fn shortcuts_work_after_the_input_with_the_focus_closes() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");

    review.keys("secondary-shift-f");
    review.keys("secondary-j");
    assert!(
        !review.read(|app| app.panel_open),
        "cmd-j closes the search panel"
    );
    review.keys("secondary-b");
    assert!(
        !review.read(|app| app.sidebar_open),
        "cmd-b works after the search panel closed"
    );

    review.keys("secondary-f");
    review.keys("escape");
    assert_eq!(
        review.read_view(|v| v.find_matches()),
        None,
        "escape closes the find bar"
    );
    review.keys("secondary-b");
    assert!(
        review.read(|app| app.sidebar_open),
        "cmd-b works after the find bar closed"
    );
}

#[test]
fn hovering_the_author_shows_their_card() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");
    assert!(
        review.bounds("author").is_some(),
        "the header shows the author"
    );
    assert!(
        review.bounds("author-card").is_none(),
        "the card waits for a hover"
    );
    review.hover("author", 500);
    assert!(
        review.bounds("author-card").is_some(),
        "hovering the author opens their card"
    );
}

#[test]
fn dragging_the_panel_edge_resizes_it_and_remembers_the_height() {
    let repo = long_files_repo();
    let mut review = Review::open(&repo, "main", "feature");
    review.keys("secondary-j");
    assert!(review.read(|app| app.panel_open), "cmd-j opens the panel");
    let before = review.read(|app| app.panel_height);

    review.drag_by("panel-resize", gpui::px(0.), gpui::px(-80.));
    let after = review.read(|app| app.panel_height);
    assert!(
        (after - before - gpui::px(80.)).abs() < gpui::px(4.),
        "dragging up grows it: {before:?} -> {after:?}"
    );
    assert_eq!(
        bikeshedder::store::Store::load().panel_height,
        Some(f32::from(after))
    );
}

#[test]
fn open_file_and_show_in_changes_navigate_without_crashing() {
    use bikeshedder::ui::app::LocKind;
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");

    review.click("open-file:src/new.rs");
    let at = review.read(|app| app.current_loc().kind.clone());
    assert!(
        matches!(&at, LocKind::File(p) if p.ends_with("src/new.rs")),
        "Open file opens it: {:?}",
        matches!(at, LocKind::Changes)
    );

    review.click("show-in-changes");
    assert!(
        matches!(
            review.read(|app| app.current_loc().kind.clone()),
            LocKind::Changes
        ),
        "Show in Changes goes back"
    );
}

#[test]
fn search_results_span_the_whole_panel() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");
    review.keys("secondary-shift-f");
    review.type_text("NEW");
    review.wait_until("search results", |r| r.bounds("panel-row:1").is_some());

    let panel = review
        .bounds("panel-resize")
        .expect("the panel is open")
        .size
        .width;
    for row in ["panel-row:0", "panel-row:1"] {
        let w = review.bounds(row).unwrap().size.width;
        assert!(
            w > panel - gpui::px(20.),
            "{row} is {w:?} wide, the panel {panel:?}"
        );
    }
}

/// A 100-line file with line 60 changed: 56 unchanged lines above the hunk, 37 below.
fn one_change_in_a_long_file() -> TestRepo {
    let repo = TestRepo::new();
    let lines = |changed: bool| {
        (1..=100)
            .map(|n| {
                if changed && n == 60 {
                    "changed\n".to_string()
                } else {
                    format!("line {n}\n")
                }
            })
            .collect::<String>()
    };
    repo.write("big.txt", &lines(false));
    repo.commit("base");
    repo.branch("feature").write("big.txt", &lines(true));
    repo.commit("change line 60");
    repo
}

fn shown_lines(review: &Review) -> Vec<u32> {
    review.read_view(|v| {
        v.rows
            .iter()
            .filter_map(|r| if let Row::Line(l) = r { l.new } else { None })
            .collect()
    })
}

#[test]
fn long_gaps_open_twenty_lines_at_a_time_from_either_side() {
    let repo = one_change_in_a_long_file();
    let mut review = Review::open(&repo, "main", "feature");
    assert_eq!(
        shown_lines(&review),
        (57..=63).collect::<Vec<_>>(),
        "the hunk and its context"
    );
    assert!(
        review.bounds("gap-down:big.txt:0").is_none(),
        "nothing above the first gap to open from"
    );

    review.click("gap-up:big.txt:0");
    assert_eq!(
        shown_lines(&review),
        (37..=63).collect::<Vec<_>>(),
        "20 lines above the hunk"
    );

    review.click("gap-down:big.txt:1");
    assert_eq!(
        shown_lines(&review),
        (37..=83).collect::<Vec<_>>(),
        "20 lines below it"
    );
    assert!(
        review.bounds("gap-up:big.txt:1").is_none(),
        "nothing below the last gap"
    );

    // The last gap is below the window by now: bring its row to the top.
    let ix = review.read_view(|v| {
        v.rows
            .iter()
            .rposition(|r| matches!(r, Row::Gap { .. }))
            .unwrap()
    });
    let view = review.view();
    review.cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.scroll_to_offset(gpui::ListOffset {
                item_ix: ix,
                offset_in_item: gpui::px(0.),
            });
            cx.notify();
        })
    });
    review.settle();
    review.click("gap-all:big.txt:1");
    let view = review.view();
    review.cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.scroll_to_offset(gpui::ListOffset::default());
            cx.notify();
        })
    });
    review.settle();
    review.click("gap-all:big.txt:0");
    assert_eq!(
        shown_lines(&review),
        (1..=100).collect::<Vec<_>>(),
        "everything"
    );
}

/// A two-finger trackpad gesture of (`dx`, `dy`) pixels in steps, then a little momentum,
/// as macOS reports it.
fn gesture(review: &mut Review, dx: f32, dy: f32) {
    gesture_at(review, gpui::point(gpui::px(700.), gpui::px(400.)), dx, dy);
}

fn gesture_at(review: &mut Review, at: gpui::Point<gpui::Pixels>, dx: f32, dy: f32) {
    use gpui::{ScrollDelta, ScrollEvent, TouchPhase, point, px};
    let event = |phase, dx: f32, dy: f32| ScrollEvent {
        position: at,
        delta: ScrollDelta::Pixels(point(px(dx), px(dy))),
        touch_phase: phase,
        ..Default::default()
    };
    review.cx.simulate_event(event(TouchPhase::Started, 0., 0.));
    for _ in 0..10 {
        review
            .cx
            .simulate_event(event(TouchPhase::Moved, dx / 10., dy / 10.));
    }
    review.cx.simulate_event(event(TouchPhase::Ended, 0., 0.));
    for _ in 0..5 {
        review
            .cx
            .simulate_event(event(TouchPhase::Moved, dx / 20., dy / 20.));
    }
    // Let the page finish sliding (or spring back).
    review.advance(300);
}

fn swipe(review: &mut Review, dx: f32) {
    gesture(review, dx, 0.);
}

#[test]
fn a_sideways_swipe_does_not_scroll_the_text() {
    let repo = long_files_repo();
    let mut review = Review::open(&repo, "main", "feature");
    let top = |r: &Review| r.read_view(|v| v.scroll_top());

    // Sideways with a little vertical drift, as real fingers move: nothing scrolls.
    let before = top(&review);
    gesture(&mut review, 300., -40.);
    assert_eq!(
        top(&review),
        before,
        "the drift and its momentum don't scroll the text"
    );

    // An ordinary vertical scroll still does.
    gesture(&mut review, 5., -300.);
    assert_ne!(top(&review), before, "vertical scrolling works");
}

#[test]
fn swiping_sideways_goes_back_and_forward() {
    use bikeshedder::ui::app::LocKind;
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");
    let at_file = |r: &Review| {
        matches!(
            r.read(|app| app.current_loc().kind.clone()),
            LocKind::File(_)
        )
    };
    review.click("open-file:src/new.rs");
    assert!(at_file(&review));

    swipe(&mut review, 60.);
    assert!(at_file(&review), "a short swipe does nothing");
    swipe(&mut review, 300.);
    assert!(!at_file(&review), "fingers moving right go back");
    swipe(&mut review, -300.);
    assert!(at_file(&review), "fingers moving left go forward");
}

#[test]
fn mid_swipe_the_page_follows_the_fingers_and_springs_back() {
    use bikeshedder::ui::app::LocKind;
    use gpui::{ScrollDelta, ScrollEvent, TouchPhase, point, px};
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");
    review.click("open-file:src/new.rs");
    let event = |phase, dx: f32| ScrollEvent {
        position: point(px(700.), px(400.)),
        delta: ScrollDelta::Pixels(point(px(dx), px(0.))),
        touch_phase: phase,
        ..Default::default()
    };

    review.cx.simulate_event(event(TouchPhase::Started, 0.));
    for _ in 0..10 {
        review.cx.simulate_event(event(TouchPhase::Moved, 15.));
    }
    review.settle();
    let page = review.bounds("swipe-current").expect("the page is sliding");
    let target = review
        .bounds("swipe-target")
        .expect("the page it goes back to shows beside it");
    assert!(
        target.left() < page.left() && target.right() > page.left(),
        "the previous page is underneath, showing to the left: {target:?} {page:?}"
    );

    // Released before a quarter of the way: it springs back and stays.
    review.cx.simulate_event(event(TouchPhase::Ended, 0.));
    review.advance(300);
    assert!(review.bounds("swipe-current").is_none(), "settled");
    assert!(
        matches!(
            review.read(|app| app.current_loc().kind.clone()),
            LocKind::File(_)
        ),
        "still on the file"
    );
}

#[test]
fn swiping_between_two_places_in_one_file_slides_like_any_other_page() {
    use gpui::{ScrollDelta, ScrollEvent, TouchPhase, point, px};
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");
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
    let line = |r: &Review| r.read(|app| app.current_loc().line);
    assert_eq!(line(&review), Some(9));

    let event = |phase, dx: f32| ScrollEvent {
        position: point(px(700.), px(400.)),
        delta: ScrollDelta::Pixels(point(px(dx), px(0.))),
        touch_phase: phase,
        ..Default::default()
    };
    review.cx.simulate_event(event(TouchPhase::Started, 0.));
    for _ in 0..10 {
        review.cx.simulate_event(event(TouchPhase::Moved, 40.));
    }
    review.settle();
    // Each history step is a page of its own, so the other place in the file slides in.
    let page = review.bounds("swipe-current").expect("the page slides");
    let target = review
        .bounds("swipe-target")
        .expect("the earlier place in the file shows beside it");
    assert!(
        target.left() < page.left() && target.right() > page.left(),
        "{target:?} {page:?}"
    );

    review.cx.simulate_event(event(TouchPhase::Ended, 0.));
    review.advance(300);
    assert_eq!(
        line(&review),
        Some(2),
        "letting go went back to the other place in the file"
    );
    assert!(review.bounds("swipe-current").is_none(), "settled");
}
