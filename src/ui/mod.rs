pub mod app;
pub mod badge;
#[cfg(feature = "dev")]
pub mod dev;
pub mod code_view;
pub mod finish;
pub mod icons;
pub mod noise;
pub mod images;
pub mod motion;
pub mod panel;
pub mod picker;
pub mod sidebar;
pub mod switch;
pub mod threads;
pub mod window_controls;

use gpui::{Action, App, Hsla, KeyBinding, KeyBindingContextPredicate, SharedString, actions, px};
use gpui_component::ActiveTheme as _;

actions!(
    review,
    [
        GoBack,
        GoForward,
        SearchRepo,
        FindInView,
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
        ToggleMode,
        ToggleNoise,
        ToggleFrameStats,
        Quit,
    ]
);

pub const CONTEXT: &str = "ReviewApp";

pub fn init(cx: &mut App) {
    crate::highlight::init();
    // `secondary` is ⌘ on macOS and Ctrl elsewhere.
    fn binding(cx: &App, keys: &str, action: impl Action, context: Option<&str>) -> KeyBinding {
        let context = context.map(|c| KeyBindingContextPredicate::parse(c).unwrap().into());
        KeyBinding::load(keys, Box::new(action), context, false, None, cx).unwrap()
    }
    let keys = [
        binding(cx, "ctrl--", GoBack, Some(CONTEXT)),
        binding(cx, "ctrl-shift--", GoForward, Some(CONTEXT)),
        // Linux reports the character that Shift makes, without Shift.
        binding(cx, "ctrl-_", GoForward, Some(CONTEXT)),
        binding(cx, "secondary-[", GoBack, Some(CONTEXT)),
        binding(cx, "secondary-]", GoForward, Some(CONTEXT)),
        binding(cx, "secondary-shift-f", SearchRepo, Some(CONTEXT)),
        binding(cx, "secondary-f", FindInView, Some(CONTEXT)),
        binding(cx, "secondary-p", FileFinder, Some(CONTEXT)),
        binding(cx, "secondary-t", SymbolSearch, Some(CONTEXT)),
        binding(cx, "secondary-r", Refresh, Some(CONTEXT)),
        binding(cx, "f12", GoToDefinition, Some(CONTEXT)),
        binding(cx, "shift-f12", FindUsages, Some(CONTEXT)),
        binding(cx, "secondary-w", CloseTab, Some(CONTEXT)),
        binding(cx, "escape", Dismiss, Some(CONTEXT)),
        binding(cx, "secondary-b", ToggleSidebar, Some(CONTEXT)),
        binding(cx, "secondary-j", TogglePanel, Some(CONTEXT)),
        binding(cx, "secondary-shift-enter", FinishReview, Some(CONTEXT)),
        binding(cx, "alt-down", NextFile, Some(CONTEXT)),
        binding(cx, "alt-up", PrevFile, Some(CONTEXT)),
        binding(cx, "secondary-shift-m", ToggleMode, Some(CONTEXT)),
        binding(cx, "secondary-shift-h", ToggleNoise, Some(CONTEXT)),
        binding(cx, "secondary-q", Quit, None),
        binding(cx, "secondary-alt-shift-p", ToggleFrameStats, Some(CONTEXT)),
    ];
    cx.bind_keys(keys);
    // Back and forward as in the platform's browsers, and back as in VS Code on Linux.
    let keys = if cfg!(target_os = "macos") {
        // In a text field, these move the cursor instead.
        vec![binding(cx, "cmd-left", GoBack, Some(CONTEXT)), binding(cx, "cmd-right", GoForward, Some(CONTEXT))]
    } else {
        vec![
            binding(cx, "alt-left", GoBack, Some(CONTEXT)),
            binding(cx, "alt-right", GoForward, Some(CONTEXT)),
            binding(cx, "ctrl-alt--", GoBack, Some(CONTEXT)),
        ]
    };
    cx.bind_keys(keys);
    cx.on_action(|_: &Quit, cx| cx.quit());
    apply_theme(cx);
}

/// A shortcut as the platform writes it, from its macOS spelling: `⌘⇧F` is `Ctrl+Shift+F` on Linux and Windows.
pub fn shortcut(mac: &str) -> String {
    if cfg!(target_os = "macos") { mac.into() } else { mac.replace('⌘', "Ctrl+").replace('⇧', "Shift+") }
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
    pub gutter: Hsla,
    pub hover: Hsla,
    /// Segmented switch: the recessed track and the raised selected option.
    pub track: Hsla,
    pub track_selected: Hsla,
    pub highlight: Hsla,
    pub search: Hsla,
    pub search_current: Hsla,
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
        add_bg: if dark { gpui::hsla(140. / 360., 0.45, 0.30, 0.28) } else { gpui::hsla(140. / 360., 0.60, 0.45, 0.14) },
        add_fg: if dark { gpui::hsla(140. / 360., 0.45, 0.62, 1.) } else { gpui::hsla(140. / 360., 0.55, 0.32, 1.) },
        del_bg: if dark { gpui::hsla(0., 0.50, 0.35, 0.26) } else { gpui::hsla(0., 0.75, 0.55, 0.12) },
        del_fg: if dark { gpui::hsla(0., 0.60, 0.68, 1.) } else { gpui::hsla(0., 0.60, 0.45, 1.) },
        gutter: a(t.muted_foreground, 0.5),
        hover: a(t.muted_foreground, 0.08),
        // Translucent, so a switch is a step lighter (darker in light mode) than whatever it
        // sits on, and looks the same on the header and on the panel's raised grey.
        track: a(t.foreground, 0.07),
        track_selected: if dark { a(t.foreground, 0.17) } else { gpui::rgb(0xffffff).into() },
        // Warm neutral, like Claude's selected rows, rather than a cold blue.
        highlight: if dark { gpui::hsla(45. / 360., 0.12, 0.88, 0.12) } else { gpui::hsla(40. / 360., 0.20, 0.25, 0.09) },
        search: if dark { gpui::hsla(45. / 360., 0.9, 0.5, 0.35) } else { gpui::hsla(45. / 360., 1.0, 0.5, 0.35) },
        search_current: gpui::hsla(25. / 360., 1.0, 0.55, 0.75),
        panel: t.sidebar,
        // Nearly opaque: the blur strips the system tint, so a bright window behind would
        // otherwise wash the sidebar out. This keeps it close to Claude's warm gray.
        glass: Hsla { a: if dark { 0.9 } else { 0.85 }, ..t.sidebar },
        pending: if dark { gpui::hsla(42. / 360., 0.8, 0.6, 1.) } else { gpui::hsla(36. / 360., 0.9, 0.38, 1.) },
        state_open: if dark { gpui::rgb(0x3fb950).into() } else { gpui::rgb(0x1a7f37).into() },
        state_merged: if dark { gpui::rgb(0xa371f7).into() } else { gpui::rgb(0x8250df).into() },
        state_closed: if dark { gpui::rgb(0xf85149).into() } else { gpui::rgb(0xd1242f).into() },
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
pub const CODE_SIZE: gpui::Pixels = px(12.5);
pub const LINE_HEIGHT: gpui::Pixels = px(20.);

/// Buttons come in two sizes, in fixed pixels like the rest of the chrome (gpui-component's
/// own sizes scale with the theme's rem, so they never lined up with the Viewed toggle or the
/// switches beside them):
/// - [`action_button`] for an action in a row of its own (the toolbar, thread replies, the
///   composer, dialogs): 24 px tall, 8 px each side, UI text. The toolbar's switches are as tall.
/// - [`inline_button`] inside a header row (Open file, Edit, Apply): 20 px tall, 6 px each side
///   and label text, like the Viewed toggle and the tags beside them.
/// Buttons side by side are 8 px apart.
pub fn action_button(id: impl Into<gpui::ElementId>, label: impl Into<SharedString>) -> gpui_component::button::Button {
    sized_button(id, label.into(), px(24.), px(8.), UI_SIZE)
}

/// See [`action_button`].
pub fn inline_button(id: impl Into<gpui::ElementId>, label: impl Into<SharedString>) -> gpui_component::button::Button {
    sized_button(id, label.into(), px(20.), px(6.), LABEL_SIZE)
}

fn sized_button(id: impl Into<gpui::ElementId>, label: SharedString, height: gpui::Pixels, side: gpui::Pixels, text: gpui::Pixels) -> gpui_component::button::Button {
    use gpui::{ParentElement as _, Styled as _};
    use gpui_component::Sizable as _;
    // A pixel size makes the button pad its sides by a fifth of it and leave the height alone.
    gpui_component::button::Button::new(id)
        .with_size(gpui_component::Size::Size(side * 5.))
        .h(height)
        .accessibility_label(label.clone())
        .child(gpui::div().text_size(text).whitespace_nowrap().child(label))
}

/// Monospace families to try for code, best first: SF Mono (what GitLab and GitHub
/// get from `ui-monospace` on macOS), else the theme's default (Menlo).
const MONO_FAMILIES: &[&str] = &[".AppleSystemUIFontMonospaced", "SF Mono"];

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
    // A family that isn't installed resolves to the text system's fallback font.
    let ts = cx.text_system();
    let missing = ts.resolve_font(&gpui::font("review-font-that-is-not-installed"));
    let mono = MONO_FAMILIES.iter().copied().find(|f| ts.resolve_font(&gpui::font(*f)) != missing);
    gpui_component::Theme::update(cx, |t| {
        t.font_size = px(f32::from(UI_SIZE) / 0.875);
        t.mono_font_size = CODE_SIZE;
        if let Some(mono) = mono {
            t.mono_font_family = mono.into();
        }
    });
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
pub fn watch_list_width<V: 'static>(list: &gpui::ListState, seen: gpui::Pixels, view: gpui::WeakEntity<V>) -> impl gpui::IntoElement {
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
    gpui_component::h_flex().flex_none().p(px(2.)).gap(px(2.)).rounded_lg().bg(p.track)
}

/// One option in a [`track`]: raised when `selected`, dimmed when not `enabled`. In a toggle
/// group several can be selected at once.
pub fn segment(id: &'static str, label: &'static str, selected: bool, enabled: bool, tip: impl Into<SharedString>, cx: &App) -> gpui::Stateful<gpui::Div> {
    segment_base(id, label, None, selected, enabled, tip.into(), selected, cx)
}

/// A [`segment`] whose raised background is drawn only when `raised`: a sliding switch draws
/// its own block underneath instead.
#[allow(clippy::too_many_arguments)]
fn segment_base(id: &'static str, label: &'static str, icon: Option<&'static str>, selected: bool, enabled: bool, tip: SharedString, raised: bool, cx: &App) -> gpui::Stateful<gpui::Div> {
    use gpui::prelude::FluentBuilder as _;
    use gpui::{InteractiveElement as _, ParentElement as _, StatefulInteractiveElement as _, Styled as _};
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
        .when(!selected && enabled, |d| d.text_color(p.muted).cursor_pointer().hover(|s| s.text_color(p.fg)))
        .when(!enabled, |d| d.text_color(p.muted.opacity(0.5)))
        .when(!tip.is_empty(), |d| d.tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)))
        // An SVG is drawn in its own colour, not the text's: brighter when chosen or hovered.
        .when_some(icon, |d, icon| {
            let group: SharedString = format!("seg-{id}").into();
            let color = if selected { p.fg } else if enabled { p.muted } else { p.muted.opacity(0.5) };
            d.group(group.clone()).px_1p5().child(gpui::svg().path(icon).size(px(14.)).flex_none().text_color(color).group_hover(group, move |s| s.text_color(if enabled { p.fg } else { color })))
        })
        .when(!label.is_empty(), |d| d.child(label))
}
