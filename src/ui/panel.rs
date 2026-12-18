//! Bottom panel: find-usages / definition results and repository text search.

use super::app::{Loc, ReviewApp};
use super::*;
use crate::search::{self, FileMatches, SearchOptions};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct ResultItem {
    pub path: PathBuf,
    pub display: String,
    pub line: u32,
    pub col: usize,
    pub text: String,
    pub ranges: Vec<std::ops::Range<usize>>,
    pub in_mr: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Scope {
    Mr,
    Repo,
}

enum Mode {
    Empty,
    Loading(SharedString),
    Results {
        title: SharedString,
        items: Vec<ResultItem>,
        source: u64,
        origin: Option<Loc>,
    },
    Search,
}

#[derive(Clone)]
enum Row {
    Group(SharedString),
    Item(usize),
    SearchFile(usize),
    SearchMatch(usize, usize),
}

pub struct Panel {
    app: WeakEntity<ReviewApp>,
    mode: Mode,
    input: Entity<InputState>,
    opts: SearchOptions,
    scope: Scope,
    results: Vec<FileMatches>,
    searching: bool,
    /// The results shown are from the previous search, kept until the new one has some.
    stale: bool,
    search_source: u64,
    cancel: Arc<AtomicBool>,
    rows: Vec<Row>,
    scroll: UniformListScrollHandle,
    _subs: Vec<Subscription>,
    search_task: Option<Task<()>>,
}

impl Panel {
    pub fn new(app: WeakEntity<ReviewApp>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search text…"));
        let sub = cx.subscribe_in(
            &input,
            window,
            |p, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => p.schedule_search(cx),
                InputEvent::PressEnter { .. } => p.run_search(window, cx),
                _ => {}
            },
        );
        Self {
            app,
            mode: Mode::Empty,
            input,
            opts: SearchOptions::default(),
            scope: Scope::Repo,
            results: vec![],
            searching: false,
            stale: false,
            search_source: 0,
            cancel: Arc::new(AtomicBool::new(false)),
            rows: vec![],
            scroll: UniformListScrollHandle::new(),
            _subs: vec![sub],
            search_task: None,
        }
    }

    /// Repo search results as `(path, number of matching lines)`.
    pub fn search_hits(&self) -> Vec<(String, usize)> {
        self.results
            .iter()
            .map(|f| (f.path.clone(), f.matches.len()))
            .collect()
    }

    /// Listed definitions or usages as `(path, line)`.
    pub fn result_lines(&self) -> Vec<(String, u32)> {
        match &self.mode {
            Mode::Results { items, .. } => {
                items.iter().map(|i| (i.display.clone(), i.line)).collect()
            }
            _ => vec![],
        }
    }

    /// Whether a repo search is still running.
    pub fn is_searching(&self) -> bool {
        self.searching
    }

    pub fn set_loading(&mut self, text: String, cx: &mut Context<Self>) {
        self.mode = if text.is_empty() {
            Mode::Empty
        } else {
            Mode::Loading(text.into())
        };
        self.rebuild_rows();
        cx.notify();
    }

    pub fn show_results(
        &mut self,
        title: String,
        items: Vec<ResultItem>,
        source: u64,
        origin: Option<Loc>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.mode = Mode::Results {
            title: title.into(),
            items,
            source,
            origin,
        };
        self.rebuild_rows();
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }

    pub fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.mode = Mode::Search;
        self.rebuild_rows();
        self.input.update(cx, |i, cx| i.focus(window, cx));
        cx.notify();
    }

    /// Switch to search. `whole_word` searches for an identifier exactly.
    pub fn start_search(
        &mut self,
        query: Option<String>,
        whole_word: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.mode = Mode::Search;
        if let Some(q) = query {
            self.opts.whole_word = whole_word;
            self.opts.case_sensitive = whole_word;
            self.input.update(cx, |i, cx| i.set_value(q, window, cx));
            // Deferred: we may be called while the app is updating, and searching reads it.
            let this = cx.entity();
            cx.defer(move |cx| this.update(cx, |p, cx| p.start_background_search(cx)));
        } else {
            self.rebuild_rows();
        }
        self.input.update(cx, |i, cx| i.focus(window, cx));
        cx.notify();
    }

    fn schedule_search(&mut self, cx: &mut Context<Self>) {
        // Debounce typing.
        self.search_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(180))
                .await;
            let _ = this.update(cx, |p, cx| p.start_background_search(cx));
        }));
    }

    fn run_search(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.start_background_search(cx);
    }

    fn start_background_search(&mut self, cx: &mut Context<Self>) {
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::new(AtomicBool::new(false));
        self.mode = Mode::Search;
        let query = self.input.read(cx).value().to_string();
        let Some(app_entity) = self.app.upgrade() else {
            return;
        };
        let app = app_entity.read(cx);
        let Some(root) = app.worktree().map(|p| p.to_path_buf()) else {
            return;
        };
        let only = (self.scope == Scope::Mr).then(|| {
            app.full
                .as_ref()
                .map(|d| {
                    d.files
                        .iter()
                        .map(|f| f.diff.new_path.clone())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        });
        self.search_source = app_next_source(&self.app, cx);
        if query.is_empty() {
            self.results.clear();
            self.searching = false;
            self.stale = false;
            self.rebuild_rows();
            cx.notify();
            return;
        }
        self.searching = true;
        // Keep showing the previous results while the new search starts: clearing them now
        // made the list and the count blink for a frame on every option change.
        self.stale = !self.results.is_empty();
        let opts = self.opts.clone();
        let cancel = self.cancel.clone();
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<FileMatches>();
        std::thread::spawn(move || {
            let tx2 = tx.clone();
            let _ = search::search(
                &root,
                &query,
                &opts,
                only,
                cancel,
                Arc::new(move |m| {
                    let _ = tx2.unbounded_send(m);
                }),
            );
            drop(tx);
        });
        let cancel = self.cancel.clone();
        self.search_task = Some(cx.spawn(async move |this, cx| {
            use futures::StreamExt as _;
            let mut batch = vec![];
            // The new results replace the old ones when the search ends, or after GRACE if it
            // is slow, from then on streaming in as before.
            const GRACE: Duration = Duration::from_millis(200);
            let started = cx.background_executor().now();
            let mut replaced = false;
            loop {
                // Collect what is available, then flush to the UI at most every ~50ms.
                let next = futures::future::select(
                    rx.next(),
                    cx.background_executor().timer(Duration::from_millis(50)),
                )
                .await;
                let done = match next {
                    futures::future::Either::Left((Some(m), _)) => {
                        batch.push(m);
                        false
                    }
                    futures::future::Either::Left((None, _)) => true,
                    futures::future::Either::Right(_) => false,
                };
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                let ready = replaced || done || cx.background_executor().now() - started >= GRACE;
                if ready && (!batch.is_empty() || done) {
                    let b = std::mem::take(&mut batch);
                    let first = !replaced;
                    replaced = true;
                    let ok = this.update(cx, |p, cx| {
                        if first {
                            p.results.clear();
                            p.stale = false;
                        }
                        p.results.extend(b);
                        p.results.sort_by(|a, b| a.path.cmp(&b.path));
                        if done {
                            p.searching = false;
                        }
                        p.rebuild_rows();
                        cx.notify();
                    });
                    if ok.is_err() || done {
                        return;
                    }
                }
            }
        }));
        self.rebuild_rows();
        cx.notify();
    }

    fn rebuild_rows(&mut self) {
        self.rows.clear();
        match &self.mode {
            Mode::Results { items, .. } => {
                let in_mr = items.iter().filter(|i| i.in_mr).count();
                if in_mr > 0 {
                    self.rows.push(Row::Group("In this MR".into()));
                    self.rows.extend((0..in_mr).map(Row::Item));
                    if in_mr < items.len() {
                        self.rows.push(Row::Group("Elsewhere".into()));
                    }
                }
                self.rows.extend((in_mr..items.len()).map(Row::Item));
            }
            Mode::Search => {
                for (fi, f) in self.results.iter().enumerate() {
                    self.rows.push(Row::SearchFile(fi));
                    self.rows
                        .extend((0..f.matches.len()).map(|mi| Row::SearchMatch(fi, mi)));
                }
            }
            _ => {}
        }
    }

    fn open(
        &mut self,
        path: PathBuf,
        line: u32,
        col: usize,
        new_tab: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (source, origin) = match &self.mode {
            Mode::Results { source, origin, .. } => (*source, origin.clone()),
            _ => {
                let q = self.input.read(cx).value().to_string();
                let origin = self.app.upgrade().map(|a| {
                    let mut l = a.read(cx).current_loc().clone();
                    l.label = format!("Search “{q}”").into();
                    l.source = None;
                    l
                });
                (self.search_source, origin)
            }
        };
        let _ = self.app.update(cx, |app, cx| {
            app.open_file(
                path,
                Some(line),
                Some(col),
                new_tab,
                Some(source),
                origin,
                window,
                cx,
            )
        });
    }

    fn render_row(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let p = palette(cx);
        let mono = cx.theme().mono_font_family.clone();
        let Some(row) = self.rows.get(ix).cloned() else {
            return div().into_any_element();
        };
        // Full width: the list sizes a row to its content, so a short line was a small target.
        let base = div()
            .id(("pr", ix))
            .debug_selector(move || format!("panel-row:{ix}"))
            .w_full()
            .h(px(22.))
            .flex()
            .items_center()
            .whitespace_nowrap()
            .overflow_hidden()
            .text_size(UI_SIZE);
        match row {
            Row::Group(t) => base
                .px_3()
                .text_size(LABEL_SIZE)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.muted)
                .child(t.to_uppercase())
                .into_any_element(),
            Row::Item(i) => {
                let Mode::Results { items, .. } = &self.mode else {
                    return div().into_any_element();
                };
                let it = items[i].clone();
                base.px_3()
                    .gap_3()
                    .cursor_pointer()
                    .hover(|s| s.bg(p.hover))
                    .child(
                        div()
                            .text_color(p.muted)
                            .child(format!("{}:{}", it.display, it.line)),
                    )
                    .child(
                        div()
                            .font_family(mono)
                            .text_size(code_size(cx))
                            .text_color(p.fg)
                            .child(it.text.trim().to_string()),
                    )
                    .on_click(cx.listener(move |pnl, ev: &ClickEvent, window, cx| {
                        pnl.open(
                            it.path.clone(),
                            it.line,
                            it.col,
                            ev.modifiers().secondary(cx),
                            window,
                            cx,
                        )
                    }))
                    .into_any_element()
            }
            Row::SearchFile(fi) => {
                let f = &self.results[fi];
                let in_mr = self
                    .app
                    .upgrade()
                    .is_some_and(|a| a.read(cx).is_changed_file(&f.path));
                base.px_3()
                    .gap_2()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(f.path.clone())
                    .child(
                        div()
                            .text_color(p.muted)
                            .font_weight(FontWeight::NORMAL)
                            .child(format!("{}", f.matches.len())),
                    )
                    .when(in_mr, |d| {
                        d.child(
                            div()
                                .text_color(p.pending)
                                .font_weight(FontWeight::NORMAL)
                                .child("in this MR"),
                        )
                    })
                    .into_any_element()
            }
            Row::SearchMatch(fi, mi) => {
                let f = &self.results[fi];
                let m = &f.matches[mi];
                let Some(root) = self
                    .app
                    .upgrade()
                    .and_then(|a| a.read(cx).worktree().map(|w| w.to_path_buf()))
                else {
                    return div().into_any_element();
                };
                let abs = root.join(&f.path);
                // Trim leading whitespace, shifting highlight ranges.
                let lead = m.text.len() - m.text.trim_start().len();
                let text = m.text[lead..].to_string();
                let hl: Vec<(std::ops::Range<usize>, HighlightStyle)> = m
                    .ranges
                    .iter()
                    .filter(|r| r.start >= lead && r.end <= m.text.len())
                    .map(|r| {
                        (
                            r.start - lead..r.end - lead,
                            HighlightStyle {
                                background_color: Some(p.search),
                                color: Some(p.search_fg),
                                ..Default::default()
                            },
                        )
                    })
                    .collect();
                let (line, col) = (m.line, m.ranges.first().map(|r| r.start).unwrap_or(0));
                base.pl(px(28.))
                    .gap_3()
                    .cursor_pointer()
                    .hover(|s| s.bg(p.hover))
                    .child(
                        div()
                            .w(px(40.))
                            .text_right()
                            .text_color(p.gutter)
                            .child(line.to_string()),
                    )
                    .child(
                        div()
                            .font_family(mono)
                            .text_size(code_size(cx))
                            .child(StyledText::new(text).with_highlights(hl)),
                    )
                    .on_click(cx.listener(move |pnl, ev: &ClickEvent, window, cx| {
                        pnl.open(
                            abs.clone(),
                            line,
                            col,
                            ev.modifiers().secondary(cx),
                            window,
                            cx,
                        )
                    }))
                    .into_any_element()
            }
        }
    }

    fn toggle_opt(&mut self, f: impl FnOnce(&mut SearchOptions), cx: &mut Context<Self>) {
        f(&mut self.opts);
        self.start_background_search(cx);
    }
}

fn app_next_source(app: &WeakEntity<ReviewApp>, cx: &mut Context<Panel>) -> u64 {
    app.update(cx, |a, _| a.new_source_id()).unwrap_or(0)
}

impl Render for Panel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let header: AnyElement = match &self.mode {
            Mode::Results { title, .. } => h_flex()
                .h(px(32.))
                .px_3()
                .gap_3()
                .child(div().font_weight(FontWeight::SEMIBOLD).child(title.clone()))
                .child(div().flex_1())
                .child(
                    action_button("to-search", "Text search")
                        .outline()
                        .on_click(cx.listener(|p, _, window, cx| p.focus_search(window, cx))),
                )
                .into_any_element(),
            Mode::Loading(t) => h_flex()
                .h(px(32.))
                .px_3()
                .text_color(p.muted)
                .child(t.clone())
                .into_any_element(),
            Mode::Empty | Mode::Search => {
                let opts = self.opts.clone();
                let scope = self.scope;
                let total: usize = self.results.iter().map(|f| f.matches.len()).sum();
                h_flex()
                    .h(px(36.))
                    .px_3()
                    .gap_2()
                    .child(div().w(px(320.)).child(Input::new(&self.input).small()))
                    // Match options are independent toggles; the scope is one choice of two. Both
                    // use the segmented look, so an option that is on is raised.
                    .child(
                        track(cx)
                            .child(
                                segment(
                                    "o-case",
                                    "Aa",
                                    opts.case_sensitive,
                                    true,
                                    "Match case",
                                    cx,
                                )
                                .on_click(cx.listener(
                                    |p, _, _, cx| {
                                        p.toggle_opt(|o| o.case_sensitive = !o.case_sensitive, cx)
                                    },
                                )),
                            )
                            .child(
                                segment("o-word", "W", opts.whole_word, true, "Whole word", cx)
                                    .on_click(cx.listener(|p, _, _, cx| {
                                        p.toggle_opt(|o| o.whole_word = !o.whole_word, cx)
                                    })),
                            )
                            .child(
                                segment(
                                    "o-regex",
                                    ".*",
                                    opts.regex,
                                    true,
                                    "Regular expression",
                                    cx,
                                )
                                .on_click(cx.listener(
                                    |p, _, _, cx| p.toggle_opt(|o| o.regex = !o.regex, cx),
                                )),
                            ),
                    )
                    .child(super::switch::sliding(
                        cx.entity_id(),
                        "scope",
                        (scope == Scope::Repo) as usize,
                        vec![
                            super::switch::Choice {
                                id: "s-mr",
                                label: "This MR",
                                icon: None,
                                enabled: true,
                                tip: "".into(),
                                on_click: Box::new(cx.listener(|p, _, _, cx| {
                                    p.scope = Scope::Mr;
                                    p.start_background_search(cx);
                                })),
                            },
                            super::switch::Choice {
                                id: "s-repo",
                                label: "Whole repo",
                                icon: None,
                                enabled: true,
                                tip: "".into(),
                                on_click: Box::new(cx.listener(|p, _, _, cx| {
                                    p.scope = Scope::Repo;
                                    p.start_background_search(cx);
                                })),
                            },
                        ],
                        cx,
                    ))
                    .child(div().flex_1())
                    .child(div().text_size(LABEL_SIZE).text_color(p.muted).child(
                        if self.searching && !self.stale {
                            format!("Searching… {total}")
                        } else if total >= search::MAX_MATCHES {
                            format!("{total}+ matches (limit reached)")
                        } else {
                            format!("{total} matches in {} files", self.results.len())
                        },
                    ))
                    .into_any_element()
            }
        };
        let view = cx.entity().downgrade();
        v_flex()
            .size_full()
            .bg(p.panel)
            .child(div().border_b_1().border_color(p.border).child(header))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(
                        uniform_list("panel-rows", self.rows.len(), move |range, _window, cx| {
                            range
                                .map(|ix| {
                                    view.update(cx, |pn, cx| pn.render_row(ix, cx))
                                        .unwrap_or_else(|_| div().into_any_element())
                                })
                                .collect::<Vec<_>>()
                        })
                        .track_scroll(&self.scroll)
                        .size_full(),
                    )
                    .vertical_scrollbar(&self.scroll),
            )
    }
}
