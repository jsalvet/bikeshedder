//! The settings dialog: its sections on the left, the chosen one on the right. Changes apply
//! at once and go to the files in `util::config_dir`.

mod disk;
mod general;
mod keyboard;
pub mod projects;
mod servers;

use super::*;
use crate::config;
use crate::forge::source::ReviewSource;
use disk::Disk;
use general::General;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::ButtonVariants as _;
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme as _, h_flex, v_flex};
use keyboard::Keyboard;
use projects::Projects;
use servers::Servers;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Section {
    General,
    Projects,
    Keyboard,
    Servers,
    Disk,
}

impl Section {
    const ALL: [(Section, &'static str, &'static str); 5] = [
        (Section::General, "section-general", "General"),
        (Section::Projects, "section-projects", "Projects"),
        (Section::Keyboard, "section-keyboard", "Keyboard"),
        (Section::Servers, "section-servers", "Language servers"),
        (Section::Disk, "section-disk", "Disk space"),
    ];
}

pub type Close = Rc<dyn Fn(&mut Window, &mut App)>;

pub struct Settings {
    /// Closes the dialog, in the window that shows it.
    close: Close,
    focus: FocusHandle,
    section: Section,
    general: Entity<General>,
    projects: Entity<Projects>,
    keyboard: Entity<Keyboard>,
    servers: Entity<Servers>,
    disk: Entity<Disk>,
    scroll: ScrollHandle,
}

impl Settings {
    /// `clone` is the user's own clone of the repository under review, `files` what is in it. From
    /// the review picker, it is where `bs` runs.
    pub fn new(
        close: Close,
        section: Section,
        source: Arc<dyn ReviewSource>,
        clone: PathBuf,
        files: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let mut settings = Self {
            close,
            section,
            general: cx.new(|cx| General::new(window, cx)),
            projects: cx.new(Projects::new),
            keyboard: cx.new(|_| Keyboard::new(focus.clone())),
            disk: cx.new(|_| Disk::new(source)),
            servers: cx.new(|cx| Servers::new(clone, files, window, cx)),
            focus,
            scroll: ScrollHandle::new(),
        };
        settings.show(section, window, cx);
        settings
    }

    fn show(&mut self, section: Section, window: &mut Window, cx: &mut Context<Self>) {
        self.section = section;
        match section {
            Section::Servers => self.servers.update(cx, |s, cx| s.look(window, cx)),
            Section::Projects => {
                // Reviews that opened since may have added some.
                crate::projects::reload(cx);
                crate::projects::rescan(cx);
                self.projects.update(cx, |s, cx| s.find_missing(cx));
            }
            Section::Disk => self.disk.update(cx, |d, cx| d.measure(cx)),
            Section::General | Section::Keyboard => {}
        }
        self.scroll = ScrollHandle::new();
        cx.notify();
    }

    /// Ask for a folder of projects to add.
    pub fn add_projects(&mut self, cx: &mut Context<Self>) {
        self.projects.update(cx, |p, cx| p.add(cx));
    }

    /// Save what is typed but not entered yet, before the dialog closes.
    pub fn finish(&mut self, cx: &mut Context<Self>) {
        self.keyboard.update(cx, |k, cx| k.finish_recording(cx));
        self.servers.update(cx, |s, cx| s.save_paths(cx));
    }
}

/// A setting: what it is on the left, its control on the right, then its reset button if it
/// isn't at its default. There is room for that either way, so the controls line up.
fn setting(
    name: impl Into<SharedString>,
    about: impl Into<SharedString>,
    control: impl IntoElement,
    reset: Option<Stateful<Div>>,
    cx: &App,
) -> Div {
    let p = palette(cx);
    h_flex()
        .gap_4()
        .justify_between()
        .child(
            v_flex().flex_1().min_w_0().child(name.into()).child(
                div()
                    .text_size(LABEL_SIZE)
                    .text_color(p.muted)
                    .child(about.into()),
            ),
        )
        .child(
            h_flex()
                .flex_none()
                .gap_2()
                .child(control)
                .child(div().size(px(20.)).children(reset)),
        )
}

/// A small button with only an icon, for what can be done with a row.
fn icon_button(
    id: impl Into<SharedString>,
    icon: &'static str,
    tip: &'static str,
    cx: &App,
) -> Stateful<Div> {
    let (id, p) = (id.into(), palette(cx));
    div()
        .id(id.clone())
        .debug_selector(move || id.to_string())
        .size(px(20.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_sm()
        .cursor_pointer()
        .hover(|s| s.bg(p.hover))
        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        .child(icons::icon(icon, p.muted, px(12.)))
}

/// Puts a setting back to its default.
fn reset_button(id: impl Into<SharedString>, cx: &App) -> Stateful<Div> {
    icon_button(id, icons::RESET, "Back to the default", cx)
}

/// What a change did besides, or why it failed.
fn note(text: SharedString, error: bool, p: &Palette) -> Div {
    div()
        .debug_selector(|| "settings-note".into())
        .text_color(if error { p.warn } else { p.muted })
        .child(text)
}

/// A small box, like a key on a keyboard.
fn chip() -> Div {
    div()
        .h(px(20.))
        .px(px(6.))
        .flex()
        .items_center()
        .flex_none()
        .rounded_sm()
        .border_1()
        .text_size(LABEL_SIZE)
        .whitespace_nowrap()
}

impl Render for Settings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let (content, path): (AnyView, _) = match self.section {
            Section::General => (self.general.clone().into(), crate::settings::path()),
            Section::Projects => (self.projects.clone().into(), crate::store::path()),
            Section::Keyboard => (self.keyboard.clone().into(), keys::path()),
            Section::Servers => (self.servers.clone().into(), crate::settings::path()),
            Section::Disk => (
                self.disk.clone().into(),
                crate::util::data_dir().join("worktrees"),
            ),
        };
        let sections = Section::ALL.map(|(section, id, label)| {
            let current = section == self.section;
            div()
                .id(id)
                .debug_selector(move || id.into())
                .px_2()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .when(current, |d| d.bg(p.highlight))
                .when(!current, |d| d.text_color(p.muted).hover(|s| s.bg(p.hover)))
                .child(label)
                .on_click(cx.listener(move |s, _, window, cx| {
                    // Also takes the focus from a text field, which saves what it has.
                    s.focus.focus(window, cx);
                    s.show(section, window, cx);
                }))
        });
        // The same size in every section. It opens 80 px from the top of the window.
        let window = window.viewport_size();
        let (width, height) = (
            (window.width - px(40.)).min(px(780.)),
            (window.height - px(120.)).clamp(px(240.), px(640.)),
        );
        h_flex()
            .debug_selector(|| "settings".into())
            .key_context(SETTINGS_CONTEXT)
            .track_focus(&self.focus)
            .w(width)
            .h(height)
            .items_stretch()
            .overflow_hidden()
            .bg(cx.theme().popover)
            .border_1()
            .border_color(p.border)
            .rounded_lg()
            .shadow_lg()
            .text_size(UI_SIZE)
            // A click elsewhere ends the recording of a shortcut with the keys pressed so far.
            .capture_any_mouse_down(
                cx.listener(|s, _, _, cx| s.keyboard.update(cx, |k, cx| k.finish_recording(cx))),
            )
            .child(
                v_flex()
                    .w(px(170.))
                    .flex_none()
                    .p_3()
                    .gap_1()
                    .bg(p.hover)
                    .border_r_1()
                    .border_color(p.border)
                    .child(
                        div()
                            .px_2()
                            .pb_2()
                            .text_size(TITLE_SIZE)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Settings"),
                    )
                    .children(sections),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .child(
                                div()
                                    .id("settings-section")
                                    .debug_selector(|| "settings-section".into())
                                    .size_full()
                                    .overflow_y_scroll()
                                    .track_scroll(&self.scroll)
                                    .p_4()
                                    .child(content),
                            )
                            .vertical_scrollbar(&self.scroll),
                    )
                    .child(
                        h_flex()
                            .flex_none()
                            .px_4()
                            .py_3()
                            .gap_2()
                            .border_t_1()
                            .border_color(p.border)
                            .child({
                                let name = div()
                                    .id("settings-file")
                                    .debug_selector(|| "settings-file".into())
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(config::shorten(&path));
                                h_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .whitespace_nowrap()
                                    .text_size(LABEL_SIZE)
                                    .text_color(p.muted)
                                    .gap_1()
                                    .child("Saved in")
                                    .child(if path.exists() {
                                        name.cursor_pointer()
                                            .hover(|s| s.text_color(p.fg).underline())
                                            .tooltip(|window, cx| {
                                                Tooltip::new("Show the file").build(window, cx)
                                            })
                                            .on_click(move |_, _, cx| cx.reveal_path(&path))
                                    } else {
                                        name
                                    })
                            })
                            .child(
                                action_button("settings-done", "Done")
                                    .debug_selector(|| "settings-done".into())
                                    .primary()
                                    .on_click(cx.listener(|s, _, window, cx| {
                                        // Not from within its own update, as closing it updates it.
                                        let close = s.close.clone();
                                        window.defer(cx, move |window, cx| close(window, cx));
                                    })),
                            ),
                    ),
            )
    }
}
