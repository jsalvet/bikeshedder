//! The user's projects: the folders their clones are in, and what was found there.

use super::{icon_button, note};
use crate::config;
use crate::projects::{self, Projects as Known};
use crate::ui::*;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::{Disableable as _, h_flex, v_flex};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub struct Projects {
    /// Folders and clones that are gone.
    missing: HashSet<PathBuf>,
    /// What adding a folder did, or why it failed.
    result: Option<Result<SharedString, SharedString>>,
    adding: Option<Task<()>>,
    show_removed: bool,
    _look: Task<()>,
    _changed: Subscription,
}

impl Projects {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let changed = cx.observe_global::<Known>(|s, cx| s.find_missing(cx));
        Self {
            missing: HashSet::new(),
            result: None,
            adding: None,
            show_removed: false,
            _look: Task::ready(()),
            _changed: changed,
        }
    }

    pub fn find_missing(&mut self, cx: &mut Context<Self>) {
        let known = projects::get(cx);
        let paths: Vec<PathBuf> = known
            .clones
            .values()
            .chain(&known.folders)
            .cloned()
            .collect();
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
                    Ok(0) => Ok("Nothing new there.".into()),
                    Ok(1) => Ok("Found 1 project.".into()),
                    Ok(n) => Ok(format!("Found {n} projects.").into()),
                    Err(e) => Err(format!("{e:#}.").into()),
                });
                projects::reload(cx);
                cx.notify();
            });
        }));
        self.result = None;
        cx.notify();
    }

    /// A path, and whether there is still something at it.
    fn path(&self, path: &Path, color: Hsla, p: &Palette) -> Div {
        let missing = self.missing.contains(path);
        let text = config::shorten(path);
        div()
            .truncate()
            .text_color(if missing { p.pending } else { color })
            .child(if missing {
                format!("{text} is gone")
            } else {
                text
            })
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
        let small = || div().text_size(LABEL_SIZE).text_color(p.muted);
        let title = |name: &'static str, about: &'static str| {
            v_flex()
                .flex_1()
                .min_w_0()
                .child(name)
                .child(small().child(about))
        };

        let folders = known.folders.iter().map(|folder| {
            let (count, path) = (known.count_in(folder), folder.clone());
            let shown = config::shorten(folder);
            h_flex()
                .debug_selector(|| format!("folder:{shown}"))
                .gap_3()
                .child(self.path(folder, p.fg, &p).flex_1().min_w_0())
                .child(small().flex_none().child(if count == 1 {
                    "1 project".into()
                } else {
                    format!("{count} projects")
                }))
                .child(
                    icon_button(
                        format!("folder-remove:{shown}"),
                        icons::CROSS,
                        "Stop looking there. Your files stay",
                        cx,
                    )
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.result = None;
                        projects::remove_folder(&path, cx);
                    })),
                )
        });
        let add = action_button("projects-add", "Add folder…")
            .debug_selector(|| "projects-add".into())
            .outline()
            .disabled(self.adding.is_some())
            .on_click(cx.listener(|s, _, _, cx| s.add(cx)));

        let row = |key: &String, clone: &PathBuf| {
            let (host, project) = key.split_once('/').unwrap_or(("", key));
            h_flex()
                .debug_selector(|| format!("project:{key}"))
                .gap_3()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().child(project.to_string()))
                        .child(self.path(clone, p.muted, &p).text_size(LABEL_SIZE)),
                )
                .child(small().flex_none().child(host.to_string()))
        };
        let rows = known.clones.iter().map(|(key, clone)| {
            let name = key.clone();
            row(key, clone).child(
                icon_button(
                    format!("project-remove:{key}"),
                    icons::CROSS,
                    "Take it off the list. Your files stay",
                    cx,
                )
                .on_click(cx.listener(move |_, _, _, cx| projects::remove(&name, cx))),
            )
        });
        let removed = (!known.removed.is_empty()).then(|| {
            let open = self.show_removed;
            let title = h_flex()
                .id("projects-removed")
                .debug_selector(|| "projects-removed".into())
                .gap_1()
                .cursor_pointer()
                .text_size(LABEL_SIZE)
                .text_color(p.muted)
                .hover(|s| s.text_color(p.fg))
                .child(icons::chevron(open, p.muted))
                .child("Removed")
                .child(
                    div()
                        .text_color(p.subtle)
                        .child(known.removed.len().to_string()),
                )
                .on_click(cx.listener(|s, _, _, cx| {
                    s.show_removed = !s.show_removed;
                    cx.notify();
                }));
            let rows = known.removed.iter().filter(|_| open).map(|(key, clone)| {
                let name = key.clone();
                row(key, clone).child(
                    icon_button(
                        format!("project-restore:{key}"),
                        icons::RESET,
                        "Put it back on the list",
                        cx,
                    )
                    .on_click(cx.listener(move |_, _, _, cx| projects::restore(&name, cx))),
                )
            });
            v_flex().gap_3().child(title).children(rows)
        });

        v_flex()
            .gap_4()
            .child(
                h_flex()
                    .gap_4()
                    .child(title(
                        "Folders",
                        "Where you keep your code. New clones there are found too.",
                    ))
                    .child(div().flex_none().child(add)),
            )
            .children(self.result.clone().map(|r| {
                let failed = r.is_err();
                note(r.unwrap_or_else(|e| e), failed, &p)
            }))
            .when(!known.folders.is_empty(), |d| {
                d.child(v_flex().gap_2().children(folders))
            })
            .child(div().h(px(1.)).w_full().flex_none().bg(p.border))
            .child(title(
                "Projects",
                "They come first under All when you pick a review. One you review joins them.",
            ))
            .when(!known.clones.is_empty(), |d| {
                d.child(v_flex().gap_3().children(rows))
            })
            .children(removed)
    }
}
