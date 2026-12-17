//! The disk space that reviews take, and giving back that of finished ones.

use super::note;
use crate::cleanup::{self, State, Worktree, human_size};
use crate::forge::listing::Services;
use crate::ui::*;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::ButtonVariants as _;
use gpui_component::{Disableable as _, h_flex, v_flex};
use std::sync::Arc;

pub struct Disk {
    platform: Arc<dyn Services>,
    /// What there is, once measured.
    used: Option<Used>,
    step: Step,
    /// What cleaning up did, or why it failed.
    result: Option<Result<SharedString, SharedString>>,
    _measure: Task<()>,
}

struct Used {
    reviews: Vec<(Worktree, u64)>,
    clones: u64,
}

enum Step {
    Idle,
    Busy(&'static str, #[allow(dead_code)] Task<()>),
    /// Whether to remove these: each with its state and size.
    Ask(Vec<(Worktree, String, u64)>),
}

impl Disk {
    pub fn new(platform: Arc<dyn Services>) -> Self {
        Self {
            platform,
            used: None,
            step: Step::Idle,
            result: None,
            _measure: Task::ready(()),
        }
    }

    pub fn measure(&mut self, cx: &mut Context<Self>) {
        let used = cx.background_executor().spawn(async {
            let reviews = cleanup::worktrees().into_iter().map(|w| {
                let size = cleanup::size(&w.dir);
                (w, size)
            });
            Used {
                reviews: reviews.collect(),
                clones: cleanup::clones_size(),
            }
        });
        self._measure = cx.spawn(async move |this, cx| {
            let used = used.await;
            let _ = this.update(cx, |d, cx| {
                d.used = Some(used);
                cx.notify();
            });
        });
    }

    /// Find the finished reviews, and ask before removing them.
    fn check(&mut self, cx: &mut Context<Self>) {
        let Some(used) = &self.used else { return };
        let (reviews, platform) = (used.reviews.clone(), self.platform.clone());
        let checked = cx
            .background_executor()
            .spawn(async move { check(reviews, platform.as_ref()) });
        self.result = None;
        self.step = Step::Busy(
            "Checking which reviews are finished…",
            cx.spawn(async move |this, cx| {
                let (finished, failed) = checked.await;
                let _ = this.update(cx, |d, cx| {
                    let some_failed = (failed > 0)
                        .then(|| format!("Couldn’t check {failed} of them. They stay."));
                    if finished.is_empty() {
                        d.step = Step::Idle;
                        d.result = Some(some_failed.map_or_else(
                            || {
                                Ok("Nothing to clean up: no review here is merged or closed."
                                    .into())
                            },
                            |e| Err(e.into()),
                        ));
                    } else {
                        d.step = Step::Ask(finished);
                        d.result = some_failed.map(|e| Err(e.into()));
                    }
                    cx.notify();
                });
            }),
        );
        cx.notify();
    }

    fn remove(&mut self, cx: &mut Context<Self>) {
        let Step::Ask(finished) = std::mem::replace(&mut self.step, Step::Idle) else {
            return;
        };
        let removed = cx.background_executor().spawn(async move {
            let (mut freed, mut errors) = (0, vec![]);
            for (worktree, _, size) in finished {
                match worktree.remove() {
                    Ok(()) => freed += size,
                    Err(e) => errors.push(format!("{}: {e:#}", name(&worktree))),
                }
            }
            (freed, errors)
        });
        self.result = None;
        self.step = Step::Busy(
            "Removing…",
            cx.spawn(async move |this, cx| {
                let (freed, errors) = removed.await;
                let _ = this.update(cx, |d, cx| {
                    d.step = Step::Idle;
                    d.result = Some(if errors.is_empty() {
                        Ok(format!("Freed {}.", human_size(freed)).into())
                    } else {
                        Err(format!("Couldn’t remove {}", errors.join("; ")).into())
                    });
                    d.measure(cx);
                    cx.notify();
                });
            }),
        );
        cx.notify();
    }
}

/// The finished ones of `reviews`, and how many couldn't be checked. Asks about several at once,
/// as each takes a moment.
fn check(
    reviews: Vec<(Worktree, u64)>,
    platform: &dyn Services,
) -> (Vec<(Worktree, String, u64)>, usize) {
    let (mut finished, mut failed) = (vec![], 0);
    for some in reviews.chunks(8) {
        let states: Vec<_> = std::thread::scope(|sc| {
            let asked: Vec<_> = some
                .iter()
                .map(|(w, _)| sc.spawn(move || w.state(platform.connect(&w.target).as_ref())))
                .collect();
            asked.into_iter().map(crate::forge::join).collect()
        });
        for ((worktree, size), state) in some.iter().zip(states) {
            match state {
                Ok(State::Finished(state)) => finished.push((worktree.clone(), state, *size)),
                Ok(_) => {}
                Err(e) => {
                    log::warn!("checking {}: {e:#}", worktree.target.key());
                    failed += 1;
                }
            }
        }
    }
    (finished, failed)
}

fn name(worktree: &Worktree) -> String {
    format!("{}{}", worktree.target.project, worktree.target.label())
}

fn reviews(n: usize) -> String {
    if n == 1 {
        "1 review".into()
    } else {
        format!("{n} reviews")
    }
}

impl Render for Disk {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let small = |text: String| div().text_size(LABEL_SIZE).text_color(p.muted).child(text);
        let (used, can_clean) = match &self.used {
            None => ("Measuring…".to_string(), false),
            Some(u) if u.reviews.is_empty() && u.clones == 0 => {
                ("Reviews take no space yet.".into(), false)
            }
            Some(u) => {
                let total = u.reviews.iter().map(|(_, size)| size).sum();
                let clones = if u.clones > 0 {
                    format!(", and {} in clones the app made", human_size(u.clones))
                } else {
                    String::new()
                };
                (
                    format!(
                        "{} in {}{clones}.",
                        human_size(total),
                        reviews(u.reviews.len())
                    ),
                    u.reviews.iter().any(|(w, _)| !w.is_local()),
                )
            }
        };
        let busy = matches!(self.step, Step::Busy(..));
        let clean = action_button("disk-clean", "Clean up…")
            .debug_selector(|| "disk-clean".into())
            .outline()
            .disabled(busy || !can_clean)
            .on_click(cx.listener(|d, _, _, cx| d.check(cx)));
        let question = match &self.step {
            Step::Ask(finished) => {
                let total = finished.iter().map(|(_, _, size)| size).sum();
                let rows = finished.iter().map(|(w, state, size)| {
                    h_flex()
                        .gap_3()
                        .debug_selector(|| format!("disk:{}", w.target.key()))
                        .child(div().flex_1().min_w_0().truncate().child(name(w)))
                        .child(small(state.clone()))
                        .child(
                            div()
                                .w(px(64.))
                                .flex()
                                .justify_end()
                                .child(small(human_size(*size))),
                        )
                });
                Some(
                    v_flex()
                        .gap_2()
                        .p_3()
                        .rounded_md()
                        .border_1()
                        .border_color(p.border)
                        .child(small("These are finished. Their worktrees go, with anything you changed in them. Your own clones stay.".into()))
                        .children(rows)
                        .child(
                            h_flex()
                                .pt_1()
                                .gap_2()
                                .justify_end()
                                .child(action_button("disk-cancel", "Cancel").debug_selector(|| "disk-cancel".into()).outline().on_click(cx.listener(|d, _, _, cx| {
                                    d.step = Step::Idle;
                                    d.result = None;
                                    cx.notify();
                                })))
                                .child(action_button("disk-remove", format!("Remove {}", human_size(total))).debug_selector(|| "disk-remove".into()).primary().on_click(cx.listener(|d, _, _, cx| d.remove(cx)))),
                        ),
                )
            }
            _ => None,
        };
        v_flex()
            .gap_3()
            .child(
                h_flex()
                    .gap_4()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child("Disk space")
                            .child(small(used).debug_selector(|| "disk-used".into())),
                    )
                    .when(question.is_none(), |d| {
                        d.child(div().flex_none().child(clean))
                    }),
            )
            .children(match &self.step {
                Step::Busy(what, _) => Some(note((*what).into(), false, &p)),
                _ => self.result.clone().map(|r| {
                    let failed = r.is_err();
                    note(r.unwrap_or_else(|e| e), failed, &p)
                }),
            })
            .children(question)
    }
}
