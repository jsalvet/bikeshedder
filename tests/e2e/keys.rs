use crate::harness::Review;
use crate::{feature_repo, long_files_repo};
use bikeshedder::ui::{FindUsages, GoToDefinition, SearchRepo, keys};
use gpui_component::WindowExt as _;

fn label(review: &Review, action: &dyn gpui::Action) -> Option<String> {
    review.cx.read(|cx| keys::label(action, cx))
}

fn notifications(review: &mut Review) -> usize {
    review
        .cx
        .update(|window, cx| window.notifications(cx).len())
}

#[test]
fn the_jetbrains_layout_moves_the_shortcuts_and_their_labels() {
    let repo = feature_repo();
    let mut review = Review::open_with_keys(&repo, "main", "feature", "layout = 'jetbrains'");
    let (sidebar, files, definition) = if cfg!(target_os = "macos") {
        ("cmd-1", "cmd-shift-o", "⌘B")
    } else {
        ("alt-1", "ctrl-shift-n", "Ctrl+B")
    };

    review.keys("secondary-b");
    assert!(
        review.read(|app| app.sidebar_open),
        "it goes to the definition there"
    );
    review.keys(sidebar);
    assert!(!review.read(|app| app.sidebar_open));
    review.keys("secondary-p");
    assert!(review.read(|app| app.picker().is_none()));
    review.keys(files);
    assert!(review.read(|app| app.picker().is_some()));
    assert_eq!(label(&review, &GoToDefinition).as_deref(), Some(definition));
    assert_eq!(notifications(&mut review), 0);
}

#[test]
fn the_jetbrains_layout_compares_the_next_file_with_its_keys() {
    let repo = long_files_repo();
    let mut review = Review::open_with_keys(&repo, "main", "feature", "layout = 'jetbrains'");
    let (next, previous) = if cfg!(target_os = "macos") {
        ("ctrl-shift-right", "ctrl-shift-left")
    } else {
        ("alt-shift-right", "alt-shift-left")
    };
    review.keys(next);
    review.keys(next);
    assert_eq!(scrolled(&review).0, review.header_row("b.txt"));
    review.keys(previous);
    assert_eq!(scrolled(&review).0, review.header_row("a.txt"));
}

#[test]
fn own_shortcuts_can_be_plain_keys_and_sequences() {
    let repo = feature_repo();
    let mut review = Review::open_with_keys(
        &repo,
        "main",
        "feature",
        "[keys]\ntoggle-sidebar = 'g s'\ntoggle-panel = 'p'\nfind-usages = []\ngo-to-file = 'o'",
    );

    review.keys("secondary-b");
    assert!(
        review.read(|app| app.sidebar_open),
        "the layout's key no longer toggles it"
    );
    review.keys("g s");
    assert!(!review.read(|app| app.sidebar_open));
    assert_eq!(label(&review, &FindUsages), None);

    // In a text field they type.
    review.keys("o");
    assert!(review.read(|app| app.picker().is_some()));
    review.keys("p g s");
    assert!(!review.read(|app| app.panel_open || app.sidebar_open));
    let typed = review.read(|app| app.picker().cloned()).unwrap();
    assert_eq!(review.cx.read(|cx| typed.read(cx).query(cx)), "pgs");
    review.keys("escape");
    review.keys("p");
    assert!(
        review.read(|app| app.panel_open),
        "and work again once it closed"
    );
}

#[test]
fn a_mistake_in_the_file_is_shown_and_the_rest_works() {
    let repo = feature_repo();
    let mut review = Review::open_with_keys(
        &repo,
        "main",
        "feature",
        "[keys]\nsearch = 'cmd-nope'\ntoggle-sidebar = 'f9'",
    );
    assert_eq!(notifications(&mut review), 1);
    review.keys("f9");
    assert!(!review.read(|app| app.sidebar_open));
    assert!(
        label(&review, &SearchRepo).is_some(),
        "search keeps the layout's key"
    );
}

fn file(review: &Review) -> String {
    review.config("keys.toml")
}

fn open_shortcuts(review: &mut Review) {
    review.click("open-settings");
    review.click("section-keyboard");
}

/// Scroll the settings until `selector` is on screen, then click it.
fn click_setting(review: &mut Review, selector: &str) {
    for _ in 0..40 {
        let section = review.bounds("settings-section").unwrap();
        let shown = review
            .bounds(selector)
            .is_some_and(|b| b.top() >= section.top() && b.bottom() <= section.bottom());
        if shown {
            break;
        }
        review.scroll_over("settings-section", 60.);
    }
    review.click(selector);
}

/// Press `keys` as the new shortcut and wait for the recording to end.
fn record(review: &mut Review, button: &str, keys: &str) {
    click_setting(review, button);
    assert!(review.bounds("key-recorder").is_some());
    review.keys(keys);
    review.advance(1100);
    assert!(
        review.bounds("key-recorder").is_none(),
        "the recording ended"
    );
}

#[test]
fn settings_change_shortcuts_at_once_and_save_them() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");
    review.keys("secondary-,");
    assert!(review.bounds("settings").is_some());
    review.click("section-keyboard");

    // While recording, keys don't run what they are for.
    record(&mut review, "key:find-usages:0", "secondary-b");
    assert!(review.read(|app| app.sidebar_open));
    assert!(
        review.bounds("settings-note").is_some(),
        "it says what the keys did before"
    );
    assert!(
        review.bounds("key:toggle-sidebar:0").is_none(),
        "the sidebar lost them"
    );
    record(&mut review, "key-add:toggle-sidebar", "g s");
    assert_eq!(
        file(&review),
        format!(
            "[keys]\nfind-usages = \"{}-b\"\ntoggle-sidebar = \"g s\"\n",
            if cfg!(target_os = "macos") {
                "cmd"
            } else {
                "ctrl"
            }
        )
    );

    review.keys("g s");
    assert!(
        review.read(|app| app.sidebar_open),
        "plain keys wait for the settings to close"
    );
    review.keys("escape");
    assert!(review.bounds("settings").is_none());
    review.keys("g s");
    assert!(!review.read(|app| app.sidebar_open));

    let mut review = review.reopen(&repo, "main", "feature");
    review.keys("g s");
    assert!(
        !review.read(|app| app.sidebar_open),
        "they are still there the next time"
    );

    open_shortcuts(&mut review);
    click_setting(&mut review, "key-reset:find-usages");
    click_setting(&mut review, "key-reset:toggle-sidebar");
    assert_eq!(file(&review), "[keys]\n");
    review.click("settings-done");
    review.keys("secondary-b");
    assert!(review.read(|app| app.sidebar_open));
}

#[test]
fn settings_switch_the_layout_and_remove_shortcuts() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");
    open_shortcuts(&mut review);
    review.click("layout-jetbrains");
    assert_eq!(file(&review), "layout = \"jetbrains\"\n");
    let jetbrains = if cfg!(target_os = "macos") {
        "⌘B"
    } else {
        "Ctrl+B"
    };
    assert_eq!(label(&review, &GoToDefinition).as_deref(), Some(jetbrains));

    review.hover("key:go-to-definition:0", 10);
    review.click("key-remove:go-to-definition:0");
    assert_eq!(label(&review, &GoToDefinition), None);
    assert!(review.bounds("key-recorder").is_none());

    // Esc ends a recording, not the settings.
    review.click("key-add:go-to-definition");
    review.keys("escape");
    assert!(review.bounds("key-recorder").is_none() && review.bounds("settings").is_some());
    assert_eq!(label(&review, &GoToDefinition), None);

    // Text fields still have their own keys after the changes.
    review.click("settings-done");
    review.keys("secondary-f");
    review.type_text("one two");
    review.keys("secondary-a backspace");
    review.type_text("three");
    assert!(review.read_view(|v| v.find_matches()).is_some());
}

#[test]
fn settings_leave_a_broken_file_alone() {
    let repo = feature_repo();
    let mut review = Review::open_with_keys(&repo, "main", "feature", "[keys\nfind = 'f3'");
    open_shortcuts(&mut review);
    review.click("layout-jetbrains");
    assert_eq!(file(&review), "[keys\nfind = 'f3'");
    assert!(review.bounds("settings-note").is_some());
}

#[test]
fn edits_to_the_file_apply_when_the_window_gets_the_focus() {
    let repo = feature_repo();
    let mut review = Review::open_with_keys(&repo, "main", "feature", "");
    std::fs::write(
        review.data.path().join("config/keys.toml"),
        "[keys]\ntoggle-sidebar = 'f9'",
    )
    .unwrap();
    review.cx.deactivate_window();
    review.cx.update(|window, _| window.activate_window());
    review.settle();
    review.keys("f9");
    assert!(!review.read(|app| app.sidebar_open));
}

/// How far down the diff is scrolled.
fn scrolled(review: &Review) -> (usize, f32) {
    review.read_view(|v| {
        (
            v.scroll_top().item_ix,
            f32::from(v.scroll_top().offset_in_item),
        )
    })
}

#[test]
fn keys_scroll_the_diff() {
    let repo = long_files_repo();
    let mut review = Review::open(&repo, "main", "feature");
    let top = scrolled(&review);
    review.keys("down");
    let line = scrolled(&review);
    assert!(line > top);
    review.keys("up");
    assert_eq!(scrolled(&review), top);
    review.keys("up");
    assert_eq!(scrolled(&review), top, "it stops at the top");
    review.keys("pagedown");
    let page = scrolled(&review);
    assert!(page > line);

    review.keys("end");
    let end = scrolled(&review);
    assert!(end > page);
    review.keys("down pagedown");
    assert_eq!(scrolled(&review), end, "it stops at the end");
    review.keys("up");
    assert!(scrolled(&review) < end, "and leaves it at once");
    review.keys("home");
    assert_eq!(scrolled(&review), top);
}

#[test]
fn the_vim_layout_moves_around_the_diff() {
    let repo = long_files_repo();
    let mut review = Review::open_with_keys(&repo, "main", "feature", "layout = 'vim'");
    let top = scrolled(&review);
    review.keys("j");
    let line = scrolled(&review);
    review.keys("ctrl-d");
    assert!(top < line && line < scrolled(&review));
    review.keys("shift-g");
    let end = scrolled(&review);
    review.keys("ctrl-u k");
    assert!(scrolled(&review) < end);
    review.keys("g g");
    assert_eq!(scrolled(&review), top);
    review.keys("] f ] f");
    assert_eq!(scrolled(&review).0, review.header_row("b.txt"));
    review.keys("[ f");
    assert_eq!(scrolled(&review).0, review.header_row("a.txt"));
}

#[test]
fn the_vim_layout_searches_with_slash_and_n() {
    let repo = long_files_repo();
    let mut review = Review::open_with_keys(&repo, "main", "feature", "layout = 'vim'");
    review.keys("/");
    review.type_text("line 1");
    review.keys("enter");
    let (count, _) = review.read_view(|v| v.find_matches()).unwrap();
    assert!(count > 3);
    let current = |review: &Review| review.read_view(|v| v.find_matches()).unwrap().1;
    assert_eq!(current(&review), 0, "Enter goes to the first match");
    review.keys("n n");
    assert_eq!(current(&review), 2);
    review.keys("shift-n");
    assert_eq!(current(&review), 1);
    assert_eq!(
        review.read_view(|v| v.find_matches()).unwrap().0,
        count,
        "n was not typed"
    );
    review.keys("escape");
    assert!(review.read_view(|v| v.find_matches()).is_none());
}

#[test]
fn enter_steps_through_matches_in_the_other_layouts() {
    let repo = long_files_repo();
    let mut review = Review::open(&repo, "main", "feature");
    review.keys("secondary-f");
    review.type_text("line 1");
    review.keys("enter enter");
    assert_eq!(review.read_view(|v| v.find_matches()).unwrap().1, 2);
    review.keys("shift-f3");
    assert_eq!(review.read_view(|v| v.find_matches()).unwrap().1, 1);
}

#[test]
fn scrolling_in_a_dialog_leaves_the_diff_behind_it_alone() {
    let repo = long_files_repo();
    let mut review = Review::open(&repo, "main", "feature");
    let top = scrolled(&review);

    open_shortcuts(&mut review);
    let row = review.bounds("key:go-to-definition:0").unwrap();
    review.scroll_over("settings-section", 60.);
    assert!(
        review
            .bounds("key:go-to-definition:0")
            .is_none_or(|b| b.top() < row.top()),
        "the settings scroll"
    );
    assert_eq!(scrolled(&review), top);
    // Nor once they are at their end.
    review.scroll_over("settings-section", 2000.);
    review.scroll_over("settings-section", 200.);
    assert_eq!(scrolled(&review), top);
    review.keys("escape");

    review.keys("secondary-shift-enter");
    review.scroll_over("finish-cancel", 200.);
    assert_eq!(scrolled(&review), top, "the same for Finish review");
    review.keys("escape");
}
