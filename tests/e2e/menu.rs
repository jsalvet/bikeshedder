use crate::feature_repo;
use crate::harness::Review;
use gpui::{Action, OwnedMenuItem};

/// The actions in the menu bar, by menu and item.
fn items(review: &Review) -> Vec<(String, Box<dyn Action>)> {
    let menus = review.cx.read(|cx| cx.get_menus()).unwrap();
    let items = menus.into_iter().flat_map(|menu| {
        menu.items
            .into_iter()
            .map(move |item| (menu.name.clone(), item))
    });
    items
        .filter_map(|(menu, item)| match item {
            OwnedMenuItem::Action { name, action, .. } => {
                Some((format!("{menu} > {name}"), action))
            }
            _ => None,
        })
        .collect()
}

fn choose(review: &mut Review, item: &str) {
    let (_, action) = items(review)
        .into_iter()
        .find(|(name, _)| name == item)
        .unwrap_or_else(|| panic!("no “{item}” in the menu bar"));
    // As from AppKit: to the active window, outside of any window's update.
    review.cx.update(|window, _| window.activate_window());
    gpui::TestAppContext::update(&review.cx, |cx| cx.dispatch_action(&*action));
    review.settle();
}

#[test]
fn the_menu_bar_runs_the_apps_actions() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");
    choose(&mut review, "View > Toggle Sidebar");
    assert!(!review.read(|app| app.sidebar_open));
    choose(&mut review, "Go > Go to File…");
    assert!(review.read(|app| app.picker().is_some()));
    review.keys("escape");
    choose(&mut review, "Bikeshedder > Settings…");
    assert!(review.bounds("settings").is_some());
}

#[test]
fn every_menu_item_outside_text_fields_is_available() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");
    for (name, action) in items(&review) {
        // These need a text field with the focus.
        let edits_text = action.name().starts_with("input::");
        let available = review
            .cx
            .update(|window, cx| window.is_action_available(&*action, cx));
        assert!(available || edits_text, "{name}");
    }
    choose(&mut review, "Go > Go to File…");
    let paste = items(&review)
        .into_iter()
        .find(|(name, _)| name == "Edit > Paste")
        .unwrap()
        .1;
    assert!(
        review
            .cx
            .update(|window, cx| window.is_action_available(&*paste, cx)),
        "the picker's text field takes it"
    );
}
