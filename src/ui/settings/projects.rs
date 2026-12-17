//! The user's projects: what All lists in the review picker, and which clones reviews use.

use super::{icon_button, note};
use crate::projects;
use crate::ui::*;
use crate::{config, projects::Projects as Known};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::{Disableable as _, h_flex, v_flex};
use std::collections::HashSet;
use std::path::PathBuf;

pub struct Projects {
    /// Those whose clone is gone.
    missing: HashSet<PathBuf>,
    /// What adding a folder did, or why it failed.
    result: Option<Result<SharedString, SharedString>>,
    adding: Option<Task<()>>,
    _look: Task<()>,
    _changed: Subscription,
}

impl Projects {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let changed = cx.observe_global::<Known>(|s, cx| s.look(cx));
        Self {
            missing: HashSet::new(),
            result: None,
            adding: None,
            _look: Task::ready(()),
            _changed: changed,
        }
    }

    /// Read the list again and look for its clones.
    pub fn look(&mut self, cx: &mut Context<Self>) {
        let paths: Vec<PathBuf> = projects::get(cx).0.values().cloned().collect();
        let found = cx
            .background_executor()
            .spawn(async move { paths.into_iter().filter(|p| !p.exists()).collect() });
        self._look = cx.spawn(async move |this, cx| {
            let missing = found.await;
            let _ = this.update(cx, |s, cx| {
                s.missing = missing;
                cx.notify();
            });
        });
        cx.notify();
    }

    pub fn add(&mut self, cx: &mut Context<Self>) {
        let folder = choose_folder("Add", cx);
        self.adding = Some(cx.spawn(async move |this, cx| {
            let result = match folder.await {
                Ok(Some(folder)) => Some(
                    cx.background_executor()
                        .spawn(async move { projects::add(&folder) })
                        .await,
                ),
                Ok(None) => None,
                Err(e) => Some(Err(e)),
            };
            let _ = this.update(cx, |s, cx| {
                s.adding = None;
                s.result = result.map(|added| match added {
                    Ok(0) => Ok("Those are on the list already.".into()),
                    Ok(1) => Ok("Added 1 project.".into()),
                    Ok(n) => Ok(format!("Added {n} projects.").into()),
                    Err(e) => Err(format!("{e:#}.").into()),
                });
                projects::reload(cx);
                cx.notify();
            });
        }));
        self.result = None;
        cx.notify();
    }
}

/// Ask the user for a folder. `None` if they choose none.
pub fn choose_folder(prompt: &'static str, cx: &App) -> Task<anyhow::Result<Option<PathBuf>>> {
    let chosen = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some(prompt.into()),
    });
    // The dialog going away without an answer is none, too.
    cx.foreground_executor().spawn(async move {
        Ok(chosen
            .await
            .unwrap_or(Ok(None))?
            .and_then(|paths| paths.into_iter().next()))
    })
}

impl Render for Projects {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let known = projects::get(cx).clone();
        let rows = known.0.iter().map(|(key, clone)| {
            let (host, project) = key.split_once('/').unwrap_or(("", key));
            let missing = self.missing.contains(clone);
            let path = if missing {
                format!("{} is gone", config::shorten(clone))
            } else {
                config::shorten(clone)
            };
            let name = key.clone();
            h_flex()
                .debug_selector(|| format!("project:{key}"))
                .gap_3()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().child(project.to_string()))
                        .child(
                            div()
                                .truncate()
                                .text_size(LABEL_SIZE)
                                .text_color(if missing { p.pending } else { p.muted })
                                .child(path),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(LABEL_SIZE)
                        .text_color(p.muted)
                        .child(host.to_string()),
                )
                .child(
                    icon_button(
                        format!("project-remove:{key}"),
                        icons::CROSS,
                        "Take it off the list. The clone stays",
                        cx,
                    )
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.result = None;
                        projects::remove(&name, cx);
                    })),
                )
        });
        let add = action_button("projects-add", "Add folder…")
            .debug_selector(|| "projects-add".into())
            .outline()
            .disabled(self.adding.is_some())
            .on_click(cx.listener(|s, _, _, cx| s.add(cx)));
        let about = "What “All” lists when you pick a review. Add a clone, or a folder with several. Projects you open a review of are added by themselves.";
        v_flex()
            .gap_4()
            .child(
                h_flex()
                    .gap_4()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child("Your projects")
                            .child(div().text_size(LABEL_SIZE).text_color(p.muted).child(about)),
                    )
                    .child(div().flex_none().child(add)),
            )
            .children(self.result.clone().map(|r| {
                let failed = r.is_err();
                note(r.unwrap_or_else(|e| e), failed, &p)
            }))
            .when(!known.0.is_empty(), |d| {
                d.child(v_flex().gap_3().children(rows))
            })
    }
}
