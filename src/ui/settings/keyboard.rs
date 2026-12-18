//! The keyboard shortcuts. Changes go to `keys.toml`.

use super::{chip, icon_button, reset_button};
use crate::ui::keys::{self, Layout, Row, Shortcut};
use crate::ui::*;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme as _, h_flex, v_flex};
use std::time::Duration;

/// How long to wait for another key after one, for shortcuts such as `g d`.
const NEXT_KEY: Duration = Duration::from_millis(1000);

pub struct Keyboard {
    /// The dialog's.
    focus: FocusHandle,
    recording: Option<Recording>,
    /// What the last change did besides, or why it failed.
    note: Option<(SharedString, bool)>,
}

/// A shortcut being pressed.
struct Recording {
    row: usize,
    /// The shortcut it replaces; `None` adds one.
    at: Option<usize>,
    keys: Vec<Keystroke>,
    /// Takes every key before the app's shortcuts see it.
    _keys: Subscription,
    _done: Option<Task<()>>,
}

impl Keyboard {
    pub fn new(focus: FocusHandle) -> Self {
        Self {
            focus,
            recording: None,
            note: None,
        }
    }

    fn record(
        &mut self,
        row: usize,
        at: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus.focus(window, cx);
        self.note = None;
        let this = cx.entity().downgrade();
        let keys = cx.intercept_keystrokes(move |ev, _, cx| {
            if this
                .update(cx, |s, cx| s.pressed(&ev.keystroke, cx))
                .is_ok()
            {
                cx.stop_propagation();
            }
        });
        self.recording = Some(Recording {
            row,
            at,
            keys: vec![],
            _keys: keys,
            _done: None,
        });
        cx.notify();
    }

    fn pressed(&mut self, key: &Keystroke, cx: &mut Context<Self>) {
        let Some(recording) = &mut self.recording else {
            return;
        };
        if key.key == "escape" && !key.modifiers.modified() {
            self.recording = None;
            cx.notify();
            return;
        }
        if Shortcut::pressed(std::slice::from_ref(key)).is_none() {
            return;
        }
        recording.keys.push(key.clone());
        recording._done = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(NEXT_KEY).await;
            let _ = this.update(cx, |s, cx| s.finish_recording(cx));
        }));
        cx.notify();
    }

    /// Use the keys pressed so far, if any.
    pub fn finish_recording(&mut self, cx: &mut Context<Self>) {
        let Some(Recording { row, at, keys, .. }) = self.recording.take() else {
            return;
        };
        if let Some(shortcut) = Shortcut::pressed(&keys).filter(|_| !keys.is_empty()) {
            let label = shortcut.label(cx.global::<keys::Keymap>().os());
            match keys::put(row, at, shortcut, cx) {
                Ok(before) => {
                    self.note = before
                        .map(|b| (format!("{label} was the shortcut for “{b}”.").into(), false))
                }
                Err(e) => self.note = Some((format!("{e:#}").into(), true)),
            }
        }
        cx.notify();
    }

    fn change(
        &mut self,
        change: impl FnOnce(&mut App) -> anyhow::Result<()>,
        cx: &mut Context<Self>,
    ) {
        self.note = change(cx).err().map(|e| (format!("{e:#}").into(), true));
        cx.notify();
    }

    fn render_row(&self, ix: usize, row: Row, cx: &mut Context<Self>) -> AnyElement {
        let p = palette(cx);
        let name = row.name;
        let recorded = self.recording.as_ref().filter(|r| r.row == ix);
        let recorder = recorded.map(|r| {
            let keys = Shortcut::pressed(&r.keys)
                .filter(|_| !r.keys.is_empty())
                .map(|k| k.label(cx.global::<keys::Keymap>().os()));
            chip()
                .debug_selector(|| "key-recorder".into())
                .border_color(cx.theme().blue)
                .text_color(if keys.is_some() { p.fg } else { p.muted })
                .child(keys.unwrap_or_else(|| "Press keys, or Esc".into()))
        });
        let replaced = recorded.and_then(|r| r.at);
        let adding = recorded.is_some_and(|r| r.at.is_none());
        let mut recorder = recorder;
        let mut chips: Vec<AnyElement> = vec![];
        for (at, key) in row.keys.into_iter().enumerate() {
            if replaced == Some(at) {
                chips.extend(recorder.take().map(IntoElement::into_any_element));
                continue;
            }
            let group = SharedString::from(format!("key:{name}:{at}"));
            chips.push(
                chip()
                    .id(group.clone())
                    .debug_selector({
                        let group = group.clone();
                        move || group.to_string()
                    })
                    .group(group.clone())
                    .relative()
                    .border_color(p.border)
                    .cursor_pointer()
                    .hover(|s| s.bg(p.hover))
                    .tooltip(|window, cx| Tooltip::new("Click to change").build(window, cx))
                    .child(key)
                    .on_click(
                        cx.listener(move |s, _, window, cx| s.record(ix, Some(at), window, cx)),
                    )
                    .child(
                        // On the chip's corner, so showing it moves nothing.
                        div()
                            .id("remove")
                            .debug_selector(move || format!("key-remove:{name}:{at}"))
                            .absolute()
                            .top(px(-6.))
                            .right(px(-6.))
                            .size(px(14.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .bg(p.fg)
                            .invisible()
                            .group_hover(group, |s| s.visible())
                            .child(icons::icon(icons::CROSS, cx.theme().popover, px(8.)))
                            .on_click(cx.listener(move |s, _, _, cx| {
                                cx.stop_propagation();
                                s.change(|cx| keys::remove(ix, at, cx), cx);
                            })),
                    )
                    .into_any_element(),
            );
        }
        chips.extend(recorder.map(IntoElement::into_any_element));
        h_flex()
            .id(name)
            .h(px(30.))
            .flex_none()
            .mx(px(-8.))
            .px_2()
            .gap_2()
            .rounded_md()
            .hover(|s| s.bg(p.hover))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(row.about),
            )
            .child(h_flex().flex_none().gap_2().children(chips))
            .child(
                h_flex()
                    .flex_none()
                    .w(px(40.))
                    .when(!adding, |d| {
                        d.child(
                            icon_button(
                                format!("key-add:{name}"),
                                icons::PLUS,
                                "Add a shortcut",
                                cx,
                            )
                            .on_click(
                                cx.listener(move |s, _, window, cx| s.record(ix, None, window, cx)),
                            ),
                        )
                    })
                    .when(row.custom, |d| {
                        d.child(
                            icon_button(
                                format!("key-reset:{name}"),
                                icons::RESET,
                                "Back to the layout’s",
                                cx,
                            )
                            .ml_auto()
                            .on_click(cx.listener(
                                move |s, _, _, cx| s.change(|cx| keys::reset(ix, cx), cx),
                            )),
                        )
                    }),
            )
            .into_any_element()
    }
}

impl Render for Keyboard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let layout = keys::layout(cx);
        let choice = |id, label, to: Layout, cx: &mut Context<Self>| switch::Choice {
            id,
            label,
            icon: None,
            enabled: true,
            tip: "The shortcuts to start from. Your own stay.".into(),
            on_click: Box::new(
                cx.listener(move |s, _, _, cx| s.change(|cx| keys::set_layout(to, cx), cx)),
            ),
        };
        let choices = vec![
            choice("layout-vscode", "VS Code", Layout::VsCode, cx),
            choice("layout-jetbrains", "JetBrains", Layout::JetBrains, cx),
            choice("layout-vim", "Vim", Layout::Vim, cx),
        ];
        let switch = switch::sliding(
            cx.entity_id(),
            "layout",
            Layout::ALL.iter().position(|l| *l == layout).unwrap_or(0),
            choices,
            cx,
        );
        let reset =
            (layout != Layout::default()).then(|| {
                reset_button("layout-reset", cx).on_click(cx.listener(|s, _, _, cx| {
                    s.change(|cx| keys::set_layout(Layout::default(), cx), cx)
                }))
            });
        let rows: Vec<AnyElement> = keys::rows(cx)
            .into_iter()
            .enumerate()
            .map(|(ix, row)| self.render_row(ix, row, cx))
            .collect();
        let note = self
            .note
            .clone()
            .or_else(|| keys::problems(cx).map(|e| (e.into(), true)));
        v_flex()
            .gap_3()
            .child(super::setting(
                "Layout",
                "The shortcuts to start from. Your own stay when you switch.",
                switch,
                reset,
                cx,
            ))
            // Above the list, where it shows however far that is scrolled.
            .children(note.map(|(note, error)| super::note(note, error, &p)))
            .child(v_flex().children(rows))
    }
}
