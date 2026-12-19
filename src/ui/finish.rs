//! "Finish review" dialog: optional summary plus Comment / Approve / Request changes.

use super::app::ReviewApp;
use super::*;
use crate::forge::ReviewOutcome;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::ButtonVariants as _;
use gpui_component::input::{Textarea, TextareaState};
use gpui_component::{ActiveTheme as _, h_flex, v_flex};

pub struct FinishReviewModal {
    app: WeakEntity<ReviewApp>,
    pending: usize,
    supports_request_changes: bool,
    outcome: ReviewOutcome,
    summary: Entity<TextareaState>,
}

impl FinishReviewModal {
    pub fn new(
        app: WeakEntity<ReviewApp>,
        pending: usize,
        supports_request_changes: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let summary = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(4, 14)
                .placeholder("Summary comment (optional, markdown)")
        });
        summary.update(cx, |s, cx| s.focus(window, cx));
        Self {
            app,
            pending,
            supports_request_changes,
            outcome: ReviewOutcome::Comment,
            summary,
        }
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        // Already submitting: the button still takes clicks.
        if self
            .app
            .upgrade()
            .is_some_and(|a| a.read(cx).busy.is_some())
        {
            return;
        }
        let text = self.summary.read(cx).value().to_string();
        let outcome = self.outcome;
        if outcome == ReviewOutcome::Comment && self.pending == 0 && text.trim().is_empty() {
            return;
        }
        let _ = self
            .app
            .update(cx, |app, cx| app.submit_review(outcome, text, cx));
    }
}

impl Render for FinishReviewModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let option = |id: &'static str,
                      outcome: ReviewOutcome,
                      title: &'static str,
                      desc: &'static str,
                      this: &Self,
                      cx: &mut Context<Self>| {
            let selected = this.outcome == outcome;
            h_flex()
                .id(id)
                .debug_selector(move || id.into())
                .gap_3()
                .p_2()
                .rounded_md()
                .border_1()
                .border_color(if selected { p.accent } else { p.border })
                .when(selected, |d| d.bg(p.highlight))
                .cursor_pointer()
                .child(div().child(if selected { "◉" } else { "○" }))
                .child(
                    v_flex()
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                        .child(div().text_size(UI_SIZE).text_color(p.muted).child(desc)),
                )
                .on_click(cx.listener(move |m, _, _, cx| {
                    m.outcome = outcome;
                    cx.notify();
                }))
        };
        let pending = self.pending;
        let busy = self
            .app
            .upgrade()
            .is_some_and(|a| a.read(cx).busy.is_some());
        v_flex()
            .w(px(560.))
            .p_4()
            .gap_3()
            .bg(cx.theme().popover)
            .border_1()
            .border_color(p.border)
            .rounded_lg()
            .shadow_lg()
            .child(
                div()
                    .text_size(TITLE_SIZE)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Finish review"),
            )
            .child(
                div()
                    .text_size(UI_SIZE)
                    .text_color(p.muted)
                    .child(if pending > 0 {
                        format!(
                            "{pending} pending comment{} will be published.",
                            if pending == 1 { "" } else { "s" }
                        )
                    } else {
                        "No pending comments.".to_string()
                    }),
            )
            .child(
                div()
                    .border_1()
                    .border_color(p.border)
                    .rounded_md()
                    .child(Textarea::new(&self.summary).bordered(false)),
            )
            .child(option(
                "o-comment",
                ReviewOutcome::Comment,
                "Comment",
                "Publish feedback without an explicit verdict.",
                self,
                cx,
            ))
            .child(option(
                "o-approve",
                ReviewOutcome::Approve,
                "Approve",
                "Approve these changes.",
                self,
                cx,
            ))
            .when(self.supports_request_changes, |d| {
                d.child(option(
                    "o-request",
                    ReviewOutcome::RequestChanges,
                    "Request changes",
                    "Changes must be addressed before merging.",
                    self,
                    cx,
                ))
            })
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        action_button("f-cancel", "Cancel")
                            .debug_selector(|| "finish-cancel".into())
                            .outline()
                            .on_click(cx.listener(|m, _, window, cx| {
                                let _ = m.app.update(cx, |app, cx| app.close_finish(window, cx));
                            })),
                    )
                    .child(
                        action_button_busy("f-submit", "Submit review", busy)
                            .debug_selector(|| "finish-submit".into())
                            .primary()
                            .on_click(cx.listener(|m, _, _, cx| m.submit(cx))),
                    ),
            )
    }
}
