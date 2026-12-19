//! Comment threads, the comment composer and the MR overview, rendered inside a CodeView.

use super::app::{PendingOp, ReviewApp, tag};
use super::code_view::CodeView;
use super::*;
use crate::cli::ForgeKind;
use crate::forge::{Discussion, NewComment, Note};
use crate::markdown::{self, Segment};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::ButtonVariants as _;
use gpui_component::input::{InputEvent, Textarea, TextareaState};
use gpui_component::text::TextView;
use gpui_component::{ActiveTheme as _, Disableable as _, h_flex, v_flex};

#[derive(Clone, Debug)]
pub enum ComposerTarget {
    NewThread {
        path: String,
        old: Option<u32>,
        new: Option<u32>,
        start: Option<(Option<u32>, Option<u32>)>,
        /// Line numbers come straight from the full diff (no mapping needed).
        direct: bool,
        line_text: String,
    },
    Reply(String),
    General,
    Edit {
        disc: String,
        note: String,
    },
}

pub struct Composer {
    pub target: ComposerTarget,
    pub input: Entity<TextareaState>,
    pub preview: bool,
    /// Set while the comment is being sent (to whether it was a draft): the box stays, with
    /// a spinner, until the thread shows the result.
    pub submitting: Option<bool>,
    /// Tells this box from one opened after it: a result that arrives after its box was
    /// cancelled leaves the next box alone.
    id: u64,
    _sub: Subscription,
}

impl Composer {
    pub fn new(
        target: ComposerTarget,
        body: Option<String>,
        window: &mut Window,
        cx: &mut Context<CodeView>,
    ) -> Self {
        let placeholder = match &target {
            ComposerTarget::Reply(_) => "Reply…",
            ComposerTarget::Edit { .. } => "",
            _ => "Leave a comment (markdown)…",
        };
        let input = cx.new(|cx| {
            let mut s = TextareaState::new(window, cx)
                .auto_grow(3, 18)
                .placeholder(placeholder);
            if let Some(b) = &body {
                s = s.default_value(b.clone());
            }
            s
        });
        input.update(cx, |i, cx| i.focus(window, cx));
        let sub = cx.subscribe(&input, |v: &mut CodeView, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                v.remeasure();
                cx.notify();
            }
        });
        Self {
            target,
            input,
            preview: false,
            submitting: None,
            id: {
                static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            },
            _sub: sub,
        }
    }
}

pub fn submit(view: &mut CodeView, draft: bool, window: &mut Window, cx: &mut Context<CodeView>) {
    let Some(c) = &mut view.composer else { return };
    if c.submitting.is_some() {
        return;
    }
    let body = c.input.read(cx).value().to_string();
    if body.trim().is_empty() {
        return;
    }
    c.submitting = Some(draft);
    let id = c.id;
    cx.notify();
    let target = c.target.clone();
    let weak = cx.entity().downgrade();
    let app = view_app(view);
    let done = {
        let weak = weak.clone();
        move |_: &mut ReviewApp, cx: &mut Context<ReviewApp>| {
            // Deferred: closing rebuilds the view, which reads the app.
            cx.defer(move |cx| {
                // Unless it was cancelled meanwhile, and maybe another box opened.
                let _ = weak.update(cx, |v, cx| {
                    if v.composer.as_ref().is_some_and(|c| c.id == id) {
                        v.close_composer(cx);
                    }
                });
            });
        }
    };
    // The box stays as it was, ready to try again.
    let failed = move |_: &mut ReviewApp, cx: &mut Context<ReviewApp>| {
        cx.defer(move |cx| {
            let _ = weak.update(cx, |v, cx| {
                if let Some(c) = v.composer.as_mut().filter(|c| c.id == id) {
                    c.submitting = None;
                }
                cx.notify();
            });
        });
    };
    let _ = window;
    let _ = app.update(cx, |app, cx| match target {
        ComposerTarget::NewThread {
            path,
            old,
            new,
            start,
            direct,
            ..
        } => {
            let Some(anchor) = app.anchor_for(&path, old, new, start, direct) else {
                app.notify_error("This line can't be commented on.", cx);
                return failed(app, cx);
            };
            app.post_comment(
                NewComment {
                    body,
                    anchor: Some(anchor),
                    reply_to: None,
                    draft,
                },
                done,
                failed,
                cx,
            );
        }
        ComposerTarget::Reply(id) => app.post_comment(
            NewComment {
                body,
                anchor: None,
                reply_to: Some(id),
                draft,
            },
            done,
            failed,
            cx,
        ),
        ComposerTarget::General => app.post_comment(
            NewComment {
                body,
                anchor: None,
                reply_to: None,
                draft,
            },
            done,
            failed,
            cx,
        ),
        ComposerTarget::Edit { disc, note } => {
            let d = app.discussion(&disc).cloned();
            let n = d
                .as_ref()
                .and_then(|d| d.notes.iter().find(|n| n.id == note).cloned());
            if let (Some(d), Some(n)) = (d, n) {
                app.edit_note(d, n, body, done, failed, cx);
            } else {
                failed(app, cx);
            }
        }
    });
}

fn view_app(view: &CodeView) -> WeakEntity<ReviewApp> {
    view.app_handle()
}

/// Room between the overview and whatever comes first under it: the comment box or a comment.
pub const GENERAL_TOP: Pixels = px(12.);

pub fn render_composer(
    view: &mut CodeView,
    window: &mut Window,
    cx: &mut Context<CodeView>,
) -> AnyElement {
    let p = palette(cx);
    let Some(c) = &view.composer else {
        return div().into_any_element();
    };
    let preview = c.preview;
    let submitting = c.submitting;
    let busy = submitting.is_some();
    let is_edit = matches!(c.target, ComposerTarget::Edit { .. });
    let is_new_thread = matches!(c.target, ComposerTarget::NewThread { .. });
    let general = matches!(c.target, ComposerTarget::General);
    let range_label = match &c.target {
        ComposerTarget::NewThread {
            old, new, start, ..
        } => {
            let end = new.or(*old).unwrap_or(0);
            match start.and_then(|(o, n)| n.or(o)) {
                Some(s) if s != end => format!("Lines {s}–{end}"),
                _ => format!("Line {end}"),
            }
        }
        _ => String::new(),
    };
    let app = view.app_handle();
    let kind = app
        .upgrade()
        .map(|a| a.read(cx).target.kind)
        .unwrap_or(ForgeKind::GitLab);
    let target = app.upgrade().map(|a| a.read(cx).target.clone());
    let value = c.input.read(cx).value().to_string();
    let input = c.input.clone();

    let body: AnyElement = if preview {
        let md = target
            .map(|t| markdown::preprocess(&value, &t))
            .unwrap_or(value.clone());
        div()
            .p_2()
            .min_h(px(60.))
            .child(markdown_view("composer-preview", md).selectable(true))
            .into_any_element()
    } else {
        div()
            .child(Textarea::new(&input).bordered(false).disabled(busy))
            .into_any_element()
    };
    let _ = window;

    let in_thread = matches!(
        c.target,
        ComposerTarget::Reply(_) | ComposerTarget::Edit { .. }
    );
    let card = v_flex()
        .w_full()
        .max_w(px(920.))
        .my_1()
        .border_1()
        // The off-white accent made a glaring frame; a muted line still sets it apart.
        .border_color(p.subtle)
        .rounded_md()
        .bg(p.bg)
        .text_size(PROSE_SIZE)
        .overflow_hidden()
        .child(
            h_flex()
                .gap_3()
                .px_3()
                .py_1()
                .min_h(px(32.))
                .border_b_1()
                .border_color(p.border)
                .text_size(UI_SIZE)
                .text_color(p.muted)
                .child(
                    tab_label("cw", "Write", !preview, p.fg, p.muted).on_click(cx.listener(
                        |v, _, _, cx| {
                            if let Some(c) = &mut v.composer {
                                c.preview = false;
                            }
                            v.remeasure();
                            cx.notify();
                        },
                    )),
                )
                .child(
                    tab_label("cp", "Preview", preview, p.fg, p.muted).on_click(cx.listener(
                        |v, _, _, cx| {
                            if let Some(c) = &mut v.composer {
                                c.preview = true;
                            }
                            v.remeasure();
                            cx.notify();
                        },
                    )),
                )
                // Which lines the comment is on, after the tabs, on one line.
                .when(!range_label.is_empty(), |d| {
                    d.child(
                        div()
                            .min_w_0()
                            .text_color(p.subtle)
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .overflow_hidden()
                            .child(format!("{range_label} · shift-click + to extend")),
                    )
                })
                .child(div().flex_1())
                .when(is_new_thread, |d| {
                    d.child(
                        action_button("insert-suggestion", "Insert suggestion")
                            .outline()
                            .on_click(cx.listener(move |v, _, window, cx| {
                                let Some(c) = &v.composer else { return };
                                let ComposerTarget::NewThread {
                                    line_text,
                                    start,
                                    old,
                                    new,
                                    ..
                                } = &c.target
                                else {
                                    return;
                                };
                                let lines = start.map(|(so, sn)| {
                                    let s = sn.or(so).unwrap_or(0);
                                    let e = new.or(*old).unwrap_or(0);
                                    e.saturating_sub(s)
                                });
                                let fence = match (kind, lines) {
                                    (ForgeKind::GitLab, Some(n)) if n > 0 => {
                                        format!("```suggestion:-{n}+0")
                                    }
                                    (ForgeKind::GitLab, _) => "```suggestion:-0+0".to_string(),
                                    _ => "```suggestion".to_string(),
                                };
                                let cur = c.input.read(cx).value().to_string();
                                let sep = if cur.is_empty() || cur.ends_with('\n') {
                                    ""
                                } else {
                                    "\n"
                                };
                                let text = format!("{cur}{sep}{fence}\n{line_text}\n```\n");
                                c.input.update(cx, |i, cx| i.set_value(text, window, cx));
                                v.remeasure();
                                cx.notify();
                            })),
                    )
                }),
        )
        .child(body)
        .child(
            h_flex()
                .gap_2()
                .p_2()
                .justify_end()
                .child(
                    action_button("c-cancel", "Cancel")
                        .debug_selector(|| "comment-cancel".into())
                        .outline()
                        .disabled(busy)
                        .on_click(cx.listener(|v, _, _, cx| v.cancel_composer(cx))),
                )
                .when(!is_edit, |d| {
                    d.child(
                        action_button_busy("c-now", "Add comment now", submitting == Some(false))
                            .debug_selector(|| "comment-now".into())
                            .disabled(submitting == Some(true))
                            .on_click(cx.listener(|v, _, window, cx| submit(v, false, window, cx))),
                    )
                    .child(
                        action_button_busy("c-review", "Add to review", submitting == Some(true))
                            .debug_selector(|| "comment-review".into())
                            .primary()
                            .disabled(submitting == Some(false))
                            .on_click(cx.listener(|v, _, window, cx| submit(v, true, window, cx))),
                    )
                })
                .when(is_edit, |d| {
                    d.child(
                        action_button_busy("c-save", "Save", busy)
                            .debug_selector(|| "comment-save".into())
                            .primary()
                            .on_click(cx.listener(|v, _, window, cx| submit(v, false, window, cx))),
                    )
                }),
        );
    if in_thread {
        card.into_any_element()
    } else if general {
        // Lined up with the general comments under the overview.
        div()
            .w_full()
            .pl(px(16.))
            .pr_4()
            .pt(GENERAL_TOP)
            .pb(px(6.))
            .child(card)
            .into_any_element()
    } else {
        div()
            .w_full()
            .pl(px(110.))
            .pr_4()
            .child(card)
            .into_any_element()
    }
}

fn tab_label(
    id: &'static str,
    label: &'static str,
    active: bool,
    fg: Hsla,
    muted: Hsla,
) -> Stateful<Div> {
    div()
        .id(id)
        .cursor_pointer()
        .text_color(if active { fg } else { muted })
        .when(active, |d| d.font_weight(FontWeight::SEMIBOLD))
        .child(label)
}

/// Render a comment body: GLFM markdown plus suggestion blocks.
pub fn render_body(
    id: &str,
    note: &Note,
    disc: &Discussion,
    view: &CodeView,
    cx: &mut Context<CodeView>,
) -> AnyElement {
    let p = palette(cx);
    let app = view.app_handle().upgrade();
    let Some(app) = app else {
        return div().into_any_element();
    };
    let target = app.read(cx).target.clone();
    let (forge, loaded) = {
        let a = app.read(cx);
        (a.forge.clone(), a.image_loaded.clone())
    };
    let segs = markdown::split_suggestions(&note.body);
    let mut col = v_flex().gap_1();
    let mut suggestion_ix = 0;
    for (i, seg) in segs.into_iter().enumerate() {
        match seg {
            Segment::Markdown(md) => {
                let md = markdown::preprocess(&md, &target);
                col = col.child(
                    markdown_view(SharedString::from(format!("md-{id}-{}-{i}", note.id)), md)
                        .selectable(true)
                        .image_source(super::images::resolver(forge.clone(), loaded.clone())),
                );
            }
            Segment::Suggestion { above, below, text } => {
                let original = original_lines(app.read(cx), disc, above, below);
                let sid = note.suggestion_ids.get(suggestion_ix).copied();
                suggestion_ix += 1;
                let mono = cx.theme().mono_font_family.clone();
                let mut diff = v_flex().font_family(mono).text_size(code_size(cx));
                for l in original.lines() {
                    diff = diff.child(
                        div()
                            .px_2()
                            .bg(p.del_bg)
                            .whitespace_nowrap()
                            .child(format!("- {l}")),
                    );
                }
                for l in text.lines() {
                    diff = diff.child(
                        div()
                            .px_2()
                            .bg(p.add_bg)
                            .whitespace_nowrap()
                            .child(format!("+ {l}")),
                    );
                }
                if text.is_empty() {
                    diff = diff.child(
                        div()
                            .px_2()
                            .text_color(p.muted)
                            .child("(remove these lines)"),
                    );
                }
                let weak = view.app_handle();
                col = col.child(
                    v_flex()
                        .border_1()
                        .border_color(p.add_fg.opacity(0.4))
                        .rounded_sm()
                        .overflow_hidden()
                        .child(
                            h_flex()
                                .px_2()
                                .py_0p5()
                                .bg(p.add_bg)
                                .text_size(LABEL_SIZE)
                                .text_color(p.add_fg)
                                .child("Suggested change")
                                .child(div().flex_1())
                                .children(sid.filter(|_| !note.pending).map(|sid| {
                                    inline_button(
                                        SharedString::from(format!("apply-{sid}")),
                                        "Apply",
                                    )
                                    .outline()
                                    .on_click(
                                        move |_, _, cx| {
                                            let _ = weak.update(cx, |app, cx| {
                                                app.apply_suggestion(sid, cx)
                                            });
                                        },
                                    )
                                })),
                        )
                        .child(diff),
                );
            }
        }
    }
    col.into_any_element()
}

/// The lines a suggestion replaces, taken from the head version of the file.
fn original_lines(app: &ReviewApp, disc: &Discussion, above: u32, below: u32) -> String {
    let Some(a) = &disc.anchor else {
        return String::new();
    };
    let Some(end) = a.new_line else {
        return String::new();
    };
    let start = a.start.and_then(|(_, n)| n).unwrap_or(end);
    let Some(full) = &app.full else {
        return String::new();
    };
    let Some(f) = full.files.iter().find(|f| f.diff.new_path == a.new_path) else {
        return String::new();
    };
    let Some(t) = &f.new_text else {
        return String::new();
    };
    let (s, e) = (start.saturating_sub(above).max(1), end + below);
    (s..=e)
        .filter_map(|n| t.line(n))
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn render_thread(
    view: &mut CodeView,
    id: &str,
    window: &mut Window,
    cx: &mut Context<CodeView>,
) -> AnyElement {
    let p = palette(cx);
    let Some(app) = view.app_handle().upgrade() else {
        return div().into_any_element();
    };
    let (disc, me, kind, pending_ops) = {
        let a = app.read(cx);
        (
            a.discussion(id).cloned(),
            a.me().cloned(),
            a.target.kind,
            a.pending_ops.clone(),
        )
    };
    let Some(disc) = disc else {
        return div().into_any_element();
    };
    let me = me.unwrap_or_default();
    let collapsed_key = format!("thread:{id}");
    // Resolved threads collapse to one line unless opened.
    let open = !disc.resolved || view.is_group_open(&collapsed_key) || view.is_shutting(id);
    let is_general = disc.anchor.is_none();
    let indent = if is_general { px(16.) } else { px(110.) };
    // General comments form a list under the overview: room above the first one, then an
    // even 6px between them, whether open or collapsed.
    let first_general =
        is_general && matches!(view.rows.get(1), Some(super::code_view::Row::Thread(t)) if t == id);
    let top = if first_general { GENERAL_TOP } else { px(0.) };
    let bottom = if is_general { px(6.) } else { px(0.) };

    // A resolved thread starts with a bar whose ▸/▾ toggles it. The bar looks the same open
    // or collapsed, so the toggle stays under the mouse.
    let resolved_bar = disc.resolved.then(|| {
        let first = disc
            .notes
            .first()
            .map(|n| n.author.username.clone())
            .unwrap_or_default();
        let count = disc.notes.iter().filter(|n| !n.system).count();
        let k = collapsed_key.clone();
        h_flex()
            .id(SharedString::from(format!("thread-c-{id}")))
            .debug_selector({
                let id = id.to_string();
                move || format!("thread-toggle:{id}")
            })
            .w_full()
            .gap_2()
            .px_2()
            .py_1()
            .text_size(UI_SIZE)
            .text_color(p.muted)
            .cursor_pointer()
            .hover(|s| s.bg(p.hover))
            .when(open, |d| d.border_b_1().border_color(p.border))
            .child(super::icons::chevron(open, p.muted))
            .child(format!(
                "✓ Resolved thread · {first} · {count} comment{}",
                if count == 1 { "" } else { "s" }
            ))
            .on_click(cx.listener(move |v, _, _, cx| v.toggle_group(k.clone(), cx)))
    });

    if !open {
        return div()
            .w_full()
            .pl(indent)
            .pr_4()
            .pt(top)
            .pb(bottom)
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(920.))
                    .when(!is_general, |d| d.my_1())
                    .rounded_md()
                    .border_1()
                    .border_color(p.border)
                    .overflow_hidden()
                    .children(resolved_bar),
            )
            .into_any_element();
    }

    let editing = view.composer.as_ref().and_then(|c| match &c.target {
        super::threads::ComposerTarget::Edit { disc: d, note } if d == id => Some(note.clone()),
        _ => None,
    });
    let replying = view
        .composer
        .as_ref()
        .is_some_and(|c| matches!(&c.target, ComposerTarget::Reply(d) if d == id));

    let mut card = v_flex()
        .w_full()
        .max_w(px(920.))
        .when(!is_general, |d| d.my_1())
        .rounded_md()
        .border_1()
        .border_color(p.border)
        .bg(cx.theme().secondary.opacity(0.35))
        .text_size(PROSE_SIZE)
        .overflow_hidden()
        .children(resolved_bar);

    for note in &disc.notes {
        if note.system {
            // System notes are markdown too ("changed this line in [version 24 of the diff](…)").
            let target = app.read(cx).target.clone();
            let md =
                markdown::preprocess(&format!("{} {}", note.author.username, note.body), &target);
            card = card.child(
                div()
                    .px_3()
                    .py_1()
                    .text_size(LABEL_SIZE)
                    .text_color(p.muted)
                    .child(
                        markdown_view(SharedString::from(format!("sys-{id}-{}", note.id)), md)
                            .selectable(true),
                    ),
            );
            continue;
        }
        let mine = note.author.username == me.username;
        let deleting = pending_ops.contains(&PendingOp::Delete(note.id.clone()));
        let avatar = app.read(cx).avatar(&note.author, 18.);
        let header = h_flex()
            .gap_2()
            .text_size(UI_SIZE)
            .child(avatar)
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(note.author.username.clone()),
            )
            .when(note.author.bot, |d| d.child(tag("bot", p.muted, cx)))
            .when(!note.pending, |d| {
                d.child(
                    div()
                        .text_color(p.muted)
                        .child(crate::util::human_time_ago(note.created_at)),
                )
            })
            .when(note.pending, |d| d.child(tag("Pending", p.pending, cx)))
            .child(div().flex_1())
            .when(mine && editing.is_none(), |d| {
                let (d1, n1) = (id.to_string(), note.id.clone());
                let body = note.body.clone();
                let (d2, n2) = (disc.clone(), note.clone());
                d.child(
                    inline_button(SharedString::from(format!("edit-{}", note.id)), "Edit")
                        .debug_selector({
                            let id = id.to_string();
                            move || format!("edit:{id}")
                        })
                        .outline()
                        .disabled(deleting)
                        .on_click(cx.listener(move |v, _, window, cx| {
                            v.open_edit(d1.clone(), n1.clone(), body.clone(), window, cx)
                        })),
                )
                .child(
                    inline_button_busy(
                        SharedString::from(format!("del-{}", note.id)),
                        "Delete",
                        deleting,
                    )
                    .outline()
                    .on_click(cx.listener(move |v, _, _, cx| {
                        let (d, n) = (d2.clone(), n2.clone());
                        let _ = v
                            .app_handle()
                            .update(cx, |app, cx| app.delete_note(d, n, cx));
                    })),
                )
            });
        let body = if editing.as_deref() == Some(note.id.as_str()) {
            render_composer(view, window, cx)
        } else {
            render_body(id, note, &disc, view, cx)
        };
        card = card.child(
            v_flex()
                .px_3()
                .py_2()
                .gap_1()
                .border_b_1()
                .border_color(p.border.opacity(0.6))
                .when(note.pending, |d| d.bg(p.pending.opacity(0.06)))
                .child(header)
                // On its way out: faded until the refresh drops it.
                .child(div().when(deleting, |d| d.opacity(0.5)).child(body)),
        );
    }

    if replying {
        card = card.child(div().p_1().child(render_composer(view, window, cx)));
    } else {
        let can_reply = !disc.draft_only || kind == ForgeKind::GitHub;
        let d_res = disc.clone();
        let id_reply = id.to_string();
        card = card.child(
            h_flex()
                .gap_2()
                .px_3()
                .py_2()
                .text_size(UI_SIZE)
                .text_color(p.muted)
                .when(can_reply, |d| {
                    d.child(
                        action_button(SharedString::from(format!("reply-{id}")), "Reply")
                            .debug_selector({
                                let id = id.to_string();
                                move || format!("reply:{id}")
                            })
                            .outline()
                            .on_click(cx.listener(move |v, _, window, cx| {
                                v.open_reply(id_reply.clone(), window, cx)
                            })),
                    )
                })
                .when(disc.resolvable && !disc.draft_only, |d| {
                    let resolved = disc.resolved;
                    let resolving = pending_ops.contains(&PendingOp::Resolve(id.to_string()));
                    d.child(
                        action_button_busy(
                            SharedString::from(format!("resolve-{id}")),
                            if resolved {
                                "Reopen thread"
                            } else {
                                "Resolve thread"
                            },
                            resolving,
                        )
                        .debug_selector({
                            let id = id.to_string();
                            move || format!("resolve:{id}")
                        })
                        .outline()
                        .on_click(cx.listener(move |v, _, _, cx| {
                            let d = d_res.clone();
                            let _ = v
                                .app_handle()
                                .update(cx, |app, cx| app.set_resolved(d, !resolved, cx));
                        })),
                    )
                })
                .child(div().flex_1())
                .when(disc.outdated, |d| {
                    d.child(div().text_color(p.warn).child("outdated"))
                })
                .child(div().child(if disc.resolved {
                    "resolved".to_string()
                } else if disc.resolvable {
                    "unresolved".to_string()
                } else {
                    String::new()
                })),
        );
    }
    div()
        .w_full()
        .pl(indent)
        .pr_4()
        .pt(top)
        .pb(bottom)
        .child(card)
        .into_any_element()
}

pub fn render_overview(
    view: &mut CodeView,
    _window: &mut Window,
    cx: &mut Context<CodeView>,
) -> AnyElement {
    let p = palette(cx);
    let Some(app) = view.app_handle().upgrade() else {
        return div().into_any_element();
    };
    let a = app.read(cx);
    let Some(snap) = a.snap.clone() else {
        return div().into_any_element();
    };
    let target = a.target.clone();
    let mode = a.mode;
    let desc = snap.info.description.trim().to_string();
    let md = markdown::preprocess(&desc, &target);
    let general_open = view
        .composer
        .as_ref()
        .is_some_and(|c| matches!(c.target, ComposerTarget::General));
    v_flex()
        .w_full()
        .px_4()
        .pt_3()
        .pb_2()
        .gap_2()
        .border_b_1()
        .border_color(p.border)
        // Author and branches are already in the header; only the "since" mode needs saying here.
        .when(mode == super::app::DiffMode::Since, |d| {
            d.child(h_flex().child(tag("showing changes since your last review", p.pending, cx)))
        })
        .when(!desc.is_empty(), |d| {
            d.child(
                div()
                    .text_size(PROSE_SIZE)
                    .child(markdown_view("mr-description", md).selectable(true)),
            )
        })
        .child(
            h_flex()
                .gap_2()
                .pt_1()
                .when(!general_open, |d| {
                    d.child(
                        action_button("general-comment", "Add general comment")
                            .debug_selector(|| "general-comment".into())
                            .outline()
                            .on_click(
                                cx.listener(|v, _, window, cx| v.open_general_comment(window, cx)),
                            ),
                    )
                })
                .child(
                    action_button("mark-reviewed", "Mark reviewed up to here")
                        .debug_selector(|| "mark-reviewed".into())
                        .outline()
                        .tooltip("“Since my last review” will start from the current version")
                        .on_click(cx.listener(|v, _, _, cx| {
                            let _ = v.app_handle().update(cx, |app, cx| app.mark_reviewed(cx));
                        })),
                ),
        )
        .into_any_element()
}

/// A markdown view as comments and descriptions use it. Code blocks get an empty corner instead
/// of their language label: the label took a line of its own above the code, and GitLab and
/// GitHub don't show one.
fn markdown_view(id: impl Into<ElementId>, md: String) -> TextView {
    TextView::markdown(id, md).code_block_actions(|_, _, _| div())
}
