pub mod app;
pub mod badge;
pub mod code_view;
#[cfg(feature = "dev")]
pub mod dev;
pub mod finish;
pub mod icons;
pub mod images;
pub mod keys;
#[cfg(target_os = "macos")]
pub mod menu;
pub mod motion;
pub mod noise;
pub mod panel;
pub mod picker;
pub mod review_picker;
pub mod settings;
pub mod sidebar;
pub mod switch;
pub mod threads;
pub mod window_controls;

use gpui::{Action, App, Hsla, KeyBinding, KeyBindingContextPredicate, SharedString, actions, px};
use gpui_component::ActiveTheme as _;

actions!(
    bikeshedder,
    [
        GoBack,
        GoForward,
        SearchRepo,
        FindInView,
        FindNext,
        FindPrevious,
        ScrollDown,
        ScrollUp,
        ScrollHalfPageDown,
        ScrollHalfPageUp,
        ScrollPageDown,
        ScrollPageUp,
        ScrollToTop,
        ScrollToBottom,
        FileFinder,
        SymbolSearch,
        Refresh,
        GoToDefinition,
        FindUsages,
        CloseTab,
        Dismiss,
        ToggleSidebar,
        TogglePanel,
        FinishReview,
        NextFile,
        PrevFile,
        NextThread,
        CopyLink,
        PrevThread,
        ToggleMode,
        ToggleNoise,
        ToggleFrameStats,
        OpenSettings,
        Quit,
    ]
);

pub const CONTEXT: &str = "ReviewApp";
pub const SETTINGS_CONTEXT: &str = "Settings";

/// The code font gpui-component found for the platform, before the app set one.
struct ThemeMono(SharedString);

impl gpui::Global for ThemeMono {}

pub fn init(cx: &mut App) {
    crate::highlight::init();
    cx.set_global(ThemeMono(cx.theme().mono_font_family.clone()));
    crate::settings::init(cx);
    crate::projects::init(cx);
    keys::init(cx);
    #[cfg(target_os = "macos")]
    menu::init(cx);
    cx.on_action(|_: &Quit, cx| cx.quit());
    apply_theme(cx);
}

/// Colours used by the code surfaces, derived from the active theme so light/dark both work.
pub struct Palette {
    pub bg: Hsla,
    pub fg: Hsla,
    pub muted: Hsla,
    pub subtle: Hsla,
    pub border: Hsla,
    pub accent: Hsla,
    pub add_bg: Hsla,
    pub add_fg: Hsla,
    pub del_bg: Hsla,
    pub del_fg: Hsla,
    /// Behind the words that changed within a line, on top of the line's own tint.
    pub add_word: Hsla,
    pub del_word: Hsla,
    pub gutter: Hsla,
    pub hover: Hsla,
    /// Segmented switch: the recessed track and the raised selected option.
    pub track: Hsla,
    pub track_selected: Hsla,
    pub highlight: Hsla,
    /// Behind find matches, opaque so a diff row's tint can't muddy them; `search_fg` is the
    /// text on them, dark in both themes.
    pub search: Hsla,
    pub search_current: Hsla,
    pub search_fg: Hsla,
    /// Behind text the reader selected.
    pub selection: Hsla,
    pub panel: Hsla,
    /// Translucent tint over the blurred window background (the sidebar).
    pub glass: Hsla,
    pub pending: Hsla,
    /// MR/PR states, GitHub's colours: open green, merged purple, closed red.
    pub state_open: Hsla,
    pub state_merged: Hsla,
    pub state_closed: Hsla,
    pub warn: Hsla,
}

pub fn palette(cx: &App) -> Palette {
    let t = cx.theme();
    let dark = t.is_dark();
    let a = |h: Hsla, alpha: f32| Hsla { a: alpha, ..h };
    Palette {
        bg: t.background,
        fg: t.foreground,
        muted: t.muted_foreground,
        subtle: a(t.muted_foreground, 0.55),
        border: t.border,
        accent: t.primary,
        add_bg: if dark {
            gpui::hsla(140. / 360., 0.45, 0.30, 0.28)
        } else {
            gpui::hsla(140. / 360., 0.60, 0.45, 0.14)
        },
        add_fg: if dark {
            gpui::hsla(140. / 360., 0.45, 0.62, 1.)
        } else {
            gpui::hsla(140. / 360., 0.55, 0.32, 1.)
        },
        del_bg: if dark {
            gpui::hsla(0., 0.50, 0.35, 0.26)
        } else {
            gpui::hsla(0., 0.75, 0.55, 0.12)
        },
        del_fg: if dark {
            gpui::hsla(0., 0.60, 0.68, 1.)
        } else {
            gpui::hsla(0., 0.60, 0.45, 1.)
        },
        add_word: if dark {
            gpui::hsla(140. / 360., 0.50, 0.42, 0.34)
        } else {
            gpui::hsla(140. / 360., 0.60, 0.42, 0.28)
        },
        del_word: if dark {
            gpui::hsla(0., 0.60, 0.50, 0.34)
        } else {
            gpui::hsla(0., 0.75, 0.55, 0.26)
        },
        gutter: a(t.muted_foreground, 0.5),
        hover: a(t.muted_foreground, 0.08),
        // Translucent, so a switch is a step lighter (darker in light mode) than whatever it
        // sits on, and looks the same on the header and on the panel's raised grey.
        track: a(t.foreground, 0.07),
        track_selected: if dark {
            a(t.foreground, 0.17)
        } else {
            gpui::rgb(0xffffff).into()
        },
        // Warm neutral, like Claude's selected rows, rather than a cold blue.
        highlight: if dark {
            gpui::hsla(45. / 360., 0.12, 0.88, 0.12)
        } else {
            gpui::hsla(40. / 360., 0.20, 0.25, 0.09)
        },
        search: if dark {
            gpui::hsla(45. / 360., 0.80, 0.62, 1.)
        } else {
            gpui::hsla(48. / 360., 1.0, 0.66, 1.)
        },
        search_fg: gpui::hsla(30. / 360., 0.2, 0.08, 1.),
        selection: t.selection,
        search_current: gpui::hsla(25. / 360., 1.0, 0.58, 1.),
        panel: t.sidebar,
        // Nearly opaque: the blur strips the system tint, so a bright window behind would
        // otherwise wash the sidebar out. This keeps it close to Claude's warm gray.
        glass: Hsla {
            a: if dark { 0.9 } else { 0.85 },
            ..t.sidebar
        },
        pending: if dark {
            gpui::hsla(42. / 360., 0.8, 0.6, 1.)
        } else {
            gpui::hsla(36. / 360., 0.9, 0.38, 1.)
        },
        state_open: if dark {
            gpui::rgb(0x3fb950).into()
        } else {
            gpui::rgb(0x1a7f37).into()
        },
        state_merged: if dark {
            gpui::rgb(0xa371f7).into()
        } else {
            gpui::rgb(0x8250df).into()
        },
        state_closed: if dark {
            gpui::rgb(0xf85149).into()
        } else {
            gpui::rgb(0xd1242f).into()
        },
        warn: t.warning,
    }
}

// The type scale: four sizes for the interface, plus code.
/// Status bar, counts, folder hints, section headings, meta notes.
pub const LABEL_SIZE: gpui::Pixels = px(11.);
/// All chrome: sidebar, header, tabs, buttons, inputs, file headers, results.
pub const UI_SIZE: gpui::Pixels = px(12.5);
/// MR description and comment text.
pub const PROSE_SIZE: gpui::Pixels = px(13.5);
/// Modal titles.
pub const TITLE_SIZE: gpui::Pixels = px(15.);
/// The size of code, as set.
pub fn code_size(cx: &App) -> gpui::Pixels {
    cx.theme().mono_font_size
}
/// The height of a line of code: 20 px at the default size.
pub fn line_height(cx: &App) -> gpui::Pixels {
    (code_size(cx) * 1.6).round()
}

/// Buttons come in two sizes, in fixed pixels like the rest of the chrome (gpui-component's
/// own sizes scale with the theme's rem, so they never lined up with the Viewed toggle or the
/// switches beside them):
/// - [`action_button`] for an action in a row of its own (the toolbar, thread replies, the
///   composer, dialogs): 24 px tall, 8 px each side, UI text. The toolbar's switches are as tall.
/// - [`inline_button`] inside a header row (Open file, Edit, Apply): 20 px tall, 6 px each side
///   and label text, like the Viewed toggle and the tags beside them.
///
/// Buttons side by side are 8 px apart.
pub fn action_button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
) -> gpui_component::button::Button {
    sized_button(id, label.into(), px(24.), px(8.), UI_SIZE, false)
}

/// See [`action_button`].
pub fn inline_button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
) -> gpui_component::button::Button {
    sized_button(id, label.into(), px(20.), px(6.), LABEL_SIZE, false)
}

/// An [`action_button`] that, while `busy`, shows a small spinner where its label was, at the
/// same size, so nothing beside it moves. (gpui-component's own `loading` sizes its spinner
/// from the button's pixel size, far too big, and widens the button for it.) It still takes
/// clicks: what it does must ignore a second one while busy.
pub fn action_button_busy(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    busy: bool,
) -> gpui_component::button::Button {
    sized_button(id, label.into(), px(24.), px(8.), UI_SIZE, busy)
}

/// See [`action_button_busy`].
pub fn inline_button_busy(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    busy: bool,
) -> gpui_component::button::Button {
    sized_button(id, label.into(), px(20.), px(6.), LABEL_SIZE, busy)
}

fn sized_button(
    id: impl Into<gpui::ElementId>,
    label: SharedString,
    height: gpui::Pixels,
    side: gpui::Pixels,
    text: gpui::Pixels,
    busy: bool,
) -> gpui_component::button::Button {
    use gpui::prelude::FluentBuilder as _;
    use gpui::{ParentElement as _, Styled as _};
    use gpui_component::Sizable as _;
    // A pixel size makes the button pad its sides by a fifth of it and leave the height alone.
    gpui_component::button::Button::new(id)
        .with_size(gpui_component::Size::Size(side * 5.))
        .h(height)
        .accessibility_label(label.clone())
        .child(
            gpui::div()
                .relative()
                .text_size(text)
                .whitespace_nowrap()
                // Hidden, not removed: it keeps the button as wide as ever.
                .child(gpui::div().when(busy, |d| d.invisible()).child(label))
                .when(busy, |d| {
                    d.child(
                        gpui::div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                gpui_component::spinner::Spinner::new()
                                    .with_size(gpui_component::Size::Size(text)),
                            ),
                    )
                }),
        )
}

/// Monospace families to try for code, best first: SF Mono (what GitLab and GitHub
/// get from `ui-monospace` on macOS), else the theme's default (Menlo).
const MONO_FAMILIES: &[&str] = &[".AppleSystemUIFontMonospaced", "SF Mono"];

/// The theme the user wants, light or dark, with the app's colours and type scale.
pub fn sync_theme(window: &mut gpui::Window, cx: &mut App) {
    use crate::settings::Theme as Wanted;
    use gpui_component::{Theme, ThemeMode};
    match crate::settings::get(cx).theme {
        Wanted::System => Theme::sync_system_appearance(Some(window), cx),
        Wanted::Light => Theme::change(ThemeMode::Light, Some(window), cx),
        Wanted::Dark => Theme::change(ThemeMode::Dark, Some(window), cx),
    }
    apply_theme(cx);
}

/// Fit gpui-component to the app's colours and type scale. Call after every theme change:
/// a theme reload resets both.
pub fn apply_theme(cx: &mut App) {
    apply_colors(cx);
    apply_typography(cx);
}

/// Claude desktop's warm grays instead of the default near-black (dark) and cold white
/// (light). Dark values were sampled from its Code tab; light ones are claude.ai's.
fn apply_colors(cx: &mut App) {
    use gpui::{rgb, rgba};
    let dark = cx.theme().is_dark();
    gpui_component::Theme::update(cx, |t| {
        if dark {
            t.background = rgb(0x191919).into();
            t.foreground = rgb(0xeceae4).into();
            t.muted_foreground = rgb(0x9c9a92).into();
            t.border = rgba(0xdedcd11c).into();
            t.input = rgba(0xdedcd126).into();
            t.sidebar = rgb(0x262524).into();
            t.popover = rgb(0x232221).into();
            t.secondary = rgb(0x2a2927).into();
            t.muted = rgb(0x262524).into();
            t.accent = rgb(0x2e2d2b).into();
            t.list_hover = rgb(0x2e2d2b).into();
            // Markdown table headings: full-strength text on a raised row (the default is muted text).
            t.table_head = rgb(0x262524).into();
            t.table_head_foreground = t.foreground;
            // Off-white primary buttons, so "Finish review" doesn't glare against the gray.
            t.primary = rgb(0xeceae4).into();
            t.primary_hover = rgb(0xf6f5f0).into();
            t.primary_active = rgb(0xd9d7cf).into();
            t.primary_foreground = rgb(0x191919).into();
        } else {
            t.background = rgb(0xfaf9f5).into();
            t.foreground = rgb(0x141413).into();
            t.muted_foreground = rgb(0x73726c).into();
            t.border = rgba(0x1f1e1d1f).into();
            t.input = rgba(0x1f1e1d2e).into();
            t.sidebar = rgb(0xf0eee6).into();
            t.popover = rgb(0xffffff).into();
            t.secondary = rgb(0xf0eee6).into();
            t.muted = rgb(0xf0eee6).into();
            t.accent = rgb(0xe8e6dc).into();
            t.list_hover = rgb(0xe8e6dc).into();
            // Markdown table headings: full-strength text on a raised row (the default is muted text).
            t.table_head = rgb(0xf0eee6).into();
            t.table_head_foreground = t.foreground;
            t.primary = rgb(0x2b2a27).into();
            t.primary_hover = rgb(0x3a3936).into();
            t.primary_active = rgb(0x141413).into();
            t.primary_foreground = rgb(0xfaf9f5).into();
        }
        t.button_primary = t.primary;
        t.button_primary_hover = t.primary_hover;
        t.button_primary_active = t.primary_active;
        t.button_primary_foreground = t.primary_foreground;
    });
}

/// Fit gpui-component to the type scale. Its buttons and inputs size their text in
/// rems (`text_sm` = 0.875 rem) from the theme's base size, 16px by default, which made
/// them 14px next to 12.5px text.
fn apply_typography(cx: &mut App) {
    let settings = crate::settings::get(cx);
    let size = px(settings.code_size);
    let wanted = settings.code_font.clone().filter(|f| font_installed(f, cx));
    let mono = wanted.or_else(|| {
        MONO_FAMILIES
            .iter()
            .find(|f| font_installed(f, cx))
            .map(|f| f.to_string())
    });
    // The theme's own, also after another was chosen.
    let mono = mono.map_or_else(|| cx.global::<ThemeMono>().0.clone(), Into::into);
    gpui_component::Theme::update(cx, |t| {
        t.font_size = px(f32::from(UI_SIZE) / 0.875);
        t.mono_font_size = size;
        t.mono_font_family = mono;
    });
}

/// What the code font is called if none is set, when the app knows.
pub fn default_code_font(cx: &App) -> Option<SharedString> {
    if MONO_FAMILIES.iter().any(|f| font_installed(f, cx)) {
        return Some("SF Mono".into());
    }
    let font = cx.global::<ThemeMono>().0.clone();
    font_installed(&font, cx).then_some(font)
}

/// Whether there is such a font family: one there isn't resolves to the text system's fallback.
pub fn font_installed(family: &str, cx: &App) -> bool {
    let ts = cx.text_system();
    ts.resolve_font(&gpui::font(family.to_string()))
        != ts.resolve_font(&gpui::font("bikeshedder-font-that-is-not-installed"))
}

/// A list as its scrollbar sees it. Rows not drawn yet only have an estimated height, so the
/// bar's end can fall short of the list's: dragged all the way, it goes to the real end.
#[derive(Clone)]
pub struct ListBar(pub gpui::ListState);

impl gpui_component::scroll::ScrollbarHandle for ListBar {
    fn viewport_bounds(&self) -> gpui::Bounds<gpui::Pixels> {
        self.0.viewport_bounds()
    }
    fn offset(&self) -> gpui::Point<gpui::Pixels> {
        self.0.scroll_px_offset_for_scrollbar()
    }
    fn set_offset(&self, offset: gpui::Point<gpui::Pixels>) {
        let end = self.0.max_offset_for_scrollbar().y;
        if end > px(0.) && -offset.y >= end - px(1.) {
            self.0.scroll_to_end();
        } else {
            self.0.set_offset_from_scrollbar(offset);
        }
    }
    fn content_size(&self) -> gpui::Size<gpui::Pixels> {
        self.viewport_bounds().size + self.0.max_offset_for_scrollbar().into()
    }
    fn start_drag(&self) {
        self.0.scrollbar_drag_started();
    }
    fn end_drag(&self) {
        self.0.scrollbar_drag_ended();
    }
}

/// Draws nothing; renders `view` once more after `list` was laid out at another width than
/// `seen`. A list forgets the heights of all its rows then (and when first drawn), also the
/// estimated ones that size the scrollbar, so the view has to give it those again.
pub fn watch_list_width<V: 'static>(
    list: &gpui::ListState,
    seen: gpui::Pixels,
    view: gpui::WeakEntity<V>,
) -> impl gpui::IntoElement {
    use gpui::Styled as _;
    let list = list.clone();
    gpui::canvas(
        move |_, _, cx| {
            if list.viewport_bounds().size.width != seen {
                cx.defer(move |cx| {
                    let _ = view.update(cx, |_, cx| cx.notify());
                });
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_0()
}

/// The recessed track of a segmented switch or toggle group, like Claude's.
pub fn track(cx: &App) -> gpui::Div {
    use gpui::Styled as _;
    let p = palette(cx);
    gpui_component::h_flex()
        .flex_none()
        .p(px(2.))
        .gap(px(2.))
        .rounded_lg()
        .bg(p.track)
}

/// One option in a [`track`]: raised when `selected`, dimmed when not `enabled`. In a toggle
/// group several can be selected at once.
pub fn segment(
    id: &'static str,
    label: &'static str,
    selected: bool,
    enabled: bool,
    tip: impl Into<SharedString>,
    cx: &App,
) -> gpui::Stateful<gpui::Div> {
    segment_base(id, label, None, selected, enabled, tip.into(), selected, cx)
}

/// A [`segment`] whose raised background is drawn only when `raised`: a sliding switch draws
/// its own block underneath instead.
#[allow(clippy::too_many_arguments)]
fn segment_base(
    id: &'static str,
    label: &'static str,
    icon: Option<&'static str>,
    selected: bool,
    enabled: bool,
    tip: SharedString,
    raised: bool,
    cx: &App,
) -> gpui::Stateful<gpui::Div> {
    use gpui::prelude::FluentBuilder as _;
    use gpui::{
        InteractiveElement as _, ParentElement as _, StatefulInteractiveElement as _, Styled as _,
    };
    let p = palette(cx);
    gpui::div()
        .id(id)
        .debug_selector(move || id.into())
        .h(px(20.))
        .px(px(10.))
        .flex()
        .items_center()
        .rounded_md()
        .text_size(UI_SIZE)
        .when(selected, |d| d.text_color(p.fg))
        .when(raised, |d| d.bg(p.track_selected).shadow_xs())
        .when(!selected && enabled, |d| {
            d.text_color(p.muted)
                .cursor_pointer()
                .hover(|s| s.text_color(p.fg))
        })
        .when(!enabled, |d| d.text_color(p.muted.opacity(0.5)))
        .when(!tip.is_empty(), |d| {
            d.tooltip(move |window, cx| {
                gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
            })
        })
        // An SVG is drawn in its own colour, not the text's: brighter when chosen or hovered.
        .when_some(icon, |d, icon| {
            let group: SharedString = format!("seg-{id}").into();
            let color = if selected {
                p.fg
            } else if enabled {
                p.muted
            } else {
                p.muted.opacity(0.5)
            };
            d.group(group.clone()).px_1p5().child(
                gpui::svg()
                    .path(icon)
                    .size(px(14.))
                    .flex_none()
                    .text_color(color)
                    .group_hover(group, move |s| {
                        s.text_color(if enabled { p.fg } else { color })
                    }),
            )
        })
        .when(!label.is_empty(), |d| d.child(label))
}
