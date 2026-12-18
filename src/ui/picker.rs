//! ⌘P file finder and ⌘T workspace symbol search.

use super::app::ReviewApp;
use super::*;
use crate::lsp::Symbol;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{ActiveTheme as _, v_flex};
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Copy, PartialEq)]
pub enum PickerKind {
    Files,
    Symbols,
}

enum Entry {
    File(String),
    Symbol(Symbol),
}

pub struct Picker {
    app: WeakEntity<ReviewApp>,
    kind: PickerKind,
    input: Entity<InputState>,
    files: Arc<Vec<String>>,
    entries: Vec<Entry>,
    selected: usize,
    status: Option<SharedString>,
    scroll: UniformListScrollHandle,
    _sub: Subscription,
    task: Option<Task<()>>,
}

impl Picker {
    pub fn new(
        app: WeakEntity<ReviewApp>,
        kind: PickerKind,
        files: Arc<Vec<String>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholder = match kind {
            PickerKind::Files => "Go to file…",
            PickerKind::Symbols => "Go to symbol…",
        };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let sub = cx.subscribe_in(
            &input,
            window,
            |p, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => p.update_query(cx),
                InputEvent::PressEnter { secondary, .. } => p.confirm(*secondary, window, cx),
                _ => {}
            },
        );
        input.update(cx, |i, cx| i.focus(window, cx));
        let mut p = Self {
            app,
            kind,
            input,
            files,
            entries: vec![],
            selected: 0,
            status: None,
            scroll: UniformListScrollHandle::new(),
            _sub: sub,
            task: None,
        };
        p.update_query(cx);
        p
    }

    /// The entries currently listed, as shown (file paths or symbol names).
    pub fn entries(&self) -> Vec<String> {
        self.entries
            .iter()
            .map(|e| match e {
                Entry::File(f) => f.clone(),
                Entry::Symbol(s) => s.name.clone(),
            })
            .collect()
    }

    /// What is typed in the search field.
    pub fn query(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    pub fn set_query(&mut self, q: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.input
            .update(cx, |i, cx| i.set_value(q.to_string(), window, cx));
        self.update_query(cx);
    }

    fn update_query(&mut self, cx: &mut Context<Self>) {
        let query = self.input.read(cx).value().to_string();
        self.selected = 0;
        match self.kind {
            PickerKind::Files => {
                let files = self.files.clone();
                self.task = Some(cx.spawn(async move |this, cx| {
                    let found = cx
                        .background_executor()
                        .spawn(async move {
                            if query.is_empty() {
                                return files.iter().take(200).cloned().collect::<Vec<_>>();
                            }
                            let mut matcher = Matcher::new(Config::DEFAULT.match_paths());
                            let pattern =
                                Pattern::parse(&query, CaseMatching::Smart, Normalization::Smart);
                            let mut buf = Vec::new();
                            let mut scored: Vec<(u32, &String)> = files
                                .iter()
                                .filter_map(|f| {
                                    pattern
                                        .score(Utf32Str::new(f, &mut buf), &mut matcher)
                                        .map(|s| (s, f))
                                })
                                .collect();
                            scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.len().cmp(&b.1.len())));
                            scored
                                .into_iter()
                                .take(200)
                                .map(|(_, f)| f.clone())
                                .collect()
                        })
                        .await;
                    let _ = this.update(cx, |p, cx| {
                        p.entries = found.into_iter().map(Entry::File).collect();
                        cx.notify();
                    });
                }));
            }
            PickerKind::Symbols => {
                if query.len() < 2 {
                    self.entries.clear();
                    self.status = Some("Type at least 2 characters".into());
                    cx.notify();
                    return;
                }
                let app = self.app.clone();
                self.task = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(150))
                        .await;
                    let fut = app
                        .update(cx, |a, cx| a.symbol_query(query, cx))
                        .ok()
                        .flatten();
                    let Some(fut) = fut else {
                        let _ = this.update(cx, |p, cx| {
                            p.status = Some("No language server for this repository".into());
                            cx.notify();
                        });
                        return;
                    };
                    let _ = this.update(cx, |p, cx| {
                        p.status = Some("Searching…".into());
                        cx.notify();
                    });
                    let res = fut.await;
                    let loading = app
                        .read_with(cx, |a, _| a.servers_loading())
                        .unwrap_or_default();
                    let _ = this.update(cx, |p, cx| {
                        match res {
                            Ok(syms) => {
                                p.status = syms.is_empty().then(|| {
                                    if loading.is_empty() {
                                        "No symbols found".into()
                                    } else {
                                        format!("No symbols found ({loading} still indexing)")
                                            .into()
                                    }
                                });
                                p.entries = syms.into_iter().take(200).map(Entry::Symbol).collect();
                            }
                            Err(e) => p.status = Some(format!("{e}").into()),
                        }
                        cx.notify();
                    });
                }));
            }
        }
    }

    fn confirm(&mut self, new_tab: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.open(self.selected, new_tab, window, cx);
    }

    fn open(&mut self, ix: usize, new_tab: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(e) = self.entries.get(ix) else {
            return;
        };
        let (rel_or_abs, line, col) = match e {
            Entry::File(f) => (f.clone(), None, None),
            Entry::Symbol(s) => (
                s.location.path.to_string_lossy().into_owned(),
                Some(s.location.line),
                Some(s.location.col),
            ),
        };
        let _ = self.app.update(cx, |app, cx| {
            let abs = match app.worktree() {
                Some(wt) if std::path::Path::new(&rel_or_abs).is_relative() => wt.join(&rel_or_abs),
                _ => rel_or_abs.into(),
            };
            app.close_picker(window, cx);
            app.open_file(abs, line, col, new_tab, None, None, window, cx);
        });
    }

    fn move_selection(&mut self, d: i32, cx: &mut Context<Self>) {
        if self.entries.is_empty() {
            return;
        }
        self.selected = (self.selected as i32 + d).clamp(0, self.entries.len() as i32 - 1) as usize;
        self.scroll
            .scroll_to_item(self.selected, ScrollStrategy::Center);
        cx.notify();
    }

    fn render_entry(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let p = palette(cx);
        let selected = ix == self.selected;
        let mono = cx.theme().mono_font_family.clone();
        let content = match &self.entries[ix] {
            Entry::File(f) => {
                let (dir, name) = f
                    .rsplit_once('/')
                    .map(|(d, n)| (format!("{d}/"), n.to_string()))
                    .unwrap_or((String::new(), f.clone()));
                div()
                    .flex()
                    .gap_2()
                    .child(name)
                    .child(div().text_color(p.muted).child(dir))
            }
            Entry::Symbol(s) => div()
                .flex()
                .gap_2()
                .child(
                    div()
                        .w(px(48.))
                        .text_color(p.muted)
                        .font_family(mono)
                        .child(s.kind.clone()),
                )
                .child(s.name.clone())
                .child(div().text_color(p.muted).child(format!(
                    "{} · {}",
                    s.container.clone().unwrap_or_default(),
                    super::app::shorten_external(&s.location.path)
                ))),
        };
        div()
            .id(("pick", ix))
            .w_full()
            .h(px(26.))
            .px_3()
            .flex()
            .items_center()
            .whitespace_nowrap()
            .overflow_hidden()
            .rounded_sm()
            .cursor_pointer()
            .when(selected, |d| d.bg(p.highlight))
            .hover(|s| s.bg(p.hover))
            .child(content)
            .on_click(cx.listener(move |p, ev: &ClickEvent, window, cx| {
                p.open(ix, ev.modifiers().secondary(cx), window, cx)
            }))
            .into_any_element()
    }
}

impl Render for Picker {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let view = cx.entity().downgrade();
        v_flex()
            .w(px(640.))
            .max_h(px(480.))
            .p_2()
            .gap_2()
            .bg(cx.theme().popover)
            .border_1()
            .border_color(p.border)
            .rounded_lg()
            .shadow_lg()
            .on_key_down(cx.listener(
                |p, ev: &KeyDownEvent, _, cx| match ev.keystroke.key.as_str() {
                    "up" => p.move_selection(-1, cx),
                    "down" => p.move_selection(1, cx),
                    _ => {}
                },
            ))
            .child(Input::new(&self.input))
            .children(
                self.status
                    .clone()
                    .map(|s| div().px_2().text_size(UI_SIZE).text_color(p.muted).child(s)),
            )
            .child(
                div()
                    .relative()
                    .h(px(400.))
                    .child(
                        uniform_list("picker", self.entries.len(), move |range, _, cx| {
                            range
                                .map(|ix| {
                                    view.update(cx, |p, cx| p.render_entry(ix, cx))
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
