//! Drawing the picker.

use super::open::Chosen;
use super::{ReviewPicker, Row, Tab};
use crate::cli::Target;
use crate::ui::app::modal_layer;
use crate::ui::badge::Badge;
use crate::ui::settings::Section;
use crate::ui::window_controls::{Side, TRAFFIC_LIGHTS_INSET, in_title_bar, window_controls};
use crate::ui::*;
use crate::{config, projects, session, util};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::ButtonVariants as _;
use gpui_component::input::Input;
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::spinner::Spinner;
use gpui_component::{Disableable as _, Sizable as _, h_flex, v_flex, v_virtual_list};
use std::ops::Range;

pub(super) const ROW_HEIGHT: Pixels = px(46.);
pub(super) const HEADING_HEIGHT: Pixels = px(30.);

impl ReviewPicker {
    fn render_row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let p = palette(cx);
        let selected = self.selected_row() == Some(ix);
        let r = match self.rows.get(ix) {
            Some(Row::Review(r)) => r,
            Some(Row::Cloned) => return heading(&p).child("On this computer").into_any_element(),
            Some(Row::NotCloned { count, open }) => {
                return self.render_not_cloned(*count, *open, selected, cx);
            }
            None => return div().into_any_element(),
        };
        let badge = Badge::of("open", r.draft, None);
        let target = r.target.clone();
        let note = if self.lacks_clone(&r.target, cx) {
            " · not cloned"
        } else {
            ""
        };
        // Before the author, as it says which project it is and a long line is cut off.
        let on = self
            .fetched
            .host_note(&r.target)
            .map_or_else(String::new, |host| format!(" · {host}"));
        let by = if r.author.is_empty() {
            String::new()
        } else {
            format!(" · {}", r.author)
        };
        h_flex()
            .id(("review", ix))
            .debug_selector(|| format!("review:{}", r.target.key()))
            .w_full()
            .h(ROW_HEIGHT)
            .px_3()
            .gap_3()
            .rounded_md()
            .cursor_pointer()
            .when(selected, |d| d.bg(p.highlight))
            .when(!selected, |d| d.hover(|s| s.bg(p.hover)))
            .child(icons::icon(badge.icon(), badge.color(&p), px(14.)))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .w_full()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_color(p.fg)
                            .child(r.title.clone()),
                    )
                    .child(
                        div()
                            .w_full()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_size(LABEL_SIZE)
                            .text_color(p.muted)
                            .child(format!(
                                "{}{}{on}{by}{note}",
                                r.target.project,
                                r.target.label()
                            )),
                    ),
            )
            .when(r.draft, |d| d.child(app::tag("Draft", p.muted, cx)))
            .child(
                div()
                    .flex_none()
                    .text_size(LABEL_SIZE)
                    .text_color(p.muted)
                    .child(util::human_time_ago(r.created_at)),
            )
            .on_click(cx.listener(move |p, _, window, cx| {
                if p.chosen.is_none() {
                    p.choose(target.clone(), window, cx);
                }
            }))
            .into_any_element()
    }

    fn render_not_cloned(
        &self,
        count: usize,
        open: bool,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = palette(cx);
        let no_folders = projects::get(cx).folders.is_empty();
        heading(&p)
            .id("not-cloned")
            .debug_selector(|| "not-cloned".into())
            .rounded_md()
            .cursor_pointer()
            .when(selected, |d| d.bg(p.highlight))
            .hover(|s| s.text_color(p.fg))
            .child(icons::chevron(open, p.muted))
            .child("Not cloned")
            .child(div().flex_1().text_color(p.subtle).child(count.to_string()))
            // Until they say where their clones are, some of these may be among them.
            .when(no_folders, |d| {
                d.child(
                    inline_button("reviews-add", "Add folder of clones…")
                        .debug_selector(|| "reviews-add".into())
                        .outline()
                        .on_click(cx.listener(|p, _, window, cx| {
                            cx.stop_propagation();
                            p.add_projects(window, cx)
                        })),
                )
            })
            .on_click(cx.listener(|p, _, _, cx| p.toggle_not_cloned(cx)))
            .into_any_element()
    }

    /// The switch between the lists.
    fn render_switch(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let cloning = matches!(self.chosen, Some(Chosen::Cloning(..)));
        let choice = |(ix, tab): (usize, Tab)| {
            let (id, label, tip) = match tab {
                Tab::ForReview => (
                    "list-for-review",
                    "For review",
                    "Waiting for your review".into(),
                ),
                Tab::Mine => ("list-mine", "Mine", "Opened by you".into()),
                Tab::All => ("list-all", "All", "Everything open in your projects".into()),
                Tab::Here => (
                    "list-here",
                    "Repository",
                    format!("Everything open in {}", self.fetched.here_name()),
                ),
            };
            let key = if cfg!(target_os = "macos") {
                "⌘"
            } else {
                "Ctrl+"
            };
            switch::Choice {
                id,
                label,
                icon: None,
                enabled: !cloning,
                tip: format!("{tip} ({key}{})", ix + 1).into(),
                on_click: Box::new(cx.listener(move |p, _, _, cx| p.show_tab(tab, cx))),
            }
        };
        let tabs = self.tabs();
        let selected = tabs.iter().position(|&t| t == self.tab).unwrap_or(0);
        let choices = tabs.into_iter().enumerate().map(choice).collect();
        in_title_bar(switch::sliding(
            cx.entity_id(),
            "reviews",
            selected,
            choices,
            cx,
        ))
        // Not a drag of the title bar underneath.
        .on_mouse_down(MouseButton::Left, |_, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
        })
    }

    fn render_list(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .relative()
            .size_full()
            .child(
                v_virtual_list(
                    cx.entity(),
                    "reviews",
                    self.heights.clone(),
                    |p, range: Range<usize>, _, cx| {
                        range.map(|ix| p.render_row(ix, cx)).collect::<Vec<_>>()
                    },
                )
                .track_scroll(&self.scroll)
                .size_full(),
            )
            .vertical_scrollbar(&self.scroll)
            .into_any_element()
    }

    fn render_cloning(&self, target: &Target, cx: &mut Context<Self>) -> AnyElement {
        let p = palette(cx);
        let review = format!("{}{}", target.project, target.label());
        centered()
            .debug_selector(|| "cloning".into())
            .child(Spinner::new().with_size(px(20.)).color(p.muted))
            .child(
                div()
                    .text_size(TITLE_SIZE)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("Cloning {}…", target.project)),
            )
            .child(
                div()
                    .max_w(px(480.))
                    .text_center()
                    .text_color(p.muted)
                    .child(format!(
                        "{review} opens once it’s done, which can take a few minutes."
                    )),
            )
            .child(
                div().pt_2().child(
                    action_button("cloning-cancel", "Cancel")
                        .debug_selector(|| "cloning-cancel".into())
                        .outline()
                        .on_click(cx.listener(|p, _, window, cx| p.dismiss(window, cx))),
                ),
            )
            .into_any_element()
    }

    fn render_question(
        &self,
        target: &Target,
        error: Option<SharedString>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = palette(cx);
        let dest = config::shorten(&session::clone_dest(target));
        centered()
            .child(div().text_size(TITLE_SIZE).font_weight(FontWeight::SEMIBOLD).child(format!("Clone {}?", target.project)))
            .child(
                div()
                    .max_w(px(480.))
                    .text_center()
                    .text_color(p.muted)
                    .child(format!("It isn’t among your projects yet. The clone goes to {dest} and fetches the contents of files as they are needed. If you have one already, choose its folder.")),
            )
            .children(error.map(|e| div().debug_selector(|| "clone-error".into()).max_w(px(480.)).text_center().text_color(p.pending).child(e)))
            .child(
                h_flex()
                    .pt_2()
                    .gap_2()
                    .child(action_button("clone-cancel", "Cancel").debug_selector(|| "clone-cancel".into()).outline().on_click(cx.listener(|p, _, window, cx| p.dismiss(window, cx))))
                    .child(action_button("clone-choose", "Choose folder…").debug_selector(|| "clone-choose".into()).outline().on_click(cx.listener(|p, _, window, cx| p.choose_clone(window, cx))))
                    .child(action_button("clone", "Clone").debug_selector(|| "clone".into()).primary().on_click(cx.listener(|p, _, window, cx| p.clone_and_open(window, cx)))),
            )
            .into_any_element()
    }

    fn key_down(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        if self.settings.is_some() {
            return;
        }
        match ev.keystroke.key.as_str() {
            "up" => self.move_selection(-1, cx),
            "down" => self.move_selection(1, cx),
            "pageup" => self.move_selection(-8, cx),
            "pagedown" => self.move_selection(8, cx),
            _ => {
                let (held, mapper) = (Modifiers::secondary_key(cx), cx.keyboard_mapper());
                let ix = number_key(&ev.keystroke, held, |key, by_place| {
                    KeybindingKeystroke::new_with_mapper(key, by_place, mapper.as_ref())
                });
                let Some(ix) = ix else { return };
                if let Some(&tab) = self.tabs().get(ix) {
                    self.show_tab(tab, cx);
                }
                cx.stop_propagation();
            }
        }
    }
}

/// Which of the number keys was pressed with `held`, from 0, for the tabs. That goes by the place of
/// the key, as gpui knows it for the layout in use: on a Czech keyboard, say, those keys type digits
/// only with Shift. The digits themselves count too, such as on a number pad.
fn number_key(
    pressed: &Keystroke,
    held: Modifiers,
    map: impl Fn(Keystroke, bool) -> KeybindingKeystroke,
) -> Option<usize> {
    (0..Tab::ALL.len()).find(|ix| {
        let key = Keystroke {
            modifiers: held,
            key: (ix + 1).to_string(),
            key_char: None,
        };
        [true, false]
            .into_iter()
            .any(|by_place| pressed.should_match(&map(key.clone(), by_place)))
    })
}

fn heading(p: &Palette) -> Div {
    h_flex()
        .w_full()
        .h(HEADING_HEIGHT)
        .px_3()
        .gap_1()
        .text_size(LABEL_SIZE)
        .text_color(p.muted)
}

fn centered() -> Div {
    v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .gap_2()
        .p_4()
}

impl Render for ReviewPicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let (problems, limits) = (self.problems(cx), self.limits());
        let cloning = matches!(self.chosen, Some(Chosen::Cloning(..)));
        let waiting = self.fetched.waiting_for(self.tab);
        let content = match (&self.chosen, self.placeholder()) {
            (Some(Chosen::AskToClone(target, _, error)), _) => {
                self.render_question(target, error.clone(), cx)
            }
            (Some(Chosen::Cloning(target, _)), _) => self.render_cloning(target, cx),
            (_, Some((heading, more))) => centered()
                .debug_selector(|| "reviews-placeholder".into())
                .child(div().font_weight(FontWeight::MEDIUM).child(heading))
                .when(!more.is_empty(), |d| {
                    d.child(
                        div()
                            .max_w(px(480.))
                            .text_center()
                            .text_color(p.muted)
                            .child(more),
                    )
                })
                .into_any_element(),
            _ => self.render_list(cx),
        };
        let status = self.status(waiting.as_deref());
        let inset = cfg!(target_os = "macos") && !window.is_fullscreen();
        v_flex()
            .id("review-picker")
            // The shortcuts of a review's window, for those that make sense here too.
            .key_context(CONTEXT)
            .size_full()
            .bg(p.bg)
            .text_color(p.fg)
            .text_size(UI_SIZE)
            .on_action(cx.listener(|p, _: &Dismiss, window, cx| p.dismiss(window, cx)))
            .on_action(|_: &CloseTab, window, _| window.remove_window())
            .on_action(cx.listener(|p, _: &OpenSettings, window, cx| {
                p.open_settings(Section::General, window, cx)
            }))
            .on_action(cx.listener(|p, _: &Refresh, _, cx| p.refresh(cx)))
            .on_key_down(cx.listener(|p, ev, _, cx| p.key_down(ev, cx)))
            .child(
                self.drag
                    .area(
                        h_flex()
                            .h(px(44.))
                            .flex_none()
                            .px_4()
                            .when(inset, |d| d.pl(TRAFFIC_LIGHTS_INSET))
                            .gap_3(),
                    )
                    .children(window_controls(Side::Left, window, cx))
                    // Not before its choices are known, so that they don't move.
                    .when(!self.fetched.locating, |d| d.child(self.render_switch(cx)))
                    .child(div().flex_1())
                    .children(window_controls(Side::Right, window, cx)),
            )
            .child(
                div()
                    .flex_none()
                    .px_4()
                    .pb_3()
                    // There is no list to filter. It keeps the focus, for Escape.
                    .when(cloning, |d| d.opacity(0.5))
                    .child(Input::new(&self.input).readonly(cloning)),
            )
            .child(div().flex_1().min_h_0().px_2().child(content))
            .when(!problems.is_empty() || !limits.is_empty(), |d| {
                d.child(
                    v_flex()
                        .debug_selector(|| "reviews-problems".into())
                        .flex_none()
                        .px_4()
                        .py_2()
                        .gap_1()
                        .border_t_1()
                        .border_color(p.border)
                        .text_color(p.pending)
                        .children(problems.into_iter().map(|e| div().w_full().child(e)))
                        .children(limits.into_iter().map(|e| {
                            div()
                                .w_full()
                                .text_size(LABEL_SIZE)
                                .text_color(p.muted)
                                .child(e)
                        })),
                )
            })
            .child(
                h_flex()
                    .h(px(36.))
                    .flex_none()
                    .px_4()
                    .border_t_1()
                    .border_color(p.border)
                    .text_size(LABEL_SIZE)
                    .text_color(p.muted)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(status),
                    )
                    .gap_2()
                    .child(
                        inline_button("reviews-projects", "Projects…")
                            .debug_selector(|| "reviews-projects".into())
                            .outline()
                            .on_click(cx.listener(|p, _, window, cx| {
                                p.open_settings(Section::Projects, window, cx)
                            })),
                    )
                    .child(
                        inline_button("reviews-refresh", "Refresh")
                            .debug_selector(|| "reviews-refresh".into())
                            .outline()
                            .tooltip(keys::hint("Look again", &Refresh, cx))
                            .disabled(waiting.is_some())
                            .on_click(cx.listener(|p, _, _, cx| p.refresh(cx))),
                    ),
            )
            .children(self.settings.clone().map(|s| {
                modal_layer(
                    s.into_any_element(),
                    cx.listener(|p, _, window, cx| p.close_settings(window, cx)),
                )
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What gpui makes of a shortcut's key on a Czech keyboard.
    fn czech(mut key: Keystroke, by_place: bool) -> KeybindingKeystroke {
        if by_place && let Some(ix) = ["1", "2", "3", "4"].iter().position(|k| *k == key.key) {
            key.key = ["+", "ě", "š", "č"][ix].into();
        }
        KeybindingKeystroke::from_keystroke(key)
    }

    #[::core::prelude::v1::test]
    fn number_keys_go_by_their_place() {
        let held = Modifiers::command();
        let press = |key: &str, modifiers| Keystroke {
            modifiers,
            key: key.into(),
            key_char: None,
        };
        for (ix, key) in ["+", "ě", "š", "č"].into_iter().enumerate() {
            let digit = (ix + 1).to_string();
            assert_eq!(number_key(&press(key, held), held, czech), Some(ix));
            assert_eq!(number_key(&press(&digit, held), held, czech), Some(ix));
            assert_eq!(
                number_key(&press(&digit, held), held, |key, _| {
                    KeybindingKeystroke::from_keystroke(key)
                }),
                Some(ix)
            );
        }
        assert_eq!(number_key(&press("ř", held), held, czech), None);
        assert_eq!(
            number_key(&press("ě", Modifiers::none()), held, czech),
            None,
            "typed in the filter"
        );
    }
}
