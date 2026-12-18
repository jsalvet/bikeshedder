//! Left sidebar: the MR's changed files, then the whole repository tree.

use super::app::ReviewApp;
use super::motion::{self, Ease, Tween, mix};
use super::*;
use crate::classify::Level;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{ActiveTheme as _, h_flex, v_flex};
use std::cell::Cell;
use std::collections::{BTreeMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// How long noise files take to leave the list, or come back.
const FADE: Duration = Duration::from_millis(220);
const ROW: f32 = 24.;

/// Noise files leaving the list or coming back: how gone they are (0 listed, 1 gone).
struct Fade {
    hidden: bool,
    from: f32,
    tween: Tween,
}

impl Fade {
    fn new(hidden: bool, from: f32, start: Instant) -> Self {
        Self {
            hidden,
            from,
            tween: Tween::new(start, FADE, Ease::InOut),
        }
    }
    fn at(&self, now: Instant) -> f32 {
        mix(
            self.from,
            if self.hidden { 1. } else { 0. },
            self.tween.at(now),
        )
    }
}

#[derive(Default)]
struct Node {
    dirs: BTreeMap<String, Node>,
    files: Vec<String>,
}

#[derive(Clone)]
enum Item {
    Header(SharedString),
    Changed(usize),
    Dir {
        path: String,
        name: String,
        depth: usize,
        open: bool,
    },
    File {
        path: String,
        name: String,
        depth: usize,
    },
}

pub struct Sidebar {
    app: WeakEntity<ReviewApp>,
    items: Vec<Item>,
    tree: Node,
    tree_len: usize,
    expanded: HashSet<String>,
    list: ListState,
    /// The list's width when its undrawn rows were last given a height; see `watch_list_width`.
    list_width: Pixels,
    built_gen: u64,
    /// One fade per hidable category (Generated, Mechanical, Tests, Peripheral, in level order):
    /// moving the noise level takes files out, or brings them back, a category at a time.
    fades: [Fade; 4],
    /// The fades' progress for this frame, for `render_item`.
    gone: [f32; 4],
    /// Where the noise popover opens, from the last layout: the header label's left edge
    /// (fixed, unlike the level button, whose width follows the level's name) and the
    /// button's bottom.
    noise_anchor: Rc<Cell<Option<Point<Pixels>>>>,
    /// The noise level popover, while open.
    noise_popover: Option<Entity<super::noise::NoisePopover>>,
    /// Where the changed files sit in `items`.
    changed: std::ops::Range<usize>,
    /// "Changed · N", pinned above the list with the switch that hides noise files.
    header: Option<SharedString>,
}

impl Sidebar {
    pub fn new(app: WeakEntity<ReviewApp>, cx: &mut Context<Self>) -> Self {
        let level = crate::store::Store::load().noise().0;
        let hidden = |k: usize| Level::from_index(k + 1) <= level;
        // Start settled in the saved level, so opening a window plays no fade.
        let fade = |k: usize| {
            Fade::new(
                hidden(k),
                if hidden(k) { 1. } else { 0. },
                motion::now(cx) - FADE,
            )
        };
        Self {
            app,
            items: vec![],
            tree: Node::default(),
            tree_len: usize::MAX,
            expanded: HashSet::new(),
            list: ListState::new(0, ListAlignment::Top, px(200.)),
            list_width: px(0.),
            built_gen: 0,
            fades: [fade(0), fade(1), fade(2), fade(3)],
            gone: std::array::from_fn(|k| if hidden(k) { 1. } else { 0. }),
            noise_anchor: Rc::new(Cell::new(None)),
            noise_popover: None,
            changed: 0..0,
            header: None,
        }
    }

    pub fn rebuild(&mut self, cx: &mut Context<Self>) {
        let Some(app) = self.app.upgrade() else {
            return;
        };
        let app = app.read(cx);
        self.built_gen = app.generation;
        let files = app.repo_files.clone();
        if files.len() != self.tree_len {
            self.tree = Node::default();
            for f in files.iter() {
                let mut node = &mut self.tree;
                let mut parts: Vec<&str> = f.split('/').collect();
                let name = parts.pop().unwrap_or_default();
                for part in parts {
                    node = node.dirs.entry(part.to_string()).or_default();
                }
                node.files.push(name.to_string());
            }
            self.tree_len = files.len();
        }
        let mut items = vec![];
        if let Some(d) = app.diff() {
            let total = d.files.len();
            let listed = d
                .files
                .iter()
                .filter(|f| !super::code_view::hides(f, app))
                .count();
            let label = if listed < total {
                format!("Changed · {listed} of {total}")
            } else {
                format!("Changed · {total}")
            };
            self.header = Some(label.into());
            self.changed = items.len()..items.len() + total;
            items.extend((0..total).map(Item::Changed));
        }
        items.push(Item::Header("Repository".into()));
        flatten(&self.tree, "", 0, &self.expanded, &mut items);
        self.items = items;
        self.reset_list(cx);
        cx.notify();
    }

    /// Have the list measure its rows again, keeping the scroll position: this runs whenever
    /// comments refresh. Until a row is drawn the scrollbar counts it as `ROW` high, or as
    /// nothing if it is hidden.
    fn reset_list(&mut self, cx: &App) {
        let top = self.list.logical_scroll_top();
        self.list
            .reset_with_uniform_height(self.items.len(), px(ROW));
        if let Some(app) = self.app.upgrade() {
            let app = app.read(cx);
            for (ix, f) in self
                .changed
                .clone()
                .zip(app.diff().iter().flat_map(|d| &d.files))
            {
                if self.shown(f, app) <= 0. {
                    self.list.splice(ix..ix + 1, 1);
                }
            }
        }
        self.list.scroll_to(ListOffset {
            item_ix: top.item_ix.min(self.items.len().saturating_sub(1)),
            offset_in_item: top.offset_in_item,
        });
    }

    /// How much of a changed file's row shows: hidden noise is gone from the list, shrinking and
    /// fading on the way out.
    fn shown(&self, f: &crate::session::ChangedFile, app: &ReviewApp) -> f32 {
        match f.class.category.hidden_from() {
            Some(l) if super::code_view::may_hide_as_noise(f, app) => 1. - self.gone[l.index() - 1],
            _ => 1.,
        }
    }

    fn toggle_dir(&mut self, path: String, cx: &mut Context<Self>) {
        if !self.expanded.remove(&path) {
            self.expanded.insert(path);
        }
        self.rebuild(cx);
    }

    /// "Changed · N" and the noise level button: stays put while the list scrolls.
    fn render_header(&mut self, t: SharedString, cx: &mut Context<Self>) -> AnyElement {
        let p = palette(cx);
        let level = self
            .app
            .upgrade()
            .map(|a| a.read(cx).noise)
            .unwrap_or_default();
        let open = self.noise_popover.is_some();
        let anchor = self.noise_anchor.clone();
        h_flex()
            .w_full()
            .h(px(34.))
            .pl_3()
            .pr_2()
            .justify_between()
            .child(
                div()
                    .text_size(LABEL_SIZE)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.muted)
                    .child(t.to_uppercase()),
            )
            .child(
                h_flex()
                    .id("noise-level")
                    .debug_selector(|| "noise-level".into())
                    .h(px(22.))
                    .px_2()
                    .gap_1()
                    .rounded_md()
                    .cursor_pointer()
                    .text_size(LABEL_SIZE)
                    .text_color(p.muted)
                    .when(open, |d| d.bg(p.hover))
                    .hover(|s| s.bg(p.hover))
                    .tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(super::keys::hint(
                            &format!("Hide noise: {}", level.name()),
                            &super::ToggleNoise,
                            cx,
                        ))
                        .build(window, cx)
                    })
                    .child(super::icons::icon(
                        if level == Level::Off {
                            super::icons::NOISE
                        } else {
                            super::icons::SIGNAL
                        },
                        if level == Level::Off {
                            p.muted
                        } else {
                            cx.theme().blue
                        },
                        px(14.),
                    ))
                    .child(level.name())
                    .on_click(cx.listener(|s, _, window, cx| s.toggle_noise_popover(window, cx))),
            )
            .on_children_prepainted(move |b, _, _| {
                if let (Some(label), Some(button)) = (b.first(), b.get(1)) {
                    anchor.set(Some(point(
                        label.origin.x - px(4.),
                        button.origin.y + button.size.height + px(6.),
                    )));
                }
            })
            .into_any_element()
    }

    pub fn toggle_noise_popover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.noise_popover.take().is_none() {
            let (app, this) = (self.app.clone(), cx.entity().downgrade());
            let popover = cx.new(|cx| super::noise::NoisePopover::new(app, this, window, cx));
            self.noise_popover = Some(popover);
        }
        cx.notify();
    }

    pub fn close_noise_popover(&mut self, cx: &mut Context<Self>) {
        if self.noise_popover.take().is_some() {
            cx.notify();
        }
    }

    fn render_item(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let p = palette(cx);
        let Some(item) = self.items.get(ix).cloned() else {
            return div().into_any_element();
        };
        let base = h_row(ix, p.hover);
        match item {
            Item::Header(t) => div()
                .h(px(26.))
                .px_3()
                .pt_2()
                .text_size(LABEL_SIZE)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.muted)
                .child(t.to_uppercase())
                .into_any_element(),
            Item::Changed(i) => {
                let Some(app) = self.app.upgrade() else {
                    return div().into_any_element();
                };
                let app = app.read(cx);
                let Some(f) = app.diff().and_then(|d| d.files.get(i)) else {
                    return div().into_any_element();
                };
                let shown = self.shown(f, app);
                if shown <= 0. {
                    return div().into_any_element();
                }
                let path = f.path().to_string();
                let (dir, name) = match path.rsplit_once('/') {
                    Some((d, n)) => (d.to_string(), n.to_string()),
                    None => (String::new(), path.clone()),
                };
                let (st, color) = match f.diff.status {
                    crate::diff_model::FileStatus::Added => ("A", p.add_fg),
                    crate::diff_model::FileStatus::Deleted => ("D", p.del_fg),
                    crate::diff_model::FileStatus::Renamed => ("R", p.accent),
                    crate::diff_model::FileStatus::Modified => ("M", p.pending),
                };
                let viewed = app.is_viewed(&path, &f.fingerprint);
                let threads = app
                    .discussions()
                    .iter()
                    .filter(|d| {
                        !d.resolved
                            && d.anchor
                                .as_ref()
                                .is_some_and(|a| a.new_path == f.diff.new_path)
                    })
                    .count();
                // Generated, test and mechanical files: listed, but quieter.
                let generated = f.class.is_noise();
                base.px_3()
                    .debug_selector({
                        let path = path.clone();
                        move || format!("sidebar-changed:{path}")
                    })
                    .gap_2()
                    .when(shown < 1., |d| d.h(px(ROW * shown)))
                    .opacity(
                        shown
                            * if viewed {
                                0.55
                            } else if generated {
                                0.5
                            } else {
                                1.
                            },
                    )
                    .child(
                        div()
                            .w(px(10.))
                            .flex_none()
                            .text_color(color)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(st),
                    )
                    .child(
                        // Name first, like Zed and VS Code, so every name starts at the same
                        // place. Its folder follows in grey and gives way first, keeping its
                        // end (nearest the file); the name is cut, in the middle, only when it
                        // alone is too wide.
                        div()
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .gap_2()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(
                                div()
                                    .debug_selector({
                                        let path = path.clone();
                                        move || format!("sidebar-name:{path}")
                                    })
                                    .flex_none()
                                    .max_w_full()
                                    .overflow_hidden()
                                    .text_ellipsis_middle()
                                    .when(generated, |d| d.text_color(p.muted))
                                    .child(name),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_ellipsis_start()
                                    .text_size(LABEL_SIZE)
                                    .text_color(p.subtle)
                                    .child(dir),
                            ),
                    )
                    .when(threads > 0, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .text_size(LABEL_SIZE)
                                .text_color(p.muted)
                                .child(format!("💬{threads}")),
                        )
                    })
                    .when(viewed, |d| {
                        d.child(div().flex_none().text_color(p.add_fg).child("✓"))
                    })
                    .on_click(cx.listener(move |s, _, window, cx| {
                        let path = path.clone();
                        let _ = s
                            .app
                            .update(cx, |app, cx| app.reveal_in_changes(&path, window, cx));
                    }))
                    .into_any_element()
            }
            Item::Dir {
                path,
                name,
                depth,
                open,
            } => base
                .pl(px(12. + depth as f32 * 12.))
                .pr_3()
                .gap_1()
                .text_color(p.muted)
                .child(super::icons::chevron(open, p.muted))
                .child(truncated(name))
                .on_click(cx.listener(move |s, _, _, cx| s.toggle_dir(path.clone(), cx)))
                .into_any_element(),
            Item::File { path, name, depth } => {
                let changed = self
                    .app
                    .upgrade()
                    .is_some_and(|a| a.read(cx).is_changed_file(&path));
                base.pl(px(22. + depth as f32 * 12.))
                    .pr_3()
                    .debug_selector({
                        let path = path.clone();
                        move || format!("sidebar-file:{path}")
                    })
                    .when(changed, |d| d.text_color(p.pending))
                    .child(truncated(name))
                    .on_click(cx.listener(move |s, ev: &ClickEvent, window, cx| {
                        let new_tab = ev.modifiers().secondary(cx);
                        let path = path.clone();
                        let _ = s.app.update(cx, |app, cx| {
                            if let Some(wt) = app.worktree() {
                                let abs = wt.join(&path);
                                app.open_file(abs, None, None, new_tab, None, None, window, cx);
                            }
                        });
                    }))
                    .into_any_element()
            }
        }
    }
}

fn h_row(ix: usize, hover: Hsla) -> Stateful<Div> {
    div()
        .id(("sb", ix))
        // uniform_list lays each item out on its own, sized to its content unless told
        // otherwise; full width makes the whole row hoverable and clickable.
        .w_full()
        .h(px(ROW))
        .flex()
        .items_center()
        .text_size(UI_SIZE)
        .cursor_pointer()
        .whitespace_nowrap()
        .overflow_hidden()
        .hover(move |s| s.bg(hover))
}

/// A name that shrinks with its row and is cut in the middle, keeping its extension.
fn truncated(name: String) -> Div {
    div()
        .min_w_0()
        .overflow_hidden()
        .text_ellipsis_middle()
        .child(name)
}

fn flatten(
    node: &Node,
    prefix: &str,
    depth: usize,
    expanded: &HashSet<String>,
    out: &mut Vec<Item>,
) {
    for (name, child) in &node.dirs {
        // Collapse single-child directory chains like `src/foo/bar`.
        let mut name = name.clone();
        let mut child = child;
        let mut path = format!("{prefix}{name}");
        while child.files.is_empty() && child.dirs.len() == 1 {
            let (n, c) = child.dirs.iter().next().unwrap();
            name = format!("{name}/{n}");
            path = format!("{path}/{n}");
            child = c;
        }
        let open = expanded.contains(&path);
        out.push(Item::Dir {
            path: path.clone(),
            name,
            depth,
            open,
        });
        if open {
            flatten(child, &format!("{path}/"), depth + 1, expanded, out);
        }
    }
    let mut files = node.files.clone();
    files.sort();
    for f in files {
        out.push(Item::File {
            path: format!("{prefix}{f}"),
            name: f,
            depth,
        });
    }
}

impl Render for Sidebar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self
            .app
            .upgrade()
            .is_some_and(|a| a.read(cx).generation != self.built_gen)
        {
            self.rebuild(cx);
        }
        // Start a fade for each category the level now hides or shows, from wherever it got to.
        let now = motion::now(cx);
        let level = self
            .app
            .upgrade()
            .map(|a| a.read(cx).noise)
            .unwrap_or_default();
        for (k, fade) in self.fades.iter_mut().enumerate() {
            let hide = Level::from_index(k + 1) <= level;
            if hide != fade.hidden {
                *fade = Fade::new(hide, fade.at(now), now);
            }
        }
        let gone: [f32; 4] = std::array::from_fn(|k| self.fades[k].at(now));
        let width = self.list.viewport_bounds().size.width;
        if gone != self.gone || width != self.list_width {
            self.list_width = width;
            // The changed files' rows change height: have the list measure them again.
            self.gone = gone;
            self.reset_list(cx);
        }
        if self.fades.iter().any(|f| !f.tween.done(now)) {
            window.request_animation_frame();
        }
        let view = cx.entity().downgrade();
        let _ = cx.theme();
        let header = self.header.clone().map(|t| self.render_header(t, cx));
        // The popover opens under the level button, over whatever is there.
        let popover = self
            .noise_popover
            .clone()
            .zip(self.noise_anchor.get())
            .map(|(pop, at)| {
                deferred(
                    anchored()
                        .position(at)
                        .snap_to_window_with_margin(px(8.))
                        .child(pop),
                )
                .with_priority(2)
            });
        v_flex()
            .size_full()
            .children(header)
            .children(popover)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(
                        list(self.list.clone(), move |ix, _window, cx| {
                            view.update(cx, |s, cx| s.render_item(ix, cx))
                                .unwrap_or_else(|_| div().into_any_element())
                        })
                        .size_full()
                        .pb_1(),
                    )
                    .child(watch_list_width(&self.list, width, cx.entity().downgrade()))
                    .vertical_scrollbar(&ListBar(self.list.clone())),
            )
    }
}
