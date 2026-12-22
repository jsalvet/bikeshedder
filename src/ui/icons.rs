//! The app's few icons: small stroke SVGs embedded in the binary and served through
//! gpui's asset source. gpui draws an SVG as a mask, so `text_color` colours it.

use gpui::{AssetSource, Hsla, Pixels, SharedString, Styled as _, Svg, svg};
use std::borrow::Cow;

const STROKE: &str = r#"fill="none" stroke="black" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round""#;

/// Pull request, open: the branch on the left, the change flowing into it on the right.
pub const PR_OPEN: &str = "icons/pr-open.svg";
/// Draft: like open, with the incoming side still dotted.
pub const PR_DRAFT: &str = "icons/pr-draft.svg";
/// Merged: the right-hand branch joined into the left one.
pub const PR_MERGED: &str = "icons/pr-merged.svg";
/// Closed without merging: the incoming side crossed out.
pub const PR_CLOSED: &str = "icons/pr-closed.svg";
/// Disclosure chevrons: collapsed points right, open points down.
pub const CHEVRON_RIGHT: &str = "icons/chevron-right.svg";
pub const CHEVRON_DOWN: &str = "icons/chevron-down.svg";
pub const CHEVRON_UP: &str = "icons/chevron-up.svg";
/// Two speech bubbles, one behind the other: comment threads.
pub const THREADS: &str = "icons/threads.svg";
/// The tick inside a checked checkbox.
pub const CHECK: &str = "icons/check.svg";
/// Noise hidden, the default: a clean wave.
pub const SIGNAL: &str = "icons/signal.svg";
/// Every file, noise too: the same wave, jagged.
pub const NOISE: &str = "icons/noise.svg";
/// Back to the default: an arrow curling round anticlockwise.
pub const RESET: &str = "icons/reset.svg";
pub const PLUS: &str = "icons/plus.svg";
pub const CROSS: &str = "icons/cross.svg";
pub const PENCIL: &str = "icons/pencil.svg";
/// A bin, for what deletes files.
pub const TRASH: &str = "icons/trash.svg";
/// Two sheets, one behind the other.
pub const COPY: &str = "icons/copy.svg";
/// For gpui-component, which asks for it by this path.
pub const SEARCH: &str = "icons/search.svg";
/// Two sliders.
pub const SETTINGS: &str = "icons/settings.svg";
/// Three quarters of a ring, which gpui-component spins in a loading button.
pub const LOADER: &str = "icons/loader.svg";

/// The window buttons that the app draws where the desktop doesn't.
pub const WINDOW_MINIMIZE: &str = "icons/window-minimize.svg";
pub const WINDOW_MAXIMIZE: &str = "icons/window-maximize.svg";
pub const WINDOW_RESTORE: &str = "icons/window-restore.svg";
pub const WINDOW_CLOSE: &str = "icons/window-close.svg";

const ALL: [&str; 24] = [
    PR_OPEN,
    PR_DRAFT,
    PR_MERGED,
    PR_CLOSED,
    CHEVRON_RIGHT,
    CHEVRON_DOWN,
    CHEVRON_UP,
    THREADS,
    CHECK,
    SIGNAL,
    NOISE,
    RESET,
    PLUS,
    CROSS,
    PENCIL,
    TRASH,
    COPY,
    SEARCH,
    SETTINGS,
    LOADER,
    WINDOW_MINIMIZE,
    WINDOW_MAXIMIZE,
    WINDOW_RESTORE,
    WINDOW_CLOSE,
];

fn source(path: &str) -> Option<String> {
    let body = match path {
        PR_OPEN => {
            r#"<circle cx="4" cy="3.5" r="1.75"/><circle cx="4" cy="12.5" r="1.75"/><path d="M4 5.25v5.5"/><circle cx="12" cy="12.5" r="1.75"/><path d="M12 10.75V6.5a2 2 0 0 0-2-2H7.5"/><path d="M9.25 2.75 7.5 4.5l1.75 1.75"/>"#
        }
        PR_DRAFT => {
            r#"<circle cx="4" cy="3.5" r="1.75"/><circle cx="4" cy="12.5" r="1.75"/><path d="M4 5.25v5.5"/><circle cx="12" cy="12.5" r="1.75"/><path d="M12 8.5v.01M12 5.5v.01M12 2.5v.01"/>"#
        }
        PR_MERGED => {
            r#"<circle cx="4" cy="3.5" r="1.75"/><circle cx="4" cy="12.5" r="1.75"/><path d="M4 5.25v5.5"/><circle cx="12" cy="10" r="1.75"/><path d="M4 5.25c0 2.75 2.5 4.75 6.25 4.75"/>"#
        }
        PR_CLOSED => {
            r#"<circle cx="4" cy="3.5" r="1.75"/><circle cx="4" cy="12.5" r="1.75"/><path d="M4 5.25v5.5"/><circle cx="12" cy="12.5" r="1.75"/><path d="M12 10.75V8.5"/><path d="m10.25 2.25 3.5 3.5m0-3.5-3.5 3.5"/>"#
        }
        // Drawn heavier than the PR icons: they show at 12px, where a thin stroke fades.
        CHEVRON_RIGHT => r#"<path stroke-width="2" d="m6 3.5 4.5 4.5L6 12.5"/>"#,
        CHEVRON_DOWN => r#"<path stroke-width="2" d="m3.5 6 4.5 4.5L12.5 6"/>"#,
        CHEVRON_UP => r#"<path stroke-width="2" d="m3.5 10 4.5-4.5 4.5 4.5"/>"#,
        THREADS => {
            r#"<path d="M2 3.5A1.5 1.5 0 0 1 3.5 2h6A1.5 1.5 0 0 1 11 3.5v4A1.5 1.5 0 0 1 9.5 9H6l-2.5 2V9A1.5 1.5 0 0 1 2 7.5z"/><path d="M11 5.5h1.5A1.5 1.5 0 0 1 14 7v4a1.5 1.5 0 0 1-1.5 1.5V14l-2.5-1.5H7.5A1.5 1.5 0 0 1 6 11v-.5"/>"#
        }
        CHECK => r#"<path stroke-width="2.5" d="m3.5 8.5 3 3 6-7"/>"#,
        SIGNAL => r#"<path d="M1.5 8c1.6-4.5 3.2-4.5 4.8 0s3.2 4.5 4.8 0c.9-2.5 2-3.5 3.4-3"/>"#,
        NOISE => {
            r#"<path d="M1.5 8.5l1.3-3 1.3 5 1.3-6.5 1.3 7.5 1.3-5.5 1.3 4 1.3-6 1.3 5 1.3-3 1.2 1.5"/>"#
        }
        RESET => r#"<path d="M3 8a5 5 0 1 0 1.5-3.6"/><path d="M3 2.5v3h3"/>"#,
        PLUS => r#"<path stroke-width="2" d="M8 3.5v9M3.5 8h9"/>"#,
        CROSS => r#"<path stroke-width="2" d="m4 4 8 8m0-8-8 8"/>"#,
        PENCIL => {
            r#"<path d="M10.75 2.75a1.6 1.6 0 0 1 2.5 2.5L5.5 13l-3 .5.5-3z"/><path d="m9.5 4 2.5 2.5"/>"#
        }
        TRASH => {
            r#"<path d="M2.5 4.25h11M6 4V2.75a.75.75 0 0 1 .75-.75h2.5a.75.75 0 0 1 .75.75V4M3.75 4.5l.6 8.1A1.5 1.5 0 0 0 5.85 14h4.3a1.5 1.5 0 0 0 1.5-1.4l.6-8.1M6.5 7v4m3-4v4"/>"#
        }
        COPY => {
            r#"<rect x="5.5" y="5.5" width="8" height="8" rx="1.5"/><path d="M10.5 5.5V4A1.5 1.5 0 0 0 9 2.5H4A1.5 1.5 0 0 0 2.5 4v5A1.5 1.5 0 0 0 4 10.5h1.5"/>"#
        }
        SEARCH => r#"<circle cx="7" cy="7" r="4.25"/><path d="m10.25 10.25 3.25 3.25"/>"#,
        SETTINGS => {
            r#"<path d="M2 5h6.25M11.75 5H14M2 11h2.25M7.75 11H14"/><circle cx="10" cy="5" r="1.75"/><circle cx="6" cy="11" r="1.75"/>"#
        }
        LOADER => r#"<path stroke-width="2" d="M8 2.5A5.5 5.5 0 1 0 13.5 8"/>"#,
        WINDOW_MINIMIZE => r#"<path d="M3.5 11.5h9"/>"#,
        WINDOW_MAXIMIZE => r#"<rect x="3.5" y="3.5" width="9" height="9" rx="1"/>"#,
        WINDOW_RESTORE => {
            r#"<rect x="3" y="5.5" width="7.5" height="7.5" rx="1"/><path d="M5.5 3H12a1 1 0 0 1 1 1v6.5"/>"#
        }
        WINDOW_CLOSE => r#"<path d="m4 4 8 8m0-8-8 8"/>"#,
        _ => return None,
    };
    Some(format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16" {STROKE}>{body}</svg>"#
    ))
}

/// Serves the icons above; every other path is missing.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        Ok(source(path).map(|s| Cow::Owned(s.into_bytes())))
    }

    fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
        Ok(ALL
            .into_iter()
            .filter(|p| p.starts_with(path))
            .map(Into::into)
            .collect())
    }
}

pub fn icon(path: &'static str, color: Hsla, size: Pixels) -> Svg {
    svg().path(path).size(size).flex_none().text_color(color)
}

/// The disclosure chevron for something `open` or collapsed, 12px in a fixed slot.
pub fn chevron(open: bool, color: Hsla) -> Svg {
    icon(
        if open { CHEVRON_DOWN } else { CHEVRON_RIGHT },
        color,
        gpui::px(12.),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_is_a_complete_svg() {
        for p in ALL {
            let s = source(p).unwrap();
            assert!(s.starts_with("<svg") && s.ends_with("</svg>"), "{p}");
        }
        assert!(source("icons/missing.svg").is_none());
    }

    /// gpui-component draws these itself, by its own paths; a path not served draws nothing.
    #[test]
    fn the_icons_gpui_component_draws_are_served() {
        use gpui_component::{IconName, IconNamed as _};
        for (name, path) in [(IconName::Loader, LOADER), (IconName::Search, SEARCH)] {
            assert_eq!(name.path().as_ref(), path);
            assert!(source(path).is_some(), "{path}");
        }
    }
}
