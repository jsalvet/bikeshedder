//! The macOS menu bar. Its items run the same actions as the shortcuts.

use super::*;
use gpui::{Menu, MenuItem, OsAction};
use gpui_component::input;

actions!(
    bikeshedder,
    [About, Hide, HideOthers, ShowAll, Minimize, Zoom]
);

type NewAction = fn() -> Box<dyn Action>;

/// The shortcuts every Mac app has. They can't be changed in the settings, but give way to
/// the user's own.
const SYSTEM_KEYS: &[(&str, NewAction)] = &[
    ("cmd-h", || Box::new(Hide)),
    ("cmd-alt-h", || Box::new(HideOthers)),
    ("cmd-m", || Box::new(Minimize)),
];

/// Bindings for `SYSTEM_KEYS`, without the keys that `taken` says are in use.
pub fn system_bindings(taken: impl Fn(&str) -> bool, cx: &App) -> Vec<KeyBinding> {
    let free = SYSTEM_KEYS.iter().filter(|(key, _)| !taken(key));
    free.map(|(key, action)| KeyBinding::load(key, action(), None, false, None, cx).unwrap())
        .collect()
}

pub fn init(cx: &mut App) {
    // Outside of this update: AppKit may call back into the app when the panel takes the focus.
    cx.on_action(|_: &About, cx| cx.spawn(async |_| show_about()).detach());
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(|_: &Minimize, cx| with_window(cx, |window| window.minimize_window()));
    cx.on_action(|_: &Zoom, cx| with_window(cx, |window| window.zoom_window()));
}

/// Run `f` on the active window once the action that asked for it is done with it.
fn with_window(cx: &mut App, f: fn(&gpui::Window)) {
    cx.defer(move |cx| {
        if let Some(window) = cx.active_window() {
            let _ = window.update(cx, |_, window, _| f(window));
        }
    });
}

/// Set the menu bar. Its items show the shortcuts bound at this point, and macOS runs those
/// even where the app ignores the key, so keys that type must not be bound yet.
pub fn set(cx: &App) {
    cx.set_menus([
        Menu::new("Bikeshedder").items([
            MenuItem::action("About Bikeshedder", About),
            MenuItem::separator(),
            MenuItem::action("Settings…", OpenSettings),
            MenuItem::separator(),
            MenuItem::action("Hide Bikeshedder", Hide),
            MenuItem::action("Hide Others", HideOthers),
            MenuItem::action("Show All", ShowAll),
            MenuItem::separator(),
            MenuItem::action("Quit Bikeshedder", Quit),
        ]),
        Menu::new("Edit").items([
            MenuItem::os_action("Undo", input::Undo, OsAction::Undo),
            MenuItem::os_action("Redo", input::Redo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action("Cut", input::Cut, OsAction::Cut),
            MenuItem::os_action("Copy", input::Copy, OsAction::Copy),
            MenuItem::os_action("Paste", input::Paste, OsAction::Paste),
            MenuItem::os_action("Select All", input::SelectAll, OsAction::SelectAll),
            MenuItem::action("Copy Link to Line", CopyLink),
            MenuItem::separator(),
            MenuItem::action("Find…", FindInView),
            MenuItem::action("Find Next", FindNext),
            MenuItem::action("Find Previous", FindPrevious),
            MenuItem::separator(),
            MenuItem::action("Search Change or Repository…", SearchRepo),
        ]),
        Menu::new("View").items([
            MenuItem::action("Toggle Sidebar", ToggleSidebar),
            MenuItem::action("Toggle Results Panel", TogglePanel),
            MenuItem::separator(),
            MenuItem::action("Toggle Hide Noise", ToggleNoise),
            MenuItem::action("Toggle Since My Last Review", ToggleMode),
        ]),
        Menu::new("Go").items([
            MenuItem::action("Back", GoBack),
            MenuItem::action("Forward", GoForward),
            MenuItem::separator(),
            MenuItem::action("Next Changed File", NextFile),
            MenuItem::action("Previous Changed File", PrevFile),
            MenuItem::action("Next Unresolved Thread", NextThread),
            MenuItem::action("Previous Unresolved Thread", PrevThread),
            MenuItem::separator(),
            MenuItem::action("Go to File…", FileFinder),
            MenuItem::action("Go to Symbol…", SymbolSearch),
            MenuItem::separator(),
            MenuItem::action("Go to Definition", GoToDefinition),
            MenuItem::action("Find Usages", FindUsages),
        ]),
        Menu::new("Review").items([
            MenuItem::action("Refresh Comments", Refresh),
            MenuItem::separator(),
            MenuItem::action("Finish Review…", FinishReview),
        ]),
        // macOS adds its own items to the menu of this name.
        Menu::new("Window").items([
            MenuItem::action("Minimize", Minimize),
            MenuItem::action("Zoom", Zoom),
            MenuItem::separator(),
            MenuItem::action("Close Tab", CloseTab),
        ]),
    ]);
    name_keys();
}

/// gpui hands AppKit the names of these keys, where it wants the characters they type.
fn name_keys() {
    let Some(mtm) = objc2::MainThreadMarker::new() else {
        return;
    };
    let Some(bar) = objc2_app_kit::NSApplication::sharedApplication(mtm).mainMenu() else {
        return;
    };
    for item in bar
        .itemArray()
        .iter()
        .filter_map(|menu| menu.submenu())
        .flat_map(|menu| menu.itemArray())
    {
        let key = match item.keyEquivalent().to_string().as_str() {
            "enter" => "\r",
            "tab" => "\t",
            _ => continue,
        };
        item.setKeyEquivalent(&objc2_foundation::NSString::from_str(key));
    }
}

fn show_about() {
    use objc2::runtime::AnyObject;
    use objc2_app_kit::{
        NSAboutPanelOptionApplicationIcon, NSAboutPanelOptionApplicationName,
        NSAboutPanelOptionApplicationVersion, NSAboutPanelOptionCredits, NSAboutPanelOptionVersion,
        NSApplication,
    };
    use objc2_foundation::{NSDictionary, NSString};
    let Some(mtm) = objc2::MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    let (name, version, build) = (
        NSString::from_str("Bikeshedder"),
        NSString::from_str(env!("CARGO_PKG_VERSION")),
        NSString::new(),
    );
    // SAFETY: on the main thread, with strings for the options that take strings and an image for the icon.
    unsafe {
        let mut keys = vec![
            NSAboutPanelOptionApplicationName,
            NSAboutPanelOptionApplicationVersion,
            NSAboutPanelOptionVersion,
        ];
        let mut values: Vec<&AnyObject> = vec![&name, &version, &build];
        let website = website_link();
        keys.push(NSAboutPanelOptionCredits);
        values.push(&website);
        // The panel looks for the icon of a bundle, which a bare binary has none of: give it the Dock's.
        let icon = app.applicationIconImage();
        if let Some(icon) = &icon {
            keys.push(NSAboutPanelOptionApplicationIcon);
            values.push(icon);
        }
        app.orderFrontStandardAboutPanelWithOptions(&NSDictionary::from_slices(&keys, &values));
    }
}

/// The website's address as a centred link.
fn website_link() -> objc2::rc::Retained<objc2_foundation::NSAttributedString> {
    use objc2::runtime::AnyObject;
    use objc2_app_kit::{
        NSFont, NSFontAttributeName, NSLinkAttributeName, NSMutableParagraphStyle,
        NSParagraphStyleAttributeName, NSTextAlignment,
    };
    use objc2_foundation::{NSAttributedString, NSDictionary, NSString};
    let url = env!("CARGO_PKG_HOMEPAGE");
    let text = NSString::from_str(url.trim_start_matches("https://"));
    let (link, font, centred) = (
        NSString::from_str(url),
        NSFont::systemFontOfSize(NSFont::smallSystemFontSize()),
        NSMutableParagraphStyle::new(),
    );
    centred.setAlignment(NSTextAlignment::Center);
    // SAFETY: each attribute has a value of its type; a link can be a string.
    unsafe {
        let keys = [
            NSLinkAttributeName,
            NSFontAttributeName,
            NSParagraphStyleAttributeName,
        ];
        let values: [&AnyObject; 3] = [&link, &font, &centred];
        NSAttributedString::new_with_attributes(&text, &NSDictionary::from_slices(&keys, &values))
    }
}
