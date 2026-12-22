//! The disk space that reviews take: the worktree of each, and giving it back.

use super::{icon_button, note};
use crate::cleanup::{self, State, Worktree, human_size};
use crate::forge::source::ReviewSource;
use crate::ui::badge::Badge;
use crate::ui::*;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::tooltip::Tooltip;
use gpui_component::{Disableable as _, h_flex, v_flex};
use std::path::PathBuf;
use std::sync::Arc;

pub struct Disk {
    source: Arc<dyn ReviewSource>,
    /// What there is, once measured.
    used: Option<Used>,
    /// Why some couldn't be removed.
    error: Option<SharedString>,
    _measure: Task<()>,
}

struct Used {
    /// The largest first. They stay in place as their states arrive, under the pointer.
    reviews: Vec<Review>,
    clones: u64,
}

struct Review {
    worktree: Worktree,
    size: u64,
    /// `None` until its service has answered.
    state: Option<Result<State, ()>>,
    removing: bool,
}

impl Review {
    /// Whether cleaning up removes it.
    fn is_finished(&self) -> bool {
        matches!(self.state, Some(Ok(State::Finished(_))))
    }
    fn name(&self) -> String {
        let target = &self.worktree.target;
        format!("{}{}", target.project, target.label())
    }
}

impl Disk {
    pub fn new(source: Arc<dyn ReviewSource>) -> Self {
        Self {
            source,
            used: None,
            error: None,
            _measure: Task::ready(()),
        }
    }

    /// Find the reviews and their sizes, and then ask what became of each.
    pub fn measure(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        let source = self.source.clone();
        let measured = cx.background_executor().spawn(async {
            let mut reviews: Vec<Review> = cleanup::worktrees()
                .into_iter()
                .map(|worktree| Review {
                    size: cleanup::size(&worktree.dir),
                    worktree,
                    state: None,
                    removing: false,
                })
                .collect();
            reviews.sort_by_key(|r| std::cmp::Reverse(r.size));
            Used {
                reviews,
                clones: cleanup::clones_size(),
            }
        });
        self._measure = cx.spawn(async move |this, cx| {
            let used = measured.await;
            let worktrees: Vec<_> = used.reviews.iter().map(|r| r.worktree.clone()).collect();
            let shown = this.update(cx, |d, cx| {
                d.used = Some(used);
                cx.notify();
            });
            if shown.is_err() {
                return;
            }
            // Several at once, as each takes a moment.
            for some in worktrees.chunks(8) {
                let (some, source) = (some.to_vec(), source.clone());
                let states = cx
                    .background_executor()
                    .spawn(async move { states(some, source.as_ref()) })
                    .await;
                let shown = this.update(cx, |d, cx| {
                    for (dir, state) in states {
                        if let Some(review) = d.review_mut(&dir) {
                            review.state = Some(state);
                        }
                    }
                    cx.notify();
                });
                if shown.is_err() {
                    return;
                }
            }
        });
    }

    fn review_mut(&mut self, dir: &PathBuf) -> Option<&mut Review> {
        let mut reviews = self.used.iter_mut().flat_map(|u| &mut u.reviews);
        reviews.find(|r| r.worktree.dir == *dir)
    }

    /// Remove the worktrees of the reviews that `which` picks. Goes on if the settings close.
    fn remove(&mut self, which: impl Fn(&Review) -> bool, cx: &mut Context<Self>) {
        let reviews = self.used.iter_mut().flat_map(|u| &mut u.reviews);
        let mut chosen = vec![];
        for review in reviews.filter(|r| !r.removing && which(r)) {
            review.removing = true;
            chosen.push((review.worktree.clone(), review.name()));
        }
        let removed = cx.background_executor().spawn(async move {
            let (mut gone, mut failed, mut errors) = (vec![], vec![], vec![]);
            for (worktree, name) in chosen {
                match worktree.remove() {
                    Ok(()) => gone.push(worktree.dir),
                    Err(e) => {
                        errors.push(format!("{name}: {e:#}"));
                        failed.push(worktree.dir);
                    }
                }
            }
            (gone, failed, errors)
        });
        self.error = None;
        cx.spawn(async move |this, cx| {
            let (gone, failed, errors) = removed.await;
            let _ = this.update(cx, |d, cx| {
                if let Some(used) = &mut d.used {
                    used.reviews.retain(|r| !gone.contains(&r.worktree.dir));
                }
                for dir in &failed {
                    if let Some(review) = d.review_mut(dir) {
                        review.removing = false;
                    }
                }
                // Only then: a line above the rows moves them, maybe under a click on the next one.
                d.error = (!errors.is_empty())
                    .then(|| format!("Couldn’t remove {}", errors.join("; ")).into());
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn render_review(&self, review: &Review, p: &Palette, cx: &mut Context<Self>) -> Div {
        let (target, dir) = (&review.worktree.target, review.worktree.dir.clone());
        let small = || div().flex_none().text_size(LABEL_SIZE).text_color(p.muted);
        let mut tip = None;
        let (badge, state) = match &review.state {
            _ if review.removing => (None, "Removing…"),
            Some(Ok(State::InUse)) => {
                tip = Some("Its window is open");
                (None, "In use")
            }
            _ if review.worktree.is_local() => (None, "Local"),
            None => (None, "Checking…"),
            Some(Err(())) => {
                tip = Some("Couldn’t ask its server what became of it");
                (None, "Unknown")
            }
            Some(Ok(State::Open)) => (Some(Badge::Open), Badge::Open.label()),
            Some(Ok(State::Finished(state))) => {
                let badge = Badge::of(state, false, None);
                (Some(badge), badge.label())
            }
        };
        let color = badge.map_or(p.muted, |b| b.color(p));
        let can_remove = !review.removing && !matches!(review.state, Some(Ok(State::InUse)));
        h_flex()
            .debug_selector(|| format!("disk:{}", target.key()))
            .gap_3()
            .when(review.removing, |d| d.opacity(0.5))
            // As in the header of a review. All as wide, so that the names line up.
            .child(
                h_flex()
                    .id(SharedString::from(format!("disk-state:{}", target.key())))
                    .w(px(88.))
                    .flex_none()
                    .gap_1()
                    .child(icons::icon(
                        badge.map_or(icons::PR_OPEN, Badge::icon),
                        color,
                        px(14.),
                    ))
                    .child(small().text_color(color).child(state))
                    .when_some(tip, |d, tip| {
                        d.tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                    }),
            )
            .child(
                // A long project is cut off, but not the number: that tells its reviews apart.
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().min_w_0().truncate().child(target.project.clone()))
                    .child(div().flex_none().child(target.label())),
            )
            .child(
                h_flex()
                    .w(px(72.))
                    .flex_none()
                    .justify_end()
                    .child(small().child(human_size(review.size))),
            )
            // Its place stays, so that the sizes line up.
            .child(div().size(px(20.)).flex_none().when(can_remove, |d| {
                d.child(
                    icon_button(
                        format!("disk-remove:{}", target.key()),
                        icons::TRASH,
                        "Delete this worktree, with anything you changed in it",
                        cx,
                    )
                    .on_click(cx.listener(move |d, ev: &ClickEvent, _, cx| {
                        // The second one of a double-click would be on the row that moved here.
                        if ev.click_count() == 1 {
                            d.remove(|r| r.worktree.dir == dir, cx)
                        }
                    })),
                )
            }))
    }
}

/// What became of some reviews, all asked at once, by the folders of their worktrees.
fn states(
    worktrees: Vec<Worktree>,
    source: &dyn ReviewSource,
) -> Vec<(PathBuf, Result<State, ()>)> {
    std::thread::scope(|sc| {
        let asked: Vec<_> = worktrees
            .iter()
            .map(|w| sc.spawn(move || w.state(source.connect(&w.target).as_ref())))
            .collect();
        let states = asked.into_iter().map(crate::forge::join);
        worktrees
            .iter()
            .zip(states)
            .map(|(w, state)| {
                let state = state.map_err(|e| log::warn!("checking {}: {e:#}", w.target.key()));
                (w.dir.clone(), state)
            })
            .collect()
    })
}

impl Render for Disk {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let summary = match &self.used {
            None => "Measuring…".to_string(),
            Some(u) if u.reviews.is_empty() && u.clones == 0 => "Reviews take no space yet.".into(),
            Some(u) => {
                let total = human_size(u.reviews.iter().map(|r| r.size).sum());
                let reviews = match u.reviews.len() {
                    1 => "1 review".into(),
                    n => format!("{n} reviews"),
                };
                let clones = if u.clones > 0 {
                    format!(", and {} in clones the app made", human_size(u.clones))
                } else {
                    String::new()
                };
                format!("{total} in {reviews}{clones}.")
            }
        };
        let reviews = || self.used.iter().flat_map(|u| &u.reviews);
        let finished: Vec<u64> = reviews()
            .filter(|r| r.is_finished() && !r.removing)
            .map(|r| r.size)
            .collect();
        let label = if finished.is_empty() {
            "Clean up".to_string()
        } else {
            format!("Clean up {}", human_size(finished.iter().sum()))
        };
        let clean = action_button("disk-clean", label)
            .debug_selector(|| "disk-clean".into())
            .outline()
            .tooltip("Delete the worktrees of merged and closed reviews, with anything you changed in them")
            .disabled(finished.is_empty())
            .on_click(cx.listener(|d, _, _, cx| d.remove(Review::is_finished, cx)));
        let rows: Vec<_> = reviews().map(|r| self.render_review(r, &p, cx)).collect();
        v_flex()
            .gap_3()
            .child(
                h_flex()
                    .gap_4()
                    .child(
                        v_flex().flex_1().min_w_0().child("Disk space").child(
                            div()
                                .debug_selector(|| "disk-used".into())
                                .text_size(LABEL_SIZE)
                                .text_color(p.muted)
                                .child(summary),
                        ),
                    )
                    .child(div().flex_none().child(clean)),
            )
            .children(self.error.clone().map(|e| note(e, true, &p)))
            .children(rows)
    }
}
