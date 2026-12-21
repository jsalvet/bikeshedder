//! Virtualized code surface used for both the multi-file Changes diff and single files.

use super::app::{DiffMode, ReviewApp};
use super::motion::{self, Ease, Frames, Tween, mix};
use super::threads::{self, Composer, ComposerTarget};
use super::*;
use crate::classify::{self, Category, Reason};
use crate::diff_model::LineKind;
use crate::forge::Discussion;
use crate::search::{SearchOptions, TextFinder};
use crate::session::{ChangedFile, TextFile};
use crate::words::Changed;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub enum ViewKind {
    Changes,
    File(PathBuf),
}

#[derive(Clone)]
pub enum Text {
    Owned(Arc<str>),
    File(Arc<TextFile>, u32),
}

impl Text {
    pub fn as_str(&self) -> &str {
        match self {
            Text::Owned(s) => s,
            Text::File(f, n) => f.line(*n).unwrap_or(""),
        }
    }
}

#[derive(Clone)]
pub struct LineRow {
    /// Index into the diff's files, or `usize::MAX` in a file view.
    pub file: usize,
    pub kind: LineKind,
    pub old: Option<u32>,
    pub new: Option<u32>,
    pub text: Text,
    /// The words that changed within the line.
    pub changed: Changed,
    /// A removed line of another file (`file`), shown where its block moved to with edits.
    /// It can't take a comment here.
    pub moved_from: bool,
}

/// How many hidden lines one click on "Show 20 lines" opens, as on GitHub and GitLab.
pub const GAP_STEP: u32 = 20;

/// Which way to open a gap of unchanged lines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Expand {
    /// Below the hunk above the gap.
    Down,
    /// Above the hunk below the gap.
    Up,
    All,
}

#[derive(Clone)]
pub enum Row {
    Overview,
    FileHeader(usize),
    FileTop,
    ThreadGroup {
        file: usize,
        label: SharedString,
        ids: Vec<String>,
        key: String,
    },
    /// Hidden unchanged lines. `above`/`below`: a hunk borders the gap there, so it can be
    /// opened from that side.
    Gap {
        file: usize,
        gap: usize,
        old_start: u32,
        new_start: u32,
        count: u32,
        section: SharedString,
        above: bool,
        below: bool,
    },
    /// Skippable changed lines folded away; `start` indexes the hunk's lines.
    Fold {
        file: usize,
        hunk: usize,
        start: usize,
        count: usize,
        label: SharedString,
    },
    Line(LineRow),
    Thread(String),
    Composer,
    Notice(SharedString),
}

/// What hides a thread from the rows: a closed group of threads, or its file, collapsed.
#[derive(Clone, Debug)]
enum Hidden {
    Group(String),
    File(String),
}

/// A thread still open for the reader to settle: resolvable, and not resolved yet.
pub fn needs_resolving(d: &Discussion) -> bool {
    d.resolvable && !d.resolved && !d.is_system()
}

/// Whether a thread anchored at `a` belongs to the changed file `f`.
fn on_file(a: &crate::forge::Anchor, f: &ChangedFile) -> bool {
    a.new_path == f.diff.new_path
        || a.old_path == f.diff.old_path && f.diff.status == crate::diff_model::FileStatus::Deleted
}

/// The height of a row that stands for hidden lines.
const SUMMARY_HEIGHT: Pixels = px(24.);
/// A file's header bar, and the room above it in its row.
const HEADER_HEIGHT: Pixels = px(32.);
const HEADER_GAP: Pixels = px(12.);

/// How long rows take to slide in or out.
const SLIDE: Duration = Duration::from_millis(200);

/// A stretch of rows giving way to another: a file's lines opening or shutting, a fold or a gap
/// replaced by its lines, threads coming out of their group. The old rows are clipped away while
/// the new ones are revealed, so the rows below follow evenly.
/// A file shut from its header held at the top of the view: only its lines in view slide shut,
/// up into the header, and those above go at once.
#[derive(Clone, Copy)]
struct HeldShut {
    /// The file's index in the diff.
    file: usize,
    /// The first row in view under the header, and its top from the top of the view.
    first: usize,
    top: Pixels,
}

/// The scroll easing from where a file shut from its held header set off (lines in view kept in
/// place) to where it ends: its header's bar right at the top.
struct HeldSettle {
    file: usize,
    from: Pixels,
    tween: Tween,
    /// The offset set last frame: any other means the reader scrolled, and this stops.
    last: Pixels,
}

struct Slide {
    tween: Tween,
    /// The rows on their way out, kept until they have slid away.
    out: Vec<Row>,
    /// The sliding rows' full heights, as they are listed: one block above the other. Those
    /// coming in are estimated until they are first drawn.
    heights: Rc<RefCell<Vec<Pixels>>>,
    /// How many of them are in the upper block, and whether that is the one coming in.
    upper: usize,
    upper_in: bool,
    /// Whether each block hangs on to the rows below it rather than those above: lines between a
    /// file's name and its first hunk come out from under the name, moving with the hunk.
    hangs: [bool; 2],
    /// How much shows of the rows coming in as they set off, and of those going out at the end:
    /// the height of the fold or gap that stands for them, whose place they take.
    rest: Pixels,
    /// Room below the first row: rows past it are off screen and don't slide.
    room: Pixels,
    /// Where the sliding rows are in `rows`.
    range: Range<usize>,
    /// How much of each row shows this frame.
    shown: Vec<Pixels>,
    /// What these rows were, to tell when they are turned back (`None`: they can't be), and what
    /// they are becoming.
    was: Option<u64>,
    now: u64,
    frames: Frames,
}

impl Slide {
    /// Whether the `k`th sliding row is coming in.
    fn comes_in(&self, k: usize) -> bool {
        (k < self.upper) == self.upper_in
    }

    fn hangs(&self, k: usize) -> bool {
        self.hangs[(k >= self.upper) as usize]
    }

    /// Clip each row to what shows at `now`.
    fn layout(&mut self, now: Instant) {
        let e = self.tween.at(now);
        let heights = self.heights.borrow();
        let clip = |heights: &[Pixels], comes_in: bool, hangs: bool| {
            let sum = heights.iter().fold(px(0.), |a, h| a + *h);
            // Rows past the room are cut off below; hanging ones must all pass to end in place.
            let total = if hangs { sum } else { sum.min(self.room) };
            let reveal = if comes_in {
                mix(self.rest, total, e)
            } else {
                mix(total, self.rest, e)
            };
            // What shows is the top of the block, or its bottom if it hangs.
            let mut top = if hangs { reveal - sum } else { px(0.) };
            let mut shown = vec![];
            for h in heights {
                shown.push(if hangs {
                    (top + *h).clamp(px(0.), *h)
                } else {
                    (reveal - top).clamp(px(0.), *h)
                });
                top += *h;
            }
            shown
        };
        let (upper, lower) = heights.split_at(self.upper);
        self.shown = [
            clip(upper, self.upper_in, self.hangs[0]),
            clip(lower, !self.upper_in, self.hangs[1]),
        ]
        .concat();
    }

    /// Turn back from where it is: the rows going out come in again. `rows` are those on screen.
    fn turn_back(mut self, rows: &[Row], now: Instant) -> Self {
        let split = self.range.start + self.upper;
        self.out = if self.upper_in {
            &rows[self.range.start..split]
        } else {
            &rows[split..self.range.end]
        }
        .to_vec();
        self.upper_in = !self.upper_in;
        self.tween = self.tween.reversed(now);
        (self.was, self.now) = (Some(self.now), self.was.unwrap_or_default());
        self
    }
}

/// What makes two rows the same one, across rebuilds of the same list of files.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum SameRow {
    Overview,
    Header(usize),
    FileTop,
    Group(String),
    Gap(usize, usize),
    Fold(usize, usize, usize, usize),
    Line {
        file: usize,
        old: Option<u32>,
        new: Option<u32>,
        moved_from: bool,
    },
    Thread(String),
    Composer,
    Notice(SharedString),
}

impl SameRow {
    fn of(row: &Row) -> Self {
        match row {
            Row::Overview => Self::Overview,
            Row::FileHeader(f) => Self::Header(*f),
            Row::FileTop => Self::FileTop,
            Row::ThreadGroup { key, .. } => Self::Group(key.clone()),
            Row::Gap { file, gap, .. } => Self::Gap(*file, *gap),
            Row::Fold {
                file,
                hunk,
                start,
                count,
                ..
            } => Self::Fold(*file, *hunk, *start, *count),
            Row::Line(l) => Self::Line {
                file: l.file,
                old: l.old,
                new: l.new,
                moved_from: l.moved_from,
            },
            Row::Thread(id) => Self::Thread(id.clone()),
            Row::Composer => Self::Composer,
            Row::Notice(t) => Self::Notice(t.clone()),
        }
    }

    /// Whether it keeps its place among the others. The rest follow the row above them: a
    /// thread can move to another line, and lines moved from another file can show twice.
    fn keeps_order(&self) -> bool {
        matches!(
            self,
            Self::Overview
                | Self::Header(_)
                | Self::Group(_)
                | Self::Gap(..)
                | Self::Fold(..)
                | Self::Line {
                    moved_from: false,
                    ..
                }
        )
    }

    fn hash_all(rows: &[Row]) -> u64 {
        use std::hash::{DefaultHasher, Hash as _, Hasher as _};
        let mut h = DefaultHasher::new();
        for r in rows {
            Self::of(r).hash(&mut h);
        }
        h.finish()
    }
}

/// The stretches where `new` differs from `old` (`None` rows are never the same): which rows
/// of `old` became which of `new`.
fn changed_rows(old: &[Option<SameRow>], new: &[SameRow]) -> Vec<(Range<usize>, Range<usize>)> {
    let at: HashMap<&SameRow, usize> = old
        .iter()
        .enumerate()
        .filter_map(|(i, r)| r.as_ref().filter(|r| r.keeps_order()).map(|r| (r, i)))
        .collect();
    let mut changes = vec![];
    // Where the next unchanged row can be, in each.
    let (mut o, mut n) = (0, 0);
    for (i, row) in new.iter().enumerate() {
        let same = if row.keeps_order() {
            at.get(row).copied().filter(|at| *at >= o)
        } else {
            (n == i && old.get(o).is_some_and(|r| r.as_ref() == Some(row))).then_some(o)
        };
        let Some(same) = same else { continue };
        if same > o || i > n {
            changes.push((o..same, n..i));
        }
        (o, n) = (same + 1, i + 1);
    }
    if o < old.len() || n < new.len() {
        changes.push((o..old.len(), n..new.len()));
    }
    changes
}

/// A row whose height changes: a resolved thread opening or shutting, or the comment box
/// appearing or going away. Each frame the row is clipped to a height between `from` and its
/// target, eased like a file's slide.
struct Grow {
    key: GrowKey,
    from: Pixels,
    /// Where it ends; `None`: the row's natural height, measured as it is drawn.
    to: Option<Pixels>,
    tween: Tween,
    natural: Rc<std::cell::Cell<Option<Pixels>>>,
    end: GrowEnd,
    shown: Pixels,
    frames: Frames,
}

#[derive(Clone, PartialEq, Eq)]
enum GrowKey {
    Thread(String),
    Composer,
}

/// What happens once a row has finished shrinking.
enum GrowEnd {
    Keep,
    /// Shut the resolved thread (it stays drawn open while it shrinks).
    CloseGroup(String),
    /// Drop the comment box (it stays drawn while it shrinks).
    DropComposer,
}

impl Grow {
    fn step(&mut self, now: Instant) {
        let target = self.to.or(self.natural.get()).unwrap_or(self.from);
        self.shown = mix(self.from, target, self.tween.at(now));
    }
}

/// Clip `row` to the top `shown` of it, or the bottom, and report its full height once it is laid out.
fn clip_row(
    row: AnyElement,
    shown: Pixels,
    bottom: bool,
    on_height: impl Fn(Pixels) + 'static,
) -> AnyElement {
    div()
        .w_full()
        .h(shown)
        .overflow_hidden()
        .flex()
        .flex_col()
        .when(bottom, |d| d.justify_end())
        .child(div().w_full().flex_shrink_0().child(row))
        .on_children_prepainted(move |b, _, _| {
            if let Some(b) = b.first() {
                on_height(b.size.height);
            }
        })
        .into_any_element()
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum RowKey {
    Overview,
    Header(String),
    Line(String, Option<u32>, Option<u32>),
    Thread(String),
    Gap(String, usize),
    Fold(String, usize, usize),
    Other(usize),
}

struct FindState {
    input: Entity<InputState>,
    matches: Vec<(usize, Range<usize>)>,
    current: usize,
    _sub: Subscription,
    /// What `matches` are for.
    query: String,
}

/// Text the reader selected with the mouse: from where the button went down (`anchor`) to where
/// the pointer is (`head`), each a row and a byte in that row's line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub anchor: (usize, usize),
    pub head: (usize, usize),
}

impl Selection {
    fn at(row: usize, ix: usize) -> Self {
        Self {
            anchor: (row, ix),
            head: (row, ix),
        }
    }

    /// Its two ends, the first one first.
    pub fn ordered(&self) -> ((usize, usize), (usize, usize)) {
        if self.anchor <= self.head {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        }
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }

    /// The bytes of row `row`, `len` long, that it covers.
    fn in_row(&self, row: usize, len: usize) -> Option<Range<usize>> {
        let (start, end) = self.ordered();
        if self.is_empty() || row < start.0 || row > end.0 {
            return None;
        }
        let from = if row == start.0 { start.1.min(len) } else { 0 };
        let to = if row == end.0 { end.1.min(len) } else { len };
        Some(from..to)
    }
}

struct ContextMenu {
    position: Point<Pixels>,
    row: usize,
    word: Option<(Range<usize>, String)>,
}

/// How far a key scrolls.
#[derive(Clone, Copy)]
pub enum Scroll {
    Lines(f32),
    Pages(f32),
    Top,
    Bottom,
}

pub struct CodeView {
    app: WeakEntity<ReviewApp>,
    pub kind: ViewKind,
    pub rows: Vec<Row>,
    list: ListState,
    /// The list's width when its undrawn rows were last given a height; see `watch_list_width`.
    list_width: Pixels,
    collapsed: HashMap<String, bool>,
    /// Lines opened in a gap, (path, gap) -> (from its top, from its bottom).
    expanded_gaps: HashMap<(String, usize), (u32, u32)>,
    /// Folds the user opened: (path, hunk, first line).
    expanded_folds: HashSet<(String, usize, usize)>,
    open_groups: HashSet<String>,
    pub composer: Option<Composer>,
    hovered: Option<(usize, usize)>,
    cmd_word: Option<(usize, Range<usize>)>,
    cursor: Option<(usize, usize)>,
    selection: Option<Selection>,
    /// The left button went down on a line and is still down: moving the pointer selects.
    selecting: bool,
    /// Where the pointer is during that drag, and the ticks scrolling the list while it is held
    /// near or past the list's top or bottom.
    drag_pointer: Option<Point<Pixels>>,
    drag_scroll: Option<Task<()>>,
    find: Option<FindState>,
    menu: Option<ContextMenu>,
    file_rel: Option<String>,
    file_text: Option<Arc<TextFile>>,
    match_index: HashMap<usize, Vec<Range<usize>>>,
    flash: Option<usize>,
    built_gen: u64,
    pending_reveal: Option<(u32, Option<usize>)>,
    pending_file: Option<String>,
    /// A file shut from its header held at the top, waiting for the rows.
    held_shut: Option<HeldShut>,
    /// Its header easing back fully into view as its lines slide shut.
    held_settle: Option<HeldSettle>,
    /// A jump to the next (1) or previous (-1) unresolved thread, waiting for the rows.
    pending_thread: Option<i32>,
    /// The thread the last such jump went to.
    current_thread: Option<String>,
    /// Files listed when rows were last built, and which of them showed their lines.
    listed: Vec<String>,
    open: HashSet<String>,
    slides: Vec<Slide>,
    /// The next rebuild shows something the reader opened or shut: slide it.
    slide_next: bool,
    /// The noise level the rows were built for.
    noise: Option<classify::Level>,
    grows: Vec<Grow>,
    /// A resolved thread's height while shut, noted as it opens, to shrink back to.
    shut_heights: HashMap<String, Pixels>,
    /// The comment box's row and that row's height before the box opened.
    composer_from: Option<(GrowKey, Pixels)>,
    focus: FocusHandle,
    _observe: Subscription,
}

pub fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The identifier around byte offset `ix`.
pub fn word_at(text: &str, ix: usize) -> Option<(Range<usize>, String)> {
    let ix = ix.min(text.len());
    // The character under the pointer must itself be part of an identifier.
    if text[ix..].chars().next().is_some_and(|c| !is_ident(c)) {
        return None;
    }
    let mut start = ix;
    while start > 0 {
        let c = text[..start].chars().next_back()?;
        if !is_ident(c) {
            break;
        }
        start -= c.len_utf8();
    }
    let mut end = ix;
    while end < text.len() {
        let c = text[end..].chars().next()?;
        if !is_ident(c) {
            break;
        }
        end += c.len_utf8();
    }
    (start < end).then(|| (start..end, text[start..end].to_string()))
}

impl CodeView {
    pub fn new(
        app: WeakEntity<ReviewApp>,
        kind: ViewKind,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let observe = match app.upgrade() {
            Some(a) => cx.observe(&a, |_, _, cx| cx.notify()),
            None => cx.observe(&cx.entity(), |_, _, _| {}),
        };
        let mut v = Self {
            app,
            kind,
            rows: vec![],
            list: ListState::new(0, ListAlignment::Top, px(600.)),
            list_width: px(0.),
            collapsed: HashMap::new(),
            expanded_gaps: HashMap::new(),
            expanded_folds: HashSet::new(),
            open_groups: HashSet::new(),
            composer: None,
            hovered: None,
            cmd_word: None,
            cursor: None,
            selection: None,
            selecting: false,
            drag_pointer: None,
            drag_scroll: None,
            find: None,
            menu: None,
            file_rel: None,
            file_text: None,
            match_index: HashMap::new(),
            flash: None,
            built_gen: 0,
            pending_reveal: None,
            pending_file: None,
            held_shut: None,
            held_settle: None,
            pending_thread: None,
            current_thread: None,
            listed: vec![],
            open: HashSet::new(),
            slides: vec![],
            slide_next: false,
            noise: None,
            grows: vec![],
            shut_heights: HashMap::new(),
            composer_from: None,
            focus: cx.focus_handle(),
            _observe: observe,
        };
        let _ = &mut v;
        v
    }

    fn stale(&self, cx: &App) -> bool {
        self.app(cx).is_some_and(|a| a.generation != self.built_gen)
    }

    pub fn app_handle(&self) -> WeakEntity<ReviewApp> {
        self.app.clone()
    }

    pub fn is_group_open(&self, key: &str) -> bool {
        self.open_groups.contains(key)
    }

    pub fn scroll_top(&self) -> ListOffset {
        self.list.logical_scroll_top()
    }

    pub fn scroll_by(&mut self, d: Pixels) {
        self.list.scroll_by(d);
    }

    /// Scroll as a key asks to.
    pub fn scroll(&mut self, to: Scroll, cx: &mut Context<Self>) {
        match to {
            Scroll::Lines(n) => self.list.scroll_by(line_height(cx) * n),
            // A page keeps a line or two of the last one in view.
            Scroll::Pages(n) => self.list.scroll_by(
                (self.list.viewport_bounds().size.height - line_height(cx) * 2.)
                    .max(line_height(cx))
                    * n,
            ),
            Scroll::Top => self.list.scroll_to(ListOffset::default()),
            Scroll::Bottom => self.list.scroll_to_end(),
        }
        cx.notify();
    }

    pub fn scroll_to_offset(&mut self, off: ListOffset) {
        self.list.scroll_to(off);
    }

    /// Run `f` on the app once this view's event handler has returned. Navigating saves the
    /// current view's scroll position, which can't be read while the view is being updated.
    fn with_app_later(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut ReviewApp, &mut Window, &mut Context<ReviewApp>) + 'static,
    ) {
        let app = self.app.clone();
        window.defer(cx, move |window, cx| {
            let _ = app.update(cx, |app, cx| f(app, window, cx));
        });
    }

    fn app<'a>(&self, cx: &'a App) -> Option<&'a ReviewApp> {
        self.app.upgrade().map(|a| a.read(cx))
    }

    fn row_key(&self, ix: usize, cx: &App) -> RowKey {
        let Some(row) = self.rows.get(ix) else {
            return RowKey::Other(ix);
        };
        let path = |file: usize| -> String {
            if file == usize::MAX {
                return self.file_rel.clone().unwrap_or_default();
            }
            self.app(cx)
                .and_then(|a| {
                    a.diff()
                        .and_then(|d| d.files.get(file))
                        .map(|f| f.path().to_string())
                })
                .unwrap_or_default()
        };
        match row {
            Row::Overview => RowKey::Overview,
            Row::FileHeader(f) => RowKey::Header(path(*f)),
            Row::Line(l) => RowKey::Line(path(l.file), l.old, l.new),
            Row::Thread(id) => RowKey::Thread(id.clone()),
            Row::Gap { file, gap, .. } => RowKey::Gap(path(*file), *gap),
            Row::Fold {
                file, hunk, start, ..
            } => RowKey::Fold(path(*file), *hunk, *start),
            _ => RowKey::Other(ix),
        }
    }

    /// Recompute rows from app data, keeping the scroll position anchored to the same content.
    pub fn rebuild(&mut self, cx: &mut Context<Self>) {
        self.built_gen = self.app(cx).map(|a| a.generation).unwrap_or(0);
        let top = self.list.logical_scroll_top();
        let anchor = (!self.rows.is_empty()).then(|| self.row_key(top.item_ix, cx));
        let selected = self.selection.map(|s| {
            (
                (self.row_key(s.anchor.0, cx), s.anchor.1),
                (self.row_key(s.head.0, cx), s.head.1),
            )
        });
        let mut rows = match &self.kind {
            ViewKind::Changes => self.build_changes(cx),
            ViewKind::File(p) => {
                let p = p.clone();
                self.build_file(&p, cx)
            }
        };
        if matches!(self.kind, ViewKind::Changes) {
            // What the reader opens or shuts slides, and so does what another noise level shows or
            // hides. Anything else (new comments, another mode, a new version) just redraws.
            let (listed, open) = self.files_shown(&rows, cx);
            let noise = self.app(cx).map(|a| a.noise);
            let start =
                std::mem::take(&mut self.slide_next) || open != self.open || noise != self.noise;
            if listed != self.listed {
                self.slides.clear();
            } else if start && self.animates(cx) || !self.slides.is_empty() {
                rows = self.slide_rows(rows, start && self.animates(cx), cx);
            }
            (self.listed, self.open, self.noise) = (listed, open, noise);
        }
        self.rows = rows;
        // Rows not drawn yet count as a line of code, so the scrollbar is about right from the
        // start; their own height replaces that once they are drawn.
        self.list
            .reset_with_uniform_height(self.rows.len(), line_height(cx));
        if let Some(anchor) = anchor {
            let ix = (0..self.rows.len()).find(|&i| self.row_key(i, cx) == anchor);
            if let Some(ix) = ix {
                self.list.scroll_to(ListOffset {
                    item_ix: ix,
                    offset_in_item: top.offset_in_item,
                });
            } else {
                self.list.scroll_to(ListOffset {
                    item_ix: top.item_ix.min(self.rows.len().saturating_sub(1)),
                    offset_in_item: px(0.),
                });
            }
        }
        if let Some(held) = self.held_shut.take() {
            let header = self
                .rows
                .iter()
                .position(|r| matches!(r, Row::FileHeader(f) if *f == held.file));
            if let Some(ix) = header {
                // Its lines left in view stay where they were as they set off; without them,
                // the file's header is all that is left of it.
                let offset = if self.animates(cx) {
                    let from = HEADER_GAP + HEADER_HEIGHT - held.top;
                    self.held_settle = Some(HeldSettle {
                        file: held.file,
                        from,
                        tween: Tween::new(motion::now(cx), SLIDE, Ease::InOut),
                        last: from,
                    });
                    from
                } else {
                    px(0.)
                };
                self.list.scroll_to(ListOffset {
                    item_ix: ix,
                    offset_in_item: offset,
                });
            }
        }
        // The selection stays on its lines, and goes when one of its ends is no longer shown.
        self.selection = selected.and_then(|(anchor, head)| {
            let find = |(key, ix): (RowKey, usize)| {
                (0..self.rows.len())
                    .find(|&i| self.row_key(i, cx) == key)
                    .map(|i| (i, ix))
            };
            Some(Selection {
                anchor: find(anchor)?,
                head: find(head)?,
            })
        });
        if self.selection.is_none() {
            self.end_drag();
        }
        self.recompute_find(cx);
        if let Some((line, col)) = self.pending_reveal.take() {
            self.reveal_line(line, col, cx);
        }
        if let Some(path) = self.pending_file.take() {
            self.reveal_file(&path, cx);
        }
        if let Some(dir) = self.pending_thread.take() {
            self.jump_thread(dir, cx);
        }
        cx.notify();
    }

    /// The files listed in `rows`, and those whose lines show.
    fn files_shown(&self, rows: &[Row], cx: &App) -> (Vec<String>, HashSet<String>) {
        let Some(diff) = self.app(cx).and_then(|a| a.diff()) else {
            return (vec![], HashSet::new());
        };
        let mut listed = vec![];
        let mut open = HashSet::new();
        for (i, r) in rows.iter().enumerate() {
            if let Row::FileHeader(fi) = r {
                let Some(f) = diff.files.get(*fi) else {
                    continue;
                };
                listed.push(f.path().to_string());
                if rows
                    .get(i + 1)
                    .is_some_and(|n| !matches!(n, Row::FileHeader(_)))
                {
                    open.insert(f.path().to_string());
                }
            }
        }
        (listed, open)
    }

    /// Put the rows that are sliding into freshly built `new` ones: slides under way carry on,
    /// or turn back if their rows did; with `start`, whatever else changed on screen sets off.
    fn slide_rows(&mut self, new: Vec<Row>, start: bool, cx: &App) -> Vec<Row> {
        let now = motion::now(cx);
        let mut slides = std::mem::take(&mut self.slides);
        let mut old: Vec<_> = self.rows.iter().map(|r| Some(SameRow::of(r))).collect();
        for s in &slides {
            old[s.range.clone()].fill(None);
        }
        let changes = changed_rows(&old, &new.iter().map(SameRow::of).collect::<Vec<_>>());
        let mut rows = Vec::with_capacity(new.len());
        let mut new = new.into_iter();
        let mut taken = 0;
        for (was, becomes) in changes {
            rows.extend(new.by_ref().take(becomes.start - taken));
            taken = becomes.end;
            let mut incoming: Vec<Row> = new.by_ref().take(becomes.len()).collect();
            let hash = SameRow::hash_all(&incoming);
            let slide = match slides.iter().position(|s| s.range == was) {
                Some(i) if slides[i].now == hash => Some(slides.swap_remove(i)),
                Some(i) if slides[i].was == Some(hash) => {
                    Some(slides.swap_remove(i).turn_back(&self.rows, now))
                }
                _ if start => self.new_slide(
                    was,
                    &incoming,
                    new.as_slice().first(),
                    hash,
                    &slides,
                    now,
                    line_height(cx),
                ),
                _ => None,
            };
            let Some(mut s) = slide else {
                rows.extend(incoming);
                continue;
            };
            let at = rows.len();
            let n = s.heights.borrow().len();
            incoming.truncate(if s.upper_in { s.upper } else { n - s.upper });
            if s.upper_in {
                rows.extend(incoming);
                rows.extend(s.out.iter().cloned());
            } else {
                rows.extend(s.out.iter().cloned());
                rows.extend(incoming);
            }
            s.range = at..at + n;
            s.layout(now);
            self.slides.push(s);
        }
        rows.extend(new);
        rows
    }

    /// Slide the rows at `was` out and `incoming` in, if that happens on screen. Rows of `slides`
    /// among them set off from what shows of them now. `below` is the row after them, `line` the
    /// height of a line.
    fn new_slide(
        &self,
        was: Range<usize>,
        incoming: &[Row],
        below: Option<&Row>,
        hash: u64,
        slides: &[Slide],
        now: Instant,
        line: Pixels,
    ) -> Option<Slide> {
        let view = self.list.viewport_bounds();
        let bounds = |ix| self.list.bounds_for_item(ix);
        // Shut from the header held at the top: what is out of sight above goes at once.
        let held = self
            .held_shut
            .filter(|h| was.contains(&h.first) && h.first > was.start);
        let was = held.map_or(was.clone(), |h| h.first..was.end);
        let top = if was.is_empty() {
            was.start
                .checked_sub(1)
                .and_then(bounds)
                .map(|b| b.bottom())
                .or_else(|| Some(bounds(was.end)?.top()))
        } else {
            bounds(was.start).map(|b| b.top())
        }?;
        let room = view.bottom() - top;
        if top < view.top() - px(1.) && held.is_none() || room <= px(0.) {
            return None;
        }
        let sliding = slides.iter().find(|s| s.range == was);
        let turned = slides
            .iter()
            .any(|s| s.range.start < was.end && was.start < s.range.end);
        let (mut out, mut out_heights, mut rest) = (vec![], vec![], px(0.));
        if let Some(s) = sliding.filter(|s| s.out.is_empty()) {
            // More of the same, like a gap opened twice: go on from what shows.
            rest = s.shown.iter().fold(px(0.), |a, h| a + *h);
        } else {
            let mut sum = px(0.);
            for ix in was.clone() {
                let shown = slides
                    .iter()
                    .find(|s| s.range.contains(&ix))
                    .and_then(|s| s.shown.get(ix - s.range.start).copied());
                let Some(h) = shown
                    .or_else(|| bounds(ix).map(|b| b.size.height))
                    .filter(|_| sum < room)
                else {
                    break;
                };
                out.push(self.rows[ix].clone());
                out_heights.push(h);
                sum += h;
            }
        }
        // Only rows that can be seen slide in; their heights are measured as they're drawn.
        let mut sum = px(0.);
        let mut in_heights: Vec<Pixels> = incoming
            .iter()
            .map(|_| line)
            .take_while(|h| {
                let fits = sum < room;
                sum += *h;
                fits
            })
            .collect();
        // A fold or a gap doesn't slide: its lines take its place at once and open out from its
        // height, or shut to it, so that only what is below them moves.
        let summary = |r: Option<&Row>| matches!(r, Some(Row::Fold { .. } | Row::Gap { .. }));
        let only_summary = |rows: &[Row]| rows.len() == 1 && summary(rows.first());
        if only_summary(&out) && !incoming.is_empty() && !summary(incoming.first()) {
            rest = out_heights[0];
            (out, out_heights) = (vec![], vec![]);
        } else if only_summary(incoming) && !out.is_empty() {
            rest = SUMMARY_HEIGHT;
            in_heights = vec![];
        }
        let upper_in = summary(incoming.first()) && !summary(out.first());
        let (upper, lower) = if upper_in {
            (in_heights, out_heights)
        } else {
            (out_heights, in_heights)
        };
        // With no code above but some below, lines belong to what is below.
        let above = was.start.checked_sub(1).and_then(|ix| self.rows.get(ix));
        let hang = matches!(above, Some(Row::FileHeader(_) | Row::Gap { .. }))
            && matches!(below, Some(Row::Line(_)));
        let (summary_in, summary_out) = (summary(incoming.first()), summary(out.first()));
        let hangs = if upper_in {
            [!summary_in, !summary_out]
        } else {
            [!summary_out, !summary_in]
        }
        .map(|lines| hang && lines);
        Some(Slide {
            tween: Tween::new(now, SLIDE, Ease::InOut),
            // Only part of it: it can't turn back into the whole of what it was.
            was: (!turned && held.is_none()).then(|| SameRow::hash_all(&self.rows[was])),
            now: hash,
            upper: upper.len(),
            upper_in,
            hangs,
            heights: Rc::new(RefCell::new([upper, lower].concat())),
            out,
            rest,
            room,
            range: 0..0,
            shown: vec![],
            frames: Frames::default(),
        })
    }

    pub fn is_collapsed(&self, f: &ChangedFile, app: &ReviewApp) -> bool {
        if let Some(c) = self.collapsed.get(f.path()) {
            return *c;
        }
        if app.is_viewed(f.path(), &f.fingerprint) || f.diff.line_count() > 2500 {
            return true;
        }
        match f.class.category {
            _ if !may_hide_as_noise(f, app) => false,
            // Generated files start collapsed at every level; from Generated up they also leave the sidebar.
            Category::Generated => true,
            _ => hides(f, app),
        }
    }

    pub fn expand_fold(&mut self, path: String, hunk: usize, start: usize, cx: &mut Context<Self>) {
        self.expanded_folds.insert((path, hunk, start));
        self.slide_next = true;
        self.rebuild(cx);
    }

    pub fn toggle_collapsed(&mut self, path: &str, collapsed: bool, cx: &mut Context<Self>) {
        self.collapsed.insert(path.to_string(), collapsed);
        if !collapsed {
            // Expanded generated/large files get highlighted on demand.
            let app = self.app.clone();
            let path = path.to_string();
            cx.defer(move |cx| {
                let _ = app.update(cx, |app, cx| {
                    let Some(d) = app.diff().cloned() else { return };
                    if let Some(f) = d.files.iter().find(|f| f.path() == path) {
                        if let Some(t) = &f.new_text {
                            app.request_highlight(
                                d.to.clone(),
                                f.diff.new_path.clone(),
                                t.clone(),
                                cx,
                            );
                        }
                        if let Some(t) = &f.old_text {
                            app.request_highlight(
                                d.from.clone(),
                                f.diff.old_path.clone(),
                                t.clone(),
                                cx,
                            );
                        }
                    }
                });
            });
        }
        self.rebuild(cx);
    }

    fn build_changes(&mut self, cx: &mut Context<Self>) -> Vec<Row> {
        let Some(app) = self.app(cx) else {
            return vec![];
        };
        let Some(diff) = app.diff().cloned() else {
            return vec![];
        };
        let mode = app.mode;
        let discussions: Vec<Discussion> = app.discussions().to_vec();
        let mut rows = vec![Row::Overview];

        // A new general comment is written right under the button that opened it: placed after
        // every existing comment, it opened out of sight when there were many.
        if self
            .composer
            .as_ref()
            .is_some_and(|c| matches!(c.target, ComposerTarget::General))
        {
            rows.push(Row::Composer);
        }
        // General discussion (not attached to a line).
        for d in discussions
            .iter()
            .filter(|d| d.anchor.is_none() && !d.is_system())
        {
            rows.push(Row::Thread(d.id.clone()));
        }
        if diff.files.is_empty() {
            rows.push(Row::Notice(if mode == DiffMode::Since {
                "No changes since your last review.".into()
            } else {
                "This merge request has no changes.".into()
            }));
        }

        for (fi, f) in diff.files.iter().enumerate() {
            rows.push(Row::FileHeader(fi));
            if self.is_collapsed(f, app) {
                continue;
            }
            let path = f.path().to_string();
            // Place threads.
            let mut on_line: HashMap<(bool, u32), Vec<String>> = HashMap::new();
            let mut outdated = vec![];
            let mut unplaced = vec![];
            let lines: Vec<&crate::diff_model::DiffLine> =
                f.diff.hunks.iter().flat_map(|h| &h.lines).collect();
            for d in discussions
                .iter()
                .filter(|d| d.anchor.as_ref().is_some_and(|a| on_file(a, f)))
            {
                let a = d.anchor.as_ref().unwrap();
                // An outdated thread goes on the line its own line became, once that is known.
                let followed = d
                    .outdated
                    .then(|| app.outdated_at.get(&d.id).copied())
                    .flatten();
                if d.outdated && followed.is_none() {
                    outdated.push(d.id.clone());
                    continue;
                }
                let key = followed.or(match (a.new_line, a.old_line) {
                    (Some(n), _) => Some((true, n)),
                    (None, Some(o)) => Some((false, o)),
                    _ => None,
                });
                let key = key.filter(|(new_side, _)| *new_side || mode == DiffMode::All);
                let visible = key.is_some_and(|(new_side, n)| {
                    lines.iter().any(|l| {
                        if new_side {
                            l.kind != LineKind::Removed && l.new_no == Some(n)
                        } else {
                            l.kind == LineKind::Removed && l.old_no == Some(n)
                        }
                    }) || self.expanded_gaps.keys().any(|(p, _)| *p == path)
                });
                match key {
                    Some(k) if visible => on_line.entry(k).or_default().push(d.id.clone()),
                    _ if d.outdated => outdated.push(d.id.clone()),
                    _ => unplaced.push(d.id.clone()),
                }
            }
            if !outdated.is_empty() {
                let key = format!("outdated:{path}");
                let open = self.open_groups.contains(&key);
                rows.push(Row::ThreadGroup {
                    file: fi,
                    label: format!(
                        "{} outdated thread{}",
                        outdated.len(),
                        if outdated.len() == 1 { "" } else { "s" }
                    )
                    .into(),
                    ids: outdated.clone(),
                    key,
                });
                if open {
                    rows.extend(outdated.into_iter().map(Row::Thread));
                }
            }
            if f.diff.binary {
                rows.push(Row::Notice("Binary file not shown.".into()));
                continue;
            }
            if f.diff.hunks.is_empty() {
                rows.push(Row::Notice(
                    if f.diff.status == crate::diff_model::FileStatus::Renamed {
                        "File renamed without changes.".into()
                    } else {
                        "No textual changes.".into()
                    },
                ));
            }

            let composer_at = self.composer.as_ref().and_then(|c| match &c.target {
                ComposerTarget::NewThread {
                    path: p, old, new, ..
                } if *p == path => Some((*old, *new)),
                _ => None,
            });
            let mut placed: HashSet<String> = HashSet::new();
            let mut push_line = |rows: &mut Vec<Row>, lr: LineRow, placed: &mut HashSet<String>| {
                let keys = [
                    lr.new
                        .filter(|_| lr.kind != LineKind::Removed)
                        .map(|n| (true, n)),
                    lr.old
                        .filter(|_| lr.kind == LineKind::Removed)
                        .map(|o| (false, o)),
                ];
                let (old, new) = (lr.old, lr.new);
                rows.push(Row::Line(lr));
                for k in keys.into_iter().flatten() {
                    if let Some(ids) = on_line.get(&k) {
                        for id in ids {
                            if placed.insert(id.clone()) {
                                rows.push(Row::Thread(id.clone()));
                            }
                        }
                    }
                }
                if composer_at == Some((old, new)) {
                    rows.push(Row::Composer);
                }
            };

            // Lines the level covers fold in any file left open (test code in a tests file shown
            // below the Tests level stays; its imports fold from Mechanical up).
            let fold = f.class.category == Category::Core || may_hide_as_noise(f, app);
            let new_text = f.new_text.clone();
            let mut next_new = 1u32;
            let mut trailing_offset: i64 = 0;
            let not_added = f.diff.status != crate::diff_model::FileStatus::Added;
            for (hi, h) in f.diff.hunks.iter().enumerate() {
                // Unchanged lines before this hunk: new [next_new, gap_end).
                let gap_end = if h.new_count == 0 {
                    h.new_start + 1
                } else {
                    h.new_start
                };
                let count = gap_end.saturating_sub(next_new);
                let old_last = if h.old_count == 0 {
                    h.old_start
                } else {
                    h.old_start.saturating_sub(1)
                } as i64;
                let offset = old_last - (gap_end as i64 - 1);
                if count > 0 && not_added {
                    self.push_gap(
                        &mut rows,
                        fi,
                        &path,
                        hi,
                        next_new,
                        offset,
                        count,
                        h.section.clone().into(),
                        true,
                        new_text.as_ref(),
                        &mut push_line,
                        &mut placed,
                    );
                } else if !h.section.is_empty() {
                    rows.push(Row::Gap {
                        file: fi,
                        gap: hi,
                        old_start: 0,
                        new_start: next_new,
                        count: 0,
                        section: h.section.clone().into(),
                        above: false,
                        below: false,
                    });
                }
                // Fold runs of skippable lines, unless a thread or the composer sits on one.
                let reasons = f.class.reasons.get(hi).map(Vec::as_slice).unwrap_or(&[]);
                // Lines of other files edited on their way here: shown as removed lines just
                // before the line they became.
                // The old lines of code moved with edits show where it went only while its source folds.
                let edits: Vec<(&classify::MovedEdit, &(Vec<Changed>, Vec<Changed>))> =
                    if fold && app.noise >= classify::Level::Mechanical {
                        f.class
                            .moved_edits
                            .iter()
                            .zip(&f.words.moved)
                            .filter(|(e, _)| e.hunk == hi)
                            .collect()
                    } else {
                        vec![]
                    };
                let runs = if fold {
                    classify::fold_runs(&h.lines, reasons, classify::MIN_FOLD, app.noise)
                } else {
                    vec![]
                };
                let runs = classify::split_runs(
                    runs,
                    &edits.iter().map(|(e, _)| e.before).collect::<Vec<_>>(),
                );
                // A line edited on its way here is compared with the old line shown above it.
                let changed = |li: usize| {
                    let moved = edits
                        .iter()
                        .find(|(e, _)| e.became.contains(&li))
                        .and_then(|(e, (_, words))| words.get(li - e.became.start));
                    moved
                        .or_else(|| f.words.hunks.get(hi)?.get(li))
                        .cloned()
                        .flatten()
                };
                let mut next_edit = 0;
                let emit = |rows: &mut Vec<Row>, upto: usize, next_edit: &mut usize| {
                    while let Some((e, (words, _))) =
                        edits.get(*next_edit).filter(|(e, _)| e.before <= upto)
                    {
                        if let Some(src) = diff
                            .files
                            .get(e.from_file)
                            .and_then(|s| s.diff.hunks.get(e.from_hunk))
                        {
                            for (l, changed) in src
                                .lines
                                .get(e.lines.clone())
                                .unwrap_or(&[])
                                .iter()
                                .zip(words)
                            {
                                rows.push(Row::Line(LineRow {
                                    file: e.from_file,
                                    kind: l.kind,
                                    old: l.old_no,
                                    new: l.new_no,
                                    text: Text::Owned(l.text.clone()),
                                    changed: changed.clone(),
                                    moved_from: true,
                                }));
                            }
                        }
                        *next_edit += 1;
                    }
                };
                let mut next = 0;
                for run in runs {
                    let pinned = h.lines[run.start..run.end].iter().any(|l| {
                        let key = if l.kind == LineKind::Removed {
                            l.old_no.map(|o| (false, o))
                        } else {
                            l.new_no.map(|n| (true, n))
                        };
                        key.is_some_and(|k| on_line.contains_key(&k))
                            || composer_at == Some((l.old_no, l.new_no))
                    });
                    if pinned || self.expanded_folds.contains(&(path.clone(), hi, run.start)) {
                        continue;
                    }
                    for (li, l) in h.lines.iter().enumerate().take(run.start).skip(next) {
                        emit(&mut rows, li, &mut next_edit);
                        push_line(
                            &mut rows,
                            LineRow {
                                file: fi,
                                kind: l.kind,
                                old: l.old_no,
                                new: l.new_no,
                                text: Text::Owned(l.text.clone()),
                                changed: changed(li),
                                moved_from: false,
                            },
                            &mut placed,
                        );
                    }
                    emit(&mut rows, run.start, &mut next_edit);
                    let label = fold_label(
                        &run,
                        &h.lines[run.start..run.end],
                        &reasons[run.start..run.end.min(reasons.len())],
                        f,
                        &diff,
                    );
                    rows.push(Row::Fold {
                        file: fi,
                        hunk: hi,
                        start: run.start,
                        count: run.end - run.start,
                        label: label.into(),
                    });
                    next = run.end;
                }
                for (li, l) in h.lines.iter().enumerate().skip(next) {
                    emit(&mut rows, li, &mut next_edit);
                    push_line(
                        &mut rows,
                        LineRow {
                            file: fi,
                            kind: l.kind,
                            old: l.old_no,
                            new: l.new_no,
                            text: Text::Owned(l.text.clone()),
                            changed: changed(li),
                            moved_from: false,
                        },
                        &mut placed,
                    );
                }
                emit(&mut rows, usize::MAX, &mut next_edit);
                next_new = if h.new_count == 0 {
                    h.new_start + 1
                } else {
                    h.new_start + h.new_count
                };
                let next_old = if h.old_count == 0 {
                    h.old_start + 1
                } else {
                    h.old_start + h.old_count
                };
                trailing_offset = next_old as i64 - next_new as i64;
            }
            // Trailing unchanged lines.
            if let Some(t) = &new_text {
                let total = t.line_count() as u32;
                if !f.diff.hunks.is_empty() && next_new <= total && not_added {
                    let gi = f.diff.hunks.len();
                    self.push_gap(
                        &mut rows,
                        fi,
                        &path,
                        gi,
                        next_new,
                        trailing_offset,
                        total - next_new + 1,
                        SharedString::default(),
                        false,
                        Some(t),
                        &mut push_line,
                        &mut placed,
                    );
                }
            }
            // Threads whose line is not visible.
            unplaced.retain(|id| !placed.contains(id));
            if !unplaced.is_empty() {
                let key = format!("unplaced:{path}");
                let open = self.open_groups.contains(&key);
                rows.push(Row::ThreadGroup {
                    file: fi,
                    label: format!(
                        "{} thread{} on lines not shown",
                        unplaced.len(),
                        if unplaced.len() == 1 { "" } else { "s" }
                    )
                    .into(),
                    ids: unplaced.clone(),
                    key,
                });
                if open {
                    rows.extend(unplaced.into_iter().map(Row::Thread));
                }
            }
        }
        rows
    }

    #[allow(clippy::too_many_arguments)]
    fn push_gap(
        &self,
        rows: &mut Vec<Row>,
        fi: usize,
        path: &str,
        gap: usize,
        new_start: u32,
        offset: i64,
        count: u32,
        section: SharedString,
        section_below: bool,
        text: Option<&Arc<TextFile>>,
        push_line: &mut impl FnMut(&mut Vec<Row>, LineRow, &mut HashSet<String>),
        placed: &mut HashSet<String>,
    ) {
        // The first gap has no hunk above it, the trailing one none below.
        let (above, below) = (gap > 0, section_below);
        let (top, bottom) = self
            .expanded_gaps
            .get(&(path.to_string(), gap))
            .copied()
            .unwrap_or((0, 0));
        let Some(t) = text else {
            rows.push(Row::Gap {
                file: fi,
                gap,
                old_start: (new_start as i64 + offset).max(1) as u32,
                new_start,
                count,
                section,
                above,
                below,
            });
            return;
        };
        let top = top.min(count);
        let bottom = bottom.min(count - top);
        let mut line = |rows: &mut Vec<Row>, n: u32, placed: &mut HashSet<String>| {
            let old = (n as i64 + offset).max(1) as u32;
            push_line(
                rows,
                LineRow {
                    file: fi,
                    kind: LineKind::Context,
                    old: Some(old),
                    new: Some(n),
                    text: Text::File(t.clone(), n),
                    changed: None,
                    moved_from: false,
                },
                placed,
            );
        };
        for n in new_start..new_start + top {
            line(rows, n, placed);
        }
        let hidden = count - top - bottom;
        let rest = new_start + top;
        // Opened all the way, the code is continuous and needs no heading.
        if hidden > 0 {
            rows.push(Row::Gap {
                file: fi,
                gap,
                old_start: (rest as i64 + offset).max(1) as u32,
                new_start: rest,
                count: hidden,
                section,
                above,
                below,
            });
        }
        for n in rest + hidden..new_start + count {
            line(rows, n, placed);
        }
    }

    fn build_file(&mut self, abs: &std::path::Path, cx: &mut Context<Self>) -> Vec<Row> {
        let Some(app_entity) = self.app.upgrade() else {
            return vec![];
        };
        let text = app_entity.update(cx, |app, cx| app.file_text(abs, cx));
        let app = app_entity.read(cx);
        let Some(text) = text else {
            return vec![Row::Notice("Could not read this file.".into())];
        };
        self.file_text = Some(text.clone());
        self.file_rel = app.rel_path(abs);
        let rel = self.file_rel.clone();
        let full = app.full.clone();
        let changed = rel.as_ref().and_then(|r| {
            full.as_ref()
                .and_then(|d| d.files.iter().find(|f| f.diff.new_path == *r))
        });
        let added: HashSet<u32> = changed
            .map(|f| {
                f.diff
                    .hunks
                    .iter()
                    .flat_map(|h| &h.lines)
                    .filter(|l| l.kind == LineKind::Added)
                    .filter_map(|l| l.new_no)
                    .collect()
            })
            .unwrap_or_default();
        let mut on_line: HashMap<u32, Vec<String>> = HashMap::new();
        if let (Some(r), true) = (&rel, changed.is_some()) {
            for d in app.discussions().iter().filter(|d| !d.outdated) {
                if let Some(a) = &d.anchor
                    && a.new_path == *r
                    && let Some(n) = a.new_line
                {
                    on_line.entry(n).or_default().push(d.id.clone());
                }
            }
        }
        let composer_line = self.composer.as_ref().and_then(|c| match &c.target {
            ComposerTarget::NewThread { new, .. } => *new,
            _ => None,
        });
        let mut rows = Vec::with_capacity(text.line_count() + 1);
        rows.push(Row::FileTop);
        for n in 1..=text.line_count() as u32 {
            let kind = if added.contains(&n) {
                LineKind::Added
            } else {
                LineKind::Context
            };
            rows.push(Row::Line(LineRow {
                file: usize::MAX,
                kind,
                old: None,
                new: Some(n),
                text: Text::File(text.clone(), n),
                changed: None,
                moved_from: false,
            }));
            if let Some(ids) = on_line.get(&n) {
                rows.extend(ids.iter().cloned().map(Row::Thread));
            }
            if composer_line == Some(n) {
                rows.push(Row::Composer);
            }
        }
        rows
    }

    // ------------------------------------------------------------ scrolling helpers

    pub fn reveal_line(&mut self, line: u32, _col: Option<usize>, cx: &mut Context<Self>) {
        if self.rows.is_empty() || self.stale(cx) {
            self.pending_reveal = Some((line, _col));
            cx.notify();
            return;
        }
        let ix = self.rows.iter().position(
            |r| matches!(r, Row::Line(l) if l.new == Some(line) && l.kind != LineKind::Removed),
        );
        if let Some(ix) = ix {
            // Leave some context above the target line.
            self.list.scroll_to(ListOffset {
                item_ix: ix.saturating_sub(8),
                offset_in_item: px(0.),
            });
            self.flash = Some(ix);
            self.cursor = Some((ix, _col.unwrap_or(0)));
        }
        cx.notify();
    }

    pub fn reveal_file(&mut self, path: &str, cx: &mut Context<Self>) {
        if self.rows.is_empty() || self.stale(cx) {
            self.pending_file = Some(path.to_string());
            cx.notify();
            return;
        }
        let Some(app) = self.app(cx) else { return };
        let Some(diff) = app.diff() else { return };
        let Some(fi) = diff.files.iter().position(|f| f.path() == path) else {
            return;
        };
        if let Some(ix) = self
            .rows
            .iter()
            .position(|r| matches!(r, Row::FileHeader(f) if *f == fi))
        {
            self.list.scroll_to(ListOffset {
                item_ix: ix,
                offset_in_item: px(0.),
            });
        }
        cx.notify();
    }

    pub fn jump_file(&mut self, dir: i32, cx: &mut Context<Self>) {
        let top = self.list.logical_scroll_top().item_ix;
        let headers: Vec<usize> = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| matches!(r, Row::FileHeader(_)))
            .map(|(i, _)| i)
            .collect();
        let target = if dir > 0 {
            headers.iter().find(|&&i| i > top)
        } else {
            headers.iter().rev().find(|&&i| i < top)
        };
        if let Some(&ix) = target {
            self.list.scroll_to(ListOffset {
                item_ix: ix,
                offset_in_item: px(0.),
            });
            cx.notify();
        }
    }

    /// The unresolved threads of the changes, in the order they are listed, each with the row
    /// that stands for it: its own, or that of the closed group or collapsed file holding it,
    /// and what opens that.
    fn unresolved_threads(&self, cx: &App) -> Vec<(usize, String, Option<Hidden>)> {
        let Some(app) = self.app(cx) else {
            return vec![];
        };
        let unresolved = |id: &str| app.discussion(id).is_some_and(needs_resolving);
        let mut out = vec![];
        for (ix, row) in self.rows.iter().enumerate() {
            match row {
                Row::Thread(id) if unresolved(id) => out.push((ix, id.clone(), None)),
                Row::ThreadGroup { ids, key, .. } if !self.open_groups.contains(key) => out.extend(
                    ids.iter()
                        .filter(|id| unresolved(id))
                        .map(|id| (ix, id.clone(), Some(Hidden::Group(key.clone())))),
                ),
                Row::FileHeader(fi) => {
                    let Some(f) = app.diff().and_then(|d| d.files.get(*fi)) else {
                        continue;
                    };
                    if !self.is_collapsed(f, app) {
                        continue;
                    }
                    out.extend(
                        app.discussions()
                            .iter()
                            .filter(|d| {
                                needs_resolving(d)
                                    && d.anchor.as_ref().is_some_and(|a| on_file(a, f))
                            })
                            .map(|d| (ix, d.id.clone(), Some(Hidden::File(f.path().to_string())))),
                    );
                }
                _ => {}
            }
        }
        out
    }

    /// Scroll to the next (`dir` 1) or previous (-1) unresolved thread, round from the last to
    /// the first, opening the file or group it is in.
    pub fn jump_thread(&mut self, dir: i32, cx: &mut Context<Self>) {
        if self.rows.is_empty() || self.stale(cx) {
            self.pending_thread = Some(dir);
            cx.notify();
            return;
        }
        let threads = self.unresolved_threads(cx);
        if threads.is_empty() {
            return;
        }
        // From the thread jumped to last while it is on screen, else from the top of the view.
        let current = self.current_thread.as_ref().and_then(|cur| {
            threads.iter().position(|(ix, id, hidden)| {
                id == cur && hidden.is_none() && self.list.bounds_for_item(*ix).is_some()
            })
        });
        let n = threads.len();
        let target = match current {
            Some(k) if dir > 0 => (k + 1) % n,
            Some(k) => (k + n - 1) % n,
            None => {
                let top = self.list.logical_scroll_top().item_ix;
                if dir > 0 {
                    threads.iter().position(|(ix, ..)| *ix > top).unwrap_or(0)
                } else {
                    threads
                        .iter()
                        .rposition(|(ix, ..)| *ix < top)
                        .unwrap_or(n - 1)
                }
            }
        };
        let (_, id, hidden) = threads[target].clone();
        match hidden {
            Some(Hidden::Group(key)) => {
                self.open_groups.insert(key);
                self.rebuild(cx);
            }
            Some(Hidden::File(path)) => self.toggle_collapsed(&path, false, cx),
            None => {}
        }
        let Some(ix) = self
            .rows
            .iter()
            .position(|r| matches!(r, Row::Thread(t) if *t == id))
        else {
            return;
        };
        // A few of the lines above show what the thread is about.
        let mut top = ix;
        while ix - top < 3 && top > 0 && matches!(self.rows[top - 1], Row::Line(_)) {
            top -= 1;
        }
        self.list.scroll_to(ListOffset {
            item_ix: top,
            offset_in_item: px(0.),
        });
        self.current_thread = Some(id);
        cx.notify();
    }

    // ------------------------------------------------------------ interaction

    fn line_path(&self, lr: &LineRow, cx: &App) -> Option<(PathBuf, String)> {
        let app = self.app(cx)?;
        if lr.file == usize::MAX {
            let ViewKind::File(abs) = &self.kind else {
                return None;
            };
            return Some((
                abs.clone(),
                self.file_rel
                    .clone()
                    .unwrap_or_else(|| abs.to_string_lossy().into_owned()),
            ));
        }
        let f = app.diff()?.files.get(lr.file)?;
        let wt = app.worktree()?;
        Some((wt.join(&f.diff.new_path), f.diff.new_path.clone()))
    }

    /// The symbol at the text cursor, used by the go to definition and find usages keys.
    pub fn selected_word(&self) -> Option<String> {
        let (row, ix) = self.cursor?;
        let Row::Line(l) = self.rows.get(row)? else {
            return None;
        };
        word_at(l.text.as_str(), ix).map(|(_, w)| w)
    }

    fn symbol_target(
        &self,
        row: usize,
        ix: usize,
        cx: &App,
    ) -> Option<(PathBuf, u32, usize, String)> {
        let Row::Line(l) = self.rows.get(row)? else {
            return None;
        };
        if l.kind == LineKind::Removed {
            return None; // the worktree holds the new version only
        }
        let (range, word) = word_at(l.text.as_str(), ix)?;
        let (abs, _) = self.line_path(l, cx)?;
        Some((abs, l.new?, range.start, word))
    }

    pub fn definition_at(
        &mut self,
        row: usize,
        ix: usize,
        new_tab: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((abs, line, col, word)) = self.symbol_target(row, ix, cx) else {
            return;
        };
        let _ = self.app.update(cx, |app, cx| {
            app.go_to_definition(abs, line, col, word, new_tab, window, cx)
        });
    }

    pub fn definition_at_cursor(
        &mut self,
        new_tab: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((row, ix)) = self.cursor {
            self.definition_at(row, ix, new_tab, window, cx);
        }
    }

    pub fn usages_at(
        &mut self,
        row: usize,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((abs, line, col, word)) = self.symbol_target(row, ix, cx) else {
            return;
        };
        let _ = self.app.update(cx, |app, cx| {
            app.find_usages(abs, line, col, word, window, cx)
        });
    }

    pub fn usages_at_cursor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((row, ix)) = self.cursor {
            self.usages_at(row, ix, window, cx);
        }
    }

    fn on_text_hover(
        &mut self,
        row: usize,
        ix: Option<usize>,
        modifiers: Modifiers,
        cx: &mut Context<Self>,
    ) {
        let len = match self.rows.get(row) {
            Some(Row::Line(l)) => l.text.as_str().len(),
            _ => 0,
        };
        let ix = ix.filter(|&i| i < len);
        self.hovered = ix.map(|i| (row, i));
        let word = if modifiers.secondary(cx) {
            ix.and_then(|i| match self.rows.get(row) {
                Some(Row::Line(l)) if l.kind != LineKind::Removed => {
                    word_at(l.text.as_str(), i).map(|(r, _)| (row, r))
                }
                _ => None,
            })
        } else {
            None
        };
        if word != self.cmd_word {
            self.cmd_word = word;
            cx.notify();
        }
    }

    fn on_text_mouse_down(
        &mut self,
        row: usize,
        at: usize,
        ev: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if ev.button == MouseButton::Left && !ev.modifiers.secondary(cx) {
            self.start_selection(row, at, ev, window, cx);
            return;
        }
        // The menu also opens beside the text, with the line's own items only.
        let hovered = self.hovered.filter(|(r, _)| *r == row);
        let Some((r, ix)) = hovered.or((ev.button == MouseButton::Right).then_some((row, at)))
        else {
            return;
        };
        self.menu = None;
        match ev.button {
            MouseButton::Left if ev.modifiers.secondary(cx) => {
                cx.stop_propagation();
                self.cursor = Some((r, ix));
                self.definition_at(r, ix, ev.modifiers.shift, window, cx);
            }
            MouseButton::Middle => {
                cx.stop_propagation();
                self.definition_at(r, ix, true, window, cx);
            }
            MouseButton::Right => {
                cx.stop_propagation();
                self.cursor = Some((r, ix));
                let word = match self.rows.get(r) {
                    Some(Row::Line(l)) if hovered.is_some() => word_at(l.text.as_str(), ix),
                    _ => None,
                };
                self.menu = Some(ContextMenu {
                    position: ev.position,
                    row: r,
                    word,
                });
                cx.notify();
            }
            _ => {}
        }
    }

    /// A plain left click on a line at byte `at`: put the text cursor there and start selecting.
    /// Shift extends the selection, a double click takes the word and a triple click the line.
    fn start_selection(
        &mut self,
        row: usize,
        at: usize,
        ev: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Row::Line(l)) = self.rows.get(row) else {
            return;
        };
        let text = l.text.as_str();
        let at = at.min(text.len());
        self.menu = None;
        self.flash = None;
        self.cursor = Some((row, at));
        self.selection = match (ev.click_count, self.selection) {
            (1, Some(s)) if ev.modifiers.shift => Some(Selection {
                head: (row, at),
                ..s
            }),
            (2, _) => Some(match word_at(text, at) {
                Some((r, _)) => Selection {
                    anchor: (row, r.start),
                    head: (row, r.end),
                },
                None => Selection::at(row, at),
            }),
            (n, _) if n >= 3 => Some(Selection {
                anchor: (row, 0),
                head: (row, text.len()),
            }),
            _ => Some(Selection::at(row, at)),
        };
        self.selecting = ev.click_count == 1;
        // Out of the find bar or a comment box, so ⌘C copies the selection.
        if let Some(app) = self.app.upgrade() {
            let focus = app.read(cx).focus_handle().clone();
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    /// The pointer moved over row `row`, nearest byte `at`.
    fn on_line_mouse_move(
        &mut self,
        row: usize,
        at: usize,
        ev: &MouseMoveEvent,
        cx: &mut Context<Self>,
    ) {
        if !self.selecting {
            return;
        }
        if ev.pressed_button != Some(MouseButton::Left) {
            self.end_drag();
            return;
        }
        let Some(Row::Line(l)) = self.rows.get(row) else {
            return;
        };
        let head = (row, at.min(l.text.as_str().len()));
        if let Some(s) = &mut self.selection
            && s.head != head
        {
            s.head = head;
            self.cursor = Some(head);
            cx.notify();
        }
    }

    /// The pointer moved anywhere in the window during a drag that selects.
    fn on_drag_move(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        if ev.pressed_button != Some(MouseButton::Left) {
            self.end_drag();
            return;
        }
        self.drag_pointer = Some(ev.position);
        let pulls = drag_scroll_speed(ev.position.y, self.list.viewport_bounds()).is_some();
        if pulls && self.drag_scroll.is_none() {
            self.drag_scroll = Some(cx.spawn(async move |view, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(16))
                        .await;
                    let more = view
                        .update(cx, |v, cx| v.drag_scroll_tick(cx))
                        .unwrap_or(false);
                    if !more {
                        break;
                    }
                }
            }));
        }
    }

    fn end_drag(&mut self) {
        self.selecting = false;
        self.drag_pointer = None;
        self.drag_scroll = None;
    }

    /// Scroll a step toward the pointer held near or past an edge, and select up to the line
    /// now at that edge. Whether to keep going.
    fn drag_scroll_tick(&mut self, cx: &mut Context<Self>) -> bool {
        let view = self.list.viewport_bounds();
        let speed = self
            .drag_pointer
            .filter(|_| self.selecting)
            .and_then(|p| drag_scroll_speed(p.y, view));
        let Some(speed) = speed else {
            self.drag_scroll = None;
            return false;
        };
        self.list.scroll_by(speed);
        // The lines in view, as far as they were measured.
        let first = self.list.logical_scroll_top().item_ix;
        let shown = (first..self.rows.len())
            .map_while(|ix| Some((ix, self.list.bounds_for_item(ix)?)))
            .take_while(|(_, b)| b.top() < view.bottom())
            .filter(|(_, b)| b.bottom() > view.top())
            .filter_map(|(ix, _)| match &self.rows[ix] {
                Row::Line(l) => Some((ix, l.text.as_str().len())),
                _ => None,
            });
        let head = if speed > px(0.) {
            shown.last()
        } else {
            shown.map(|(ix, _)| (ix, 0)).next()
        };
        if let (Some(head), Some(s)) = (head, &mut self.selection) {
            s.head = head;
            self.cursor = Some(head);
        }
        cx.notify();
        true
    }

    pub fn selection(&self) -> Option<Selection> {
        self.selection.filter(|s| !s.is_empty())
    }

    /// The selected text, one line of the view to a line of text.
    pub fn selected_text(&self) -> Option<String> {
        let s = self.selection()?;
        let (start, end) = s.ordered();
        let lines: Vec<&str> = (start.0..=end.0)
            .filter_map(|ix| match self.rows.get(ix) {
                Some(Row::Line(l)) => {
                    let text = l.text.as_str();
                    let r = s.in_row(ix, text.len())?;
                    text.get(r)
                }
                _ => None,
            })
            .collect();
        Some(lines.join("\n"))
    }

    /// Put the selection on the clipboard. Whether there was one.
    pub fn copy_selection(&self, cx: &mut Context<Self>) -> bool {
        match self.selected_text() {
            Some(text) => {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                true
            }
            None => false,
        }
    }

    /// The lines a link would point at: the selected ones when the selection takes in `row` (or
    /// when no row is given), else `row` or the text cursor's. As (first, last) rows, both lines
    /// of the same file.
    fn link_rows(&self, row: Option<usize>) -> Option<(usize, usize)> {
        let selected = self.selection().map(|s| {
            let (start, end) = s.ordered();
            // A drag that ends at the very start of a line doesn't take that line.
            let last = if end.1 == 0 && end.0 > start.0 {
                end.0 - 1
            } else {
                end.0
            };
            (start.0, last)
        });
        let (from, to) = match (selected, row.or(self.cursor.map(|c| c.0))) {
            (Some((a, b)), Some(r)) if row.is_none() || (a..=b).contains(&r) => (a, b),
            (Some(range), None) => range,
            (_, Some(r)) => (r, r),
            (None, None) => return None,
        };
        let line = |ix: usize| match self.rows.get(ix) {
            Some(Row::Line(l)) => Some(l),
            _ => None,
        };
        let first = (from..=to).find(|&ix| line(ix).is_some())?;
        let file = line(first)?.file;
        let last = (first..=to)
            .rev()
            .find(|&ix| line(ix).is_some_and(|l| l.file == file))?;
        Some((first, last))
    }

    /// Whether a link would point at more than one line; see `link_rows`.
    fn links_several(&self, row: Option<usize>) -> bool {
        self.link_rows(row).is_some_and(|(a, b)| a != b)
    }

    /// The forge's web page for the lines `link_rows` picks: in the change's diff for the
    /// Changes view, at the change's head commit for a file. `None` for a local review, which has no web page.
    pub fn line_link(&self, row: Option<usize>, cx: &App) -> Option<String> {
        let app = self.app(cx)?;
        let info = &app.snap.as_ref()?.info;
        if info.web_url.is_empty() {
            return None;
        }
        let kind = app.forge.kind();
        let (first, last) = self.link_rows(row)?;
        let (Some(Row::Line(a)), Some(Row::Line(b))) = (self.rows.get(first), self.rows.get(last))
        else {
            return None;
        };
        if a.file == usize::MAX {
            let path = self.file_rel.as_deref()?;
            return crate::links::file_lines(
                kind,
                &info.web_url,
                &info.head_sha,
                path,
                a.new?,
                b.new?,
            );
        }
        let shown = app.diff()?.files.get(a.file)?;
        let refs = |l: &LineRow| crate::links::LineRef::new(l.old, l.new);
        let (mut from, mut to) = (refs(a), refs(b));
        // Since the last review, lines are numbered as in the new version, which the change's
        // diff has too; a removed line goes to where it was taken out.
        let file = if app.mode == DiffMode::Since && app.since.is_some() {
            let at_new = |l: crate::links::LineRef| {
                let new = l
                    .new
                    .or_else(|| crate::links::new_side(&shown.diff, l.old?));
                crate::links::LineRef::new(None, new)
            };
            (from, to) = (at_new(from), at_new(to));
            let path = shown.path();
            app.full.as_ref()?.files.iter().find(|f| f.path() == path)?
        } else {
            shown
        };
        crate::links::diff_lines(kind, &info.web_url, &file.diff, from, to)
    }

    /// Put the link to the lines on the clipboard, and say so. Whether there was one.
    pub fn copy_line_link(&self, row: Option<usize>, cx: &mut Context<Self>) -> bool {
        let Some(link) = self.line_link(row, cx) else {
            return false;
        };
        let several = self.links_several(row);
        cx.write_to_clipboard(ClipboardItem::new_string(link));
        if let Some(app) = self.app.upgrade() {
            app.update(cx, |app, cx| {
                app.notify_info(
                    if several {
                        "Copied a link to the lines."
                    } else {
                        "Copied a link to the line."
                    },
                    cx,
                )
            });
        }
        true
    }

    /// Select every line in the view.
    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        let lines = || {
            self.rows.iter().enumerate().filter_map(|(ix, r)| match r {
                Row::Line(l) => Some((ix, l.text.as_str().len())),
                _ => None,
            })
        };
        if let (Some((first, _)), Some(last)) = (lines().next(), lines().next_back()) {
            self.selection = Some(Selection {
                anchor: (first, 0),
                head: last,
            });
            self.end_drag();
            cx.notify();
        }
    }

    pub fn clear_selection(&mut self, cx: &mut Context<Self>) -> bool {
        self.end_drag();
        let had = self.selection.take().is_some_and(|s| !s.is_empty());
        if had {
            cx.notify();
        }
        had
    }

    pub fn open_composer_at(
        &mut self,
        row: usize,
        extend: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Row::Line(l)) = self.rows.get(row).cloned() else {
            return;
        };
        let Some((_, rel)) = self.line_path(&l, cx) else {
            return;
        };
        let path = if l.kind == LineKind::Removed && l.file != usize::MAX {
            self.app(cx)
                .and_then(|a| {
                    a.diff()
                        .and_then(|d| d.files.get(l.file))
                        .map(|f| f.diff.new_path.clone())
                })
                .unwrap_or(rel)
        } else {
            rel
        };
        // Shift-click extends an open new-thread composer into a range.
        if extend
            && let Some(c) = &mut self.composer
            && let ComposerTarget::NewThread {
                path: p,
                old,
                new,
                start,
                ..
            } = &mut c.target
            && *p == path
        {
            let first = start.unwrap_or((*old, *new));
            *start = Some(first);
            *old = l.old.filter(|_| l.kind != LineKind::Added);
            *new = l.new.filter(|_| l.kind != LineKind::Removed);
            self.rebuild(cx);
            return;
        }
        let old = l.old.filter(|_| l.kind != LineKind::Added);
        let new = l.new.filter(|_| l.kind != LineKind::Removed);
        let direct = matches!(self.kind, ViewKind::Changes)
            && self.app(cx).is_some_and(|a| a.mode == DiffMode::All);
        let can = self
            .app(cx)
            .is_some_and(|a| a.anchor_for(&path, old, new, None, direct).is_some());
        if !can {
            let _ = self.app.update(cx, |app, cx| {
                app.notify_info(
                    "This line can't be commented on (it is not part of the merge request's diff).",
                    cx,
                )
            });
            return;
        }
        let selected = l.text.as_str().to_string();
        self.drop_closing_composer();
        self.composer = Some(Composer::new(
            ComposerTarget::NewThread {
                path,
                old,
                new,
                start: None,
                direct,
                line_text: selected,
            },
            None,
            window,
            cx,
        ));
        self.grow_open(GrowKey::Composer, None, cx);
        self.rebuild(cx);
    }

    pub fn open_reply(&mut self, disc: String, window: &mut Window, cx: &mut Context<Self>) {
        self.drop_closing_composer();
        let from = self.row_height(&GrowKey::Thread(disc.clone()));
        self.composer = Some(Composer::new(
            ComposerTarget::Reply(disc.clone()),
            None,
            window,
            cx,
        ));
        self.grow_open(GrowKey::Thread(disc), from, cx);
        self.list.remeasure();
        cx.notify();
    }

    pub fn open_edit(
        &mut self,
        disc: String,
        note: String,
        body: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.drop_closing_composer();
        let from = self.row_height(&GrowKey::Thread(disc.clone()));
        self.composer = Some(Composer::new(
            ComposerTarget::Edit {
                disc: disc.clone(),
                note,
            },
            Some(body),
            window,
            cx,
        ));
        self.grow_open(GrowKey::Thread(disc), from, cx);
        self.list.remeasure();
        cx.notify();
    }

    pub fn open_general_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.drop_closing_composer();
        self.composer = Some(Composer::new(ComposerTarget::General, None, window, cx));
        // The box takes over the room above the first general comment, so it grows from (and
        // shrinks back to) that much; from nothing, the comments would jump by it.
        let from = matches!(self.rows.get(1), Some(Row::Thread(_))).then_some(threads::GENERAL_TOP);
        self.grow_open(GrowKey::Composer, from, cx);
        self.rebuild(cx);
    }

    /// Close the comment box at once, as when its comment has been posted.
    pub fn close_composer(&mut self, cx: &mut Context<Self>) {
        self.grows
            .retain(|g| !matches!(g.end, GrowEnd::DropComposer));
        self.composer_from = None;
        self.composer = None;
        self.rebuild(cx);
    }

    /// Cancel the comment box: its row shrinks back to what it was, then the box goes.
    /// A box being sent stays: cancelling would not stop what it sent, and a failure
    /// would have nowhere to put the text back.
    pub fn cancel_composer(&mut self, cx: &mut Context<Self>) {
        if self
            .composer
            .as_ref()
            .is_some_and(|c| c.submitting.is_some())
        {
            return;
        }
        let Some((key, before)) = self.composer_from.take() else {
            return self.close_composer(cx);
        };
        let Some(from) = self.current_height(&key) else {
            return self.close_composer(cx);
        };
        self.start_grow(key, from, Some(before), GrowEnd::DropComposer, cx);
        cx.notify();
    }

    /// A box still shrinking away goes at once when another one opens.
    fn drop_closing_composer(&mut self) {
        if self
            .grows
            .iter()
            .any(|g| matches!(g.end, GrowEnd::DropComposer))
        {
            self.grows
                .retain(|g| !matches!(g.end, GrowEnd::DropComposer));
            self.composer = None;
        }
        self.composer_from = None;
    }

    /// Note that `key`'s row is about to grow from `from` (0 for a row that is new).
    fn grow_open(&mut self, key: GrowKey, from: Option<Pixels>, cx: &App) {
        // A row off screen just appears.
        if !self.animates(cx) || (key != GrowKey::Composer && from.is_none()) {
            return;
        }
        let from = from.unwrap_or_default();
        self.composer_from = Some((key.clone(), from));
        self.start_grow(key, from, None, GrowEnd::Keep, cx);
    }

    /// Animate `key`'s row from `from`, in place of any animation it is in.
    fn start_grow(
        &mut self,
        key: GrowKey,
        from: Pixels,
        to: Option<Pixels>,
        end: GrowEnd,
        cx: &App,
    ) {
        self.grows.retain(|g| g.key != key);
        let tween = Tween::new(motion::now(cx), SLIDE, Ease::InOut);
        self.grows.push(Grow {
            key,
            from,
            to,
            tween,
            natural: Default::default(),
            end,
            shown: from,
            frames: Frames::default(),
        });
    }

    fn animates(&self, cx: &App) -> bool {
        self.app(cx).is_none_or(|a| a.animate)
    }

    fn row_of(&self, key: &GrowKey) -> Option<usize> {
        self.rows.iter().position(|r| match (key, r) {
            (GrowKey::Thread(id), Row::Thread(t)) => id == t,
            (GrowKey::Composer, Row::Composer) => true,
            _ => false,
        })
    }

    /// The row's height on screen now, if it is on screen.
    fn row_height(&self, key: &GrowKey) -> Option<Pixels> {
        self.list
            .bounds_for_item(self.row_of(key)?)
            .map(|b| b.size.height)
    }

    /// The row's height mid-animation, or on screen.
    fn current_height(&self, key: &GrowKey) -> Option<Pixels> {
        self.grows
            .iter()
            .find(|g| g.key == *key)
            .map(|g| g.shown)
            .or_else(|| self.row_height(key))
    }

    pub fn toggle_group(&mut self, key: String, cx: &mut Context<Self>) {
        let thread = key
            .strip_prefix("thread:")
            .filter(|_| self.animates(cx))
            .map(|id| GrowKey::Thread(id.to_string()));
        let shutting = self
            .grows
            .iter()
            .find(|g| matches!(&g.end, GrowEnd::CloseGroup(k) if *k == key))
            .map(|g| g.shown);
        if let Some(gk) = thread {
            if let Some(from) = shutting {
                // Open it again from where it is.
                self.start_grow(gk, from, None, GrowEnd::Keep, cx);
                cx.notify();
                return;
            }
            let now = self.current_height(&gk);
            if self.open_groups.contains(&key) {
                if let (Some(from), Some(to)) = (now, self.shut_heights.get(&key).copied()) {
                    // Stays drawn open while it shrinks, then shuts.
                    self.start_grow(gk, from, Some(to), GrowEnd::CloseGroup(key), cx);
                    cx.notify();
                    return;
                }
            } else if let Some(from) = now {
                if !self.grows.iter().any(|g| g.key == gk) {
                    self.shut_heights.insert(key.clone(), from);
                }
                self.start_grow(gk, from, None, GrowEnd::Keep, cx);
            }
        }
        self.slide_next = !key.starts_with("thread:");
        if !self.open_groups.remove(&key) {
            self.open_groups.insert(key);
        }
        self.rebuild(cx);
    }

    /// Open more of a gap: `GAP_STEP` lines below the hunk above it, above the hunk below it,
    /// or all of it.
    pub fn expand_gap(&mut self, path: String, gap: usize, how: Expand, cx: &mut Context<Self>) {
        let e = self.expanded_gaps.entry((path, gap)).or_default();
        match how {
            Expand::Down => e.0 = e.0.saturating_add(GAP_STEP),
            Expand::Up => e.1 = e.1.saturating_add(GAP_STEP),
            Expand::All => *e = (u32::MAX, u32::MAX),
        }
        self.slide_next = true;
        self.rebuild(cx);
    }

    /// Escape: close the innermost transient UI. Returns whether something was closed.
    pub fn dismiss(&mut self, cx: &mut Context<Self>) -> bool {
        if self.menu.take().is_some() {
            cx.notify();
            return true;
        }
        if self.find.take().is_some() {
            self.match_index.clear();
            cx.notify();
            return true;
        }
        self.clear_selection(cx)
    }

    pub fn remeasure(&mut self) {
        self.list.remeasure();
    }

    // ------------------------------------------------------------ find in view

    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(f) = &self.find {
            f.input.update(cx, |i, cx| i.focus(window, cx));
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Find in view"));
        if let Some(w) = self.selected_word() {
            input.update(cx, |i, cx| i.set_value(w, window, cx));
        }
        let sub = cx.subscribe_in(
            &input,
            window,
            |v, _, ev: &InputEvent, window, cx| match ev {
                // Enter can report a change too, without one: that must not go back to the first match.
                InputEvent::Change => {
                    if v.find
                        .as_ref()
                        .is_some_and(|f| *f.input.read(cx).value() != *f.query)
                    {
                        v.recompute_find(cx);
                    }
                }
                // With keys such as Vim's `n` for the next match, Enter goes to the first and leaves
                // the text field, where they would only type.
                InputEvent::PressEnter { shift: false, .. }
                    if super::keys::types_in_text_fields(&FindNext, cx) =>
                {
                    v.find_step(0, cx);
                    let app = v.app.clone();
                    window.defer(cx, move |window, cx| {
                        let _ = app.update(cx, |app, cx| app.focus_handle().focus(window, cx));
                    });
                }
                InputEvent::PressEnter { shift, .. } => {
                    v.find_step(if *shift { -1 } else { 1 }, cx)
                }
                _ => {}
            },
        );
        input.update(cx, |i, cx| i.focus(window, cx));
        self.find = Some(FindState {
            input,
            matches: vec![],
            current: 0,
            _sub: sub,
            query: String::new(),
        });
        self.recompute_find(cx);
    }

    /// Find-in-view state: `(number of matches, index of the current one)`, if the bar is open.
    pub fn find_matches(&self) -> Option<(usize, usize)> {
        self.find.as_ref().map(|f| (f.matches.len(), f.current))
    }

    pub fn set_find_query(&mut self, q: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(f) = &self.find {
            let input = f.input.clone();
            input.update(cx, |i, cx| i.set_value(q.to_string(), window, cx));
        }
        self.recompute_find(cx);
    }

    fn recompute_find(&mut self, cx: &mut Context<Self>) {
        self.match_index.clear();
        let Some(find) = &mut self.find else { return };
        let query = find.input.read(cx).value().to_string();
        find.matches.clear();
        find.query = query.clone();
        if query.is_empty() {
            cx.notify();
            return;
        }
        let finder = TextFinder::new(&query, &SearchOptions::default());
        for (i, row) in self.rows.iter().enumerate() {
            if let Row::Line(l) = row {
                for r in finder.find(l.text.as_str()) {
                    find.matches.push((i, r.clone()));
                    self.match_index.entry(i).or_default().push(r);
                }
            }
        }
        let top = self.list.logical_scroll_top().item_ix;
        find.current = find
            .matches
            .iter()
            .position(|(r, _)| *r >= top)
            .unwrap_or(0);
        cx.notify();
    }

    /// Go to the match `dir` after the current one, if the find bar is open.
    pub fn find_step(&mut self, dir: i32, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else { return };
        if find.matches.is_empty() {
            return;
        }
        let n = find.matches.len() as i32;
        find.current = ((find.current as i32 + dir).rem_euclid(n)) as usize;
        let row = find.matches[find.current].0;
        self.list.scroll_to(ListOffset {
            item_ix: row.saturating_sub(6),
            offset_in_item: px(0.),
        });
        cx.notify();
    }

    // ------------------------------------------------------------ rendering

    fn render_row(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let sliding = self.slides.iter().find(|s| s.range.contains(&ix)).map(|s| {
            let k = ix - s.range.start;
            (
                s.hangs(k),
                k,
                s.shown.get(k).copied().unwrap_or_default(),
                s.comes_in(k).then(|| s.heights.clone()),
            )
        });
        let row = self.render_row_content(ix, window, cx);
        let row = self.wrap_grow(ix, row);
        let Some((hangs, k, shown, heights)) = sliding else {
            return row;
        };
        clip_row(row, shown, hangs, move |full| {
            if let Some(heights) = &heights {
                heights.borrow_mut()[k] = full;
            }
        })
    }

    /// Clip a growing or shrinking row to this frame's height, and note its natural height.
    fn wrap_grow(&self, ix: usize, row: AnyElement) -> AnyElement {
        let key = match self.rows.get(ix) {
            Some(Row::Thread(id)) => GrowKey::Thread(id.clone()),
            Some(Row::Composer) => GrowKey::Composer,
            _ => return row,
        };
        let Some(g) = self.grows.iter().find(|g| g.key == key) else {
            return row;
        };
        let natural = g.natural.clone();
        clip_row(row, g.shown, false, move |full| natural.set(Some(full)))
    }

    /// Whether a resolved thread is shrinking shut, so still drawn open.
    pub fn is_shutting(&self, id: &str) -> bool {
        self.grows.iter().any(
            |g| matches!(&g.end, GrowEnd::CloseGroup(k) if k.strip_prefix("thread:") == Some(id)),
        )
    }

    fn render_row_content(
        &mut self,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(row) = self.rows.get(ix).cloned() else {
            return div().into_any_element();
        };
        match row {
            Row::Line(l) => self.render_line(ix, &l, cx),
            Row::FileHeader(fi) => self.render_file_header(fi, cx),
            Row::FileTop => self.render_file_top(false, cx),
            Row::Gap {
                file,
                gap,
                count,
                section,
                above,
                below,
                ..
            } => self.render_gap(file, gap, count, section, above, below, cx),
            Row::Fold {
                file,
                hunk,
                start,
                count,
                label,
            } => self.render_fold(ix, file, hunk, start, count, label, cx),
            Row::Thread(id) => threads::render_thread(self, &id, window, cx),
            Row::Composer => threads::render_composer(self, window, cx),
            Row::ThreadGroup { label, key, .. } => {
                let p = palette(cx);
                let open = self.open_groups.contains(&key);
                let selector = format!("thread-group:{key}");
                div()
                    .id(("group", ix))
                    .debug_selector(move || selector.clone())
                    .pl(px(110.))
                    .py_1()
                    .text_size(UI_SIZE)
                    .text_color(p.muted)
                    .cursor_pointer()
                    .hover(|s| s.text_color(p.fg))
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(super::icons::chevron(open, p.muted))
                    .child(label)
                    .on_click(cx.listener(move |v, _, _, cx| v.toggle_group(key.clone(), cx)))
                    .into_any_element()
            }
            Row::Notice(text) => {
                let p = palette(cx);
                div()
                    .pl(px(110.))
                    .py_2()
                    .text_size(UI_SIZE)
                    .text_color(p.muted)
                    .child(text)
                    .into_any_element()
            }
            Row::Overview => threads::render_overview(self, window, cx),
        }
    }

    fn render_line(&mut self, ix: usize, l: &LineRow, cx: &mut Context<Self>) -> AnyElement {
        let p = palette(cx);
        let app = self.app(cx);
        let mono = cx.theme().mono_font_family.clone();
        let text = l.text.as_str().to_string();

        // Syntax highlights for this line.
        let mut highlights: Vec<(Range<usize>, HighlightStyle)> = vec![];
        if let Some(app) = app {
            let hl = if l.file == usize::MAX {
                match &self.kind {
                    ViewKind::File(abs) => app
                        .highlights_for("fs", &crate::util::slashes(abs))
                        .and_then(|h| l.new.and_then(|n| h.get(n as usize - 1).cloned())),
                    _ => None,
                }
            } else {
                app.diff().and_then(|d| {
                    let f = d.files.get(l.file)?;
                    let (rev, path, n) = if l.kind == LineKind::Removed {
                        (&d.from, &f.diff.old_path, l.old?)
                    } else {
                        (&d.to, &f.diff.new_path, l.new?)
                    };
                    app.highlights_for(rev, path)?.get(n as usize - 1).cloned()
                })
            };
            if let Some(hl) = hl {
                highlights = hl
                    .into_iter()
                    .filter(|(r, _)| {
                        r.end <= text.len()
                            && text.is_char_boundary(r.start)
                            && text.is_char_boundary(r.end)
                    })
                    .collect();
            }
        }
        // The changed words, find matches and the cmd-hover underline are layered on top, in this order.
        if let Some(changed) = &l.changed {
            let style = HighlightStyle {
                background_color: Some(if l.kind == LineKind::Removed {
                    p.del_word
                } else {
                    p.add_word
                }),
                ..Default::default()
            };
            highlights = layer(
                highlights,
                changed.iter().map(|r| (r.clone(), style)).collect(),
            );
        }
        if let Some(ms) = self.match_index.get(&ix) {
            let current = self
                .find
                .as_ref()
                .and_then(|f| f.matches.get(f.current))
                .cloned();
            let style = |r: &Range<usize>| {
                let is_current = current
                    .as_ref()
                    .is_some_and(|(cr, rr)| *cr == ix && rr == r);
                HighlightStyle {
                    background_color: Some(if is_current {
                        p.search_current
                    } else {
                        p.search
                    }),
                    color: Some(p.search_fg),
                    ..Default::default()
                }
            };
            highlights = layer(
                highlights,
                ms.iter().map(|r| (r.clone(), style(r))).collect(),
            );
        }
        if let Some((row, r)) = &self.cmd_word
            && *row == ix
        {
            let style = HighlightStyle {
                underline: Some(UnderlineStyle {
                    thickness: px(1.),
                    color: Some(p.accent),
                    wavy: false,
                }),
                color: Some(p.accent),
                ..Default::default()
            };
            highlights = layer(highlights, vec![(r.clone(), style)]);
        }
        let selected = self.selection.and_then(|s| s.in_row(ix, text.len()));
        if let Some(r) = selected.clone().filter(|r| !r.is_empty()) {
            let style = HighlightStyle {
                background_color: Some(p.selection),
                ..Default::default()
            };
            highlights = layer(highlights, vec![(r.clone(), style)]);
            // A find match's dark text would be lost on the selection: give it the usual colour.
            if let Some(ms) = self.match_index.get(&ix) {
                let fg = HighlightStyle {
                    color: Some(p.fg),
                    ..Default::default()
                };
                let over = ms
                    .iter()
                    .map(|m| m.start.max(r.start)..m.end.min(r.end))
                    .filter(|m| !m.is_empty())
                    .map(|m| (m, fg))
                    .collect();
                highlights = layer(highlights, over);
            }
        }
        // The line break is selected too: a space past the end shows it, even on an empty line.
        let len = text.len();
        let mut text = text;
        if self
            .selection
            .is_some_and(|s| selected.is_some() && ix < s.ordered().1.0)
        {
            text.push(' ');
            highlights.push((
                len..len + 1,
                HighlightStyle {
                    background_color: Some(p.selection),
                    ..Default::default()
                },
            ));
        }

        let (bg, sign, sign_color) = match l.kind {
            LineKind::Added => (Some(p.add_bg), "+", p.add_fg),
            LineKind::Removed => (Some(p.del_bg), "−", p.del_fg),
            LineKind::Context => (None, " ", p.gutter),
        };
        let flash = self.flash == Some(ix);
        let is_file_view = l.file == usize::MAX;
        let view = cx.entity().downgrade();
        let styled = StyledText::new(text).with_highlights(highlights);
        let layout = styled.layout().clone();
        // The byte nearest the pointer, also beside the text or in the gutter.
        let nearest = {
            let layout = layout.clone();
            move |pos: Point<Pixels>| layout.index_for_position(pos).unwrap_or_else(|ix| ix)
        };
        let interactive =
            InteractiveText::new(("code", ix), styled).on_hover(move |i, ev, _, cx| {
                let _ = view.update(cx, |v, cx| v.on_text_hover(ix, i, ev.modifiers, cx));
            });
        let moved_from = l.moved_from;
        // Wide enough for four digits at the default size, with room to spare.
        let gutter = code_size(cx) * 3.2;
        let num = |n: Option<u32>| {
            div()
                .w(gutter)
                .flex_none()
                .text_right()
                .pr_2()
                .text_color(p.gutter)
                .child(n.map(|n| n.to_string()).unwrap_or_default())
        };

        h_flex()
            .id(("line", ix))
            .group("line")
            .w_full()
            .items_start()
            .on_mouse_move({
                let nearest = nearest.clone();
                cx.listener(move |v, ev: &MouseMoveEvent, _, cx| {
                    v.on_line_mouse_move(ix, nearest(ev.position), ev, cx)
                })
            })
            .font_family(mono)
            .text_size(code_size(cx))
            .line_height(line_height(cx))
            .when_some(bg, |d, bg| d.bg(bg))
            .when(flash, |d| d.bg(p.highlight))
            // A line from the file the block moved out of: its number in that file, tinted.
            .when(!is_file_view, |d| {
                d.child(num(l.old).when(moved_from, |d| d.text_color(p.accent)))
            })
            .child(num(l.new))
            .child(
                div()
                    .id(("add", ix))
                    .debug_selector(move || format!("add-comment:{ix}"))
                    .w(px(22.))
                    .flex_none()
                    .flex()
                    .justify_center()
                    .relative()
                    .child(
                        div()
                            .text_color(sign_color)
                            .when(!moved_from, |d| d.group_hover("line", |s| s.invisible()))
                            .child(if is_file_view && l.kind == LineKind::Context {
                                " "
                            } else {
                                sign
                            }),
                    )
                    .when(!moved_from, |d| {
                        d.child(
                            div()
                                .absolute()
                                .top(px(2.))
                                .size(px(16.))
                                .rounded_sm()
                                .bg(p.accent)
                                .text_color(cx.theme().primary_foreground)
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(UI_SIZE)
                                .invisible()
                                .group_hover("line", |s| s.visible())
                                .cursor_pointer()
                                .child("+"),
                        )
                    })
                    .when(!moved_from, |d| {
                        d.on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |v, ev: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                v.open_composer_at(ix, ev.modifiers.shift, window, cx);
                            }),
                        )
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .pr_4()
                    .debug_selector(move || format!("code:{ix}"))
                    .cursor_text()
                    .when(self.cmd_word.as_ref().is_some_and(|(r, _)| *r == ix), |d| {
                        d.cursor_pointer()
                    })
                    .child(interactive)
                    .on_mouse_down(MouseButton::Left, {
                        let nearest = nearest.clone();
                        cx.listener(move |v, ev: &MouseDownEvent, window, cx| {
                            v.on_text_mouse_down(ix, nearest(ev.position), ev, window, cx)
                        })
                    })
                    .on_mouse_down(MouseButton::Middle, {
                        let nearest = nearest.clone();
                        cx.listener(move |v, ev: &MouseDownEvent, window, cx| {
                            v.on_text_mouse_down(ix, nearest(ev.position), ev, window, cx)
                        })
                    })
                    .on_mouse_down(MouseButton::Right, {
                        let nearest = nearest.clone();
                        cx.listener(move |v, ev: &MouseDownEvent, window, cx| {
                            v.on_text_mouse_down(ix, nearest(ev.position), ev, window, cx)
                        })
                    }),
            )
            .into_any_element()
    }

    fn render_file_header(&mut self, fi: usize, cx: &mut Context<Self>) -> AnyElement {
        v_flex()
            .w_full()
            .pt(HEADER_GAP)
            .children(self.render_file_bar(fi, false, cx))
            .into_any_element()
    }

    /// A file's header bar: in its row, or held at the top of the view (`sticky`).
    fn render_file_bar(
        &mut self,
        fi: usize,
        sticky: bool,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let p = palette(cx);
        let app = self.app(cx)?;
        let f = app.diff().and_then(|d| d.files.get(fi))?;
        // The held copy goes by other names, so tests can tell the two apart.
        let prefix = if sticky { "sticky-" } else { "" };
        let path = f.path().to_string();
        let collapsed = self.is_collapsed(f, app);
        let viewed = app.is_viewed(&path, &f.fingerprint);
        let category = f.class.category;
        let noise_tag = match f.class.summary.as_str() {
            // Peripheral files say what they are: "docs", "changelog", "CI config"…
            s if category == Category::Peripheral => s.to_string(),
            "" => category.label().to_string(),
            s => format!("{} · {s}", category.label()),
        };
        let (status, scolor) = match f.diff.status {
            crate::diff_model::FileStatus::Added => ("A", p.add_fg),
            crate::diff_model::FileStatus::Deleted => ("D", p.del_fg),
            crate::diff_model::FileStatus::Renamed => ("R", p.accent),
            crate::diff_model::FileStatus::Modified => ("M", p.pending),
        };
        let renamed_from = (f.diff.status == crate::diff_model::FileStatus::Renamed)
            .then(|| f.diff.old_path.clone());
        let (adds, dels) = (f.diff.additions(), f.diff.deletions());
        let threads = app
            .discussions()
            .iter()
            .filter(|d| {
                d.anchor
                    .as_ref()
                    .is_some_and(|a| a.new_path == f.diff.new_path)
                    && !d.resolved
            })
            .count();
        let abs = app.worktree().map(|w| w.join(&f.diff.new_path));
        let p2 = path.clone();
        let p3 = path.clone();
        Some(
            h_flex()
                .id(("fh", fi))
                .debug_selector({
                    let path = path.clone();
                    move || format!("{prefix}file-header:{path}")
                })
                .w_full()
                .h(HEADER_HEIGHT)
                .px_3()
                .gap_2()
                .bg(p.panel)
                // Held at the top, the edge above it already draws the line.
                .when(!sticky, |d| d.border_t_1())
                .border_b_1()
                .border_color(p.border)
                .text_size(UI_SIZE)
                .cursor_pointer()
                .on_click(cx.listener(move |v, _, _, cx| {
                    if sticky && collapsed {
                        // Opened from above it: land on it, not in the file after.
                        v.pending_file = Some(p2.clone());
                    } else if sticky {
                        v.shut_held(fi, &p2);
                    }
                    v.toggle_collapsed(&p2, !collapsed, cx)
                }))
                .child(super::icons::chevron(!collapsed, p.muted))
                .child(
                    div()
                        .text_color(scolor)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(status),
                )
                .child(div().child(path.clone()))
                .children(renamed_from.map(|o| div().text_color(p.muted).child(format!("← {o}"))))
                .when(category != Category::Core, |d| {
                    d.child(super::app::tag(&noise_tag, p.muted, cx))
                })
                .when(threads > 0, |d| {
                    d.child(div().text_color(p.muted).child(format!("💬 {threads}")))
                })
                .child(div().flex_1())
                .child(div().text_color(p.add_fg).child(format!("+{adds}")))
                .child(div().text_color(p.del_fg).child(format!("−{dels}")))
                .children(abs.filter(|a| a.exists()).map(|abs| {
                    inline_button(("open", fi), "Open file")
                        .debug_selector({
                            let path = p3.clone();
                            move || format!("{prefix}open-file:{path}")
                        })
                        .outline()
                        .on_click(cx.listener(move |v, _, window, cx| {
                            cx.stop_propagation();
                            let abs = abs.clone();
                            v.with_app_later(window, cx, move |app, window, cx| {
                                app.open_file(abs, None, None, false, None, None, window, cx)
                            });
                        }))
                }))
                .child(
                    h_flex()
                        .id(("viewed", fi))
                        .debug_selector({
                            let path = p3.clone();
                            move || format!("{prefix}viewed:{path}")
                        })
                        // A real checkbox and its label inside a button's border, like GitHub's.
                        .gap_1p5()
                        .px_1p5()
                        .h(px(20.))
                        .rounded_sm()
                        .border_1()
                        .border_color(if viewed {
                            p.add_fg.opacity(0.5)
                        } else {
                            p.border
                        })
                        .text_size(LABEL_SIZE)
                        .text_color(if viewed { p.add_fg } else { p.muted })
                        .cursor_pointer()
                        .hover(|s| s.bg(p.hover))
                        .child(
                            div()
                                .size(px(12.))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(3.))
                                .border_1()
                                .when(viewed, |d| {
                                    d.bg(p.add_fg)
                                        .border_color(p.add_fg)
                                        .child(super::icons::icon(
                                            super::icons::CHECK,
                                            p.bg,
                                            px(10.),
                                        ))
                                })
                                .when(!viewed, |d| d.border_color(p.muted)),
                        )
                        .child("Viewed")
                        .on_click(cx.listener(move |v, _, _, cx| {
                            cx.stop_propagation();
                            let path = p3.clone();
                            if sticky && !viewed && !collapsed {
                                // Marked viewed, it shuts.
                                v.shut_held(fi, &path);
                            }
                            v.collapsed.remove(&path);
                            let _ = v.app.update(cx, |app, cx| app.toggle_viewed(&path, cx));
                        })),
                ),
        )
    }

    fn render_file_top(&mut self, sticky: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = palette(cx);
        let ViewKind::File(abs) = &self.kind else {
            return div().into_any_element();
        };
        let app = self.app(cx);
        let rel = self.file_rel.clone();
        let changed = rel
            .as_deref()
            .is_some_and(|r| app.is_some_and(|a| a.is_changed_file(r)));
        let label = match (&rel, changed) {
            (Some(_), true) => "changed in this MR",
            (Some(_), false) => "not changed in this MR",
            (None, _) => "outside the repository (read-only)",
        };
        let shown = rel
            .clone()
            .unwrap_or_else(|| super::app::shorten_external(abs));
        let rel2 = rel.clone();
        h_flex()
            .w_full()
            .h(HEADER_HEIGHT)
            .px_3()
            .gap_3()
            .bg(p.panel)
            .border_b_1()
            .border_color(p.border)
            .text_size(UI_SIZE)
            .child(div().child(shown))
            .child(
                div()
                    .text_color(if changed { p.pending } else { p.muted })
                    .child(label),
            )
            .child(div().flex_1())
            .when(changed, |d| {
                d.child(
                    inline_button("show-in-changes", "Show in Changes")
                        .outline()
                        .debug_selector(move || {
                            if sticky {
                                "sticky-show-in-changes".into()
                            } else {
                                "show-in-changes".into()
                            }
                        })
                        .on_click(cx.listener(move |v, _, window, cx| {
                            if let Some(r) = rel2.clone() {
                                v.with_app_later(window, cx, move |app, window, cx| {
                                    app.reveal_in_changes(&r, window, cx)
                                });
                            }
                        })),
                )
            })
            .into_any_element()
    }

    fn render_gap(
        &mut self,
        file: usize,
        gap: usize,
        count: u32,
        section: SharedString,
        above: bool,
        below: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = palette(cx);
        let path = self
            .app(cx)
            .and_then(|a| {
                a.diff()
                    .and_then(|d| d.files.get(file))
                    .map(|f| f.path().to_string())
            })
            .unwrap_or_default();
        // Like GitHub: arrows in the gutter open GAP_STEP lines from the hunk on that side; the
        // count opens all of them. A short gap has only the count.
        let link = |name: &'static str,
                    label: String,
                    tip: &'static str,
                    how: Expand,
                    cx: &mut Context<Self>| {
            let path = path.clone();
            let selector = format!("gap-{name}:{path}:{gap}");
            div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector.clone())
                .cursor_pointer()
                .text_color(p.accent)
                .hover(|s| s.opacity(0.8))
                .tooltip(move |window, cx| {
                    gpui_component::tooltip::Tooltip::new(tip).build(window, cx)
                })
                .child(label)
                .on_click(cx.listener(move |v, _, _, cx| v.expand_gap(path.clone(), gap, how, cx)))
        };
        let stepped = count > GAP_STEP;
        h_flex()
            .id(("gap", file * 10_000 + gap))
            .w_full()
            .h(SUMMARY_HEIGHT)
            .gap_3()
            .bg(p.hover)
            .text_size(UI_SIZE)
            .text_color(p.muted)
            .child(
                h_flex()
                    .w(px(80.))
                    .flex_none()
                    .justify_end()
                    .gap_2()
                    .pr_2()
                    .when(stepped && above, |d| {
                        d.child(link(
                            "down",
                            "↓".into(),
                            "Show 20 more lines",
                            Expand::Down,
                            cx,
                        ))
                    })
                    .when(stepped && below, |d| {
                        d.child(link("up", "↑".into(), "Show 20 more lines", Expand::Up, cx))
                    })
                    .when(count > 0 && !stepped, |d| d.child("⋯")),
            )
            .when(count > 0, |d| {
                d.child(link(
                    "all",
                    format!(
                        "{count} unchanged line{}",
                        if count == 1 { "" } else { "s" }
                    ),
                    "Show them all",
                    Expand::All,
                    cx,
                ))
            })
            // The enclosing scope is code.
            .when(!section.is_empty(), |d| {
                d.child(
                    div()
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_size(code_size(cx))
                        .text_color(p.subtle)
                        .child(section),
                )
            })
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_fold(
        &mut self,
        ix: usize,
        file: usize,
        hunk: usize,
        start: usize,
        count: usize,
        label: SharedString,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = palette(cx);
        let path = self
            .app(cx)
            .and_then(|a| {
                a.diff()
                    .and_then(|d| d.files.get(file))
                    .map(|f| f.path().to_string())
            })
            .unwrap_or_default();
        let sel = format!("fold:{path}:{hunk}:{start}");
        h_flex()
            .id(("fold", ix))
            .debug_selector(move || sel.clone())
            .w_full()
            .h(SUMMARY_HEIGHT)
            .gap_3()
            .bg(p.hover)
            .text_size(UI_SIZE)
            .text_color(p.muted)
            .cursor_pointer()
            .hover(|s| s.text_color(p.fg))
            .child(
                h_flex()
                    .w(px(80.))
                    .flex_none()
                    .justify_end()
                    .pr_2()
                    .child(super::icons::icon(
                        super::icons::CHEVRON_RIGHT,
                        p.muted,
                        px(12.),
                    )),
            )
            .child(div().text_color(p.accent).child(format!(
                "{count} line{} hidden",
                if count == 1 { "" } else { "s" }
            )))
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(label),
            )
            .on_click(cx.listener(move |v, _, _, cx| v.expand_fold(path.clone(), hunk, start, cx)))
            .into_any_element()
    }

    /// Get ready to shut file `fi` from its header held at the top: note the first of its rows
    /// that shows under the header, for its lines to slide shut from there.
    fn shut_held(&mut self, fi: usize, path: &str) {
        let view = self.list.viewport_bounds();
        let under = view.top() + HEADER_HEIGHT;
        let top = self.list.logical_scroll_top().item_ix;
        self.held_shut = (top..self.rows.len())
            .take_while(|&ix| !matches!(self.rows[ix], Row::FileHeader(_)) || ix == top)
            .find_map(|ix| {
                let b = self.list.bounds_for_item(ix)?;
                (b.bottom() > under && !matches!(self.rows[ix], Row::FileHeader(_))).then_some(
                    HeldShut {
                        file: fi,
                        first: ix,
                        top: b.top() - view.top(),
                    },
                )
            });
        if self.held_shut.is_none() {
            // Nothing of it in view: land on its header.
            self.pending_file = Some(path.to_string());
        }
    }

    /// The header row of the file at the top of the view, once that header has gone up out of
    /// sight, and how far up the next file's header pushes it (0 or less).
    pub fn sticky_header(&self) -> Option<(usize, Pixels)> {
        let top = self.list.logical_scroll_top();
        let header_from = |from: usize| {
            (0..=from.min(self.rows.len().checked_sub(1)?))
                .rev()
                .find(|&i| matches!(self.rows[i], Row::FileHeader(_) | Row::FileTop))
        };
        let mut ix = header_from(top.item_ix)?;
        let gap = match self.rows[ix] {
            Row::FileHeader(_) => HEADER_GAP,
            _ => px(0.),
        };
        if ix == top.item_ix && top.offset_in_item <= gap {
            // Its bar is still in its row: the header held is the one before, on its way out.
            ix = header_from(ix.checked_sub(1)?)?;
        }
        let view = self.list.viewport_bounds();
        let y = self.rows[ix + 1..]
            .iter()
            .position(|r| matches!(r, Row::FileHeader(_)))
            .and_then(|k| self.list.bounds_for_item(ix + 1 + k))
            // Up to the room above the next bar, so their borders don't touch.
            .map_or(px(0.), |b| {
                (b.top() - view.top() - HEADER_HEIGHT).min(px(0.))
            });
        (y > -HEADER_HEIGHT).then_some((ix, y))
    }

    fn render_sticky_header(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (ix, y) = self.sticky_header()?;
        let bar = match self.rows[ix] {
            Row::FileHeader(fi) => self.render_file_bar(fi, true, cx)?.into_any_element(),
            _ => self.render_file_top(true, cx),
        };
        // Only what shows of it takes the mouse: the next header comes in under the rest.
        Some(
            div()
                .id("sticky-header")
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .h(HEADER_HEIGHT + y)
                .overflow_hidden()
                .block_mouse_except_scroll()
                .child(div().absolute().top(y).left_0().right_0().child(bar))
                .into_any_element(),
        )
    }

    fn render_find_bar(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = palette(cx);
        let find = self.find.as_ref()?;
        let count = find.matches.len();
        let pos = if count == 0 { 0 } else { find.current + 1 };
        Some(
            h_flex()
                .debug_selector(|| "find-bar".into())
                .absolute()
                // Below the file header held at the top, not over it.
                .top(HEADER_HEIGHT + px(8.))
                .right_4()
                .w(px(360.))
                .gap_2()
                .p_1()
                .bg(cx.theme().popover)
                .border_1()
                .border_color(p.border)
                .rounded_md()
                .shadow_md()
                .child(div().flex_1().child(Input::new(&find.input).small()))
                .child(
                    div()
                        .text_size(LABEL_SIZE)
                        .text_color(p.muted)
                        .child(format!("{pos}/{count}")),
                )
                .child(
                    div()
                        .id("find-prev")
                        .px_1()
                        .cursor_pointer()
                        .child("↑")
                        .on_click(cx.listener(|v, _, _, cx| v.find_step(-1, cx))),
                )
                .child(
                    div()
                        .id("find-next")
                        .px_1()
                        .cursor_pointer()
                        .child("↓")
                        .on_click(cx.listener(|v, _, _, cx| v.find_step(1, cx))),
                )
                .child(
                    div()
                        .id("find-close")
                        .px_1()
                        .cursor_pointer()
                        .child("×")
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.dismiss(cx);
                        })),
                )
                .into_any_element(),
        )
    }

    fn render_menu(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = palette(cx);
        let menu = self.menu.as_ref()?;
        let row = menu.row;
        let word = menu.word.clone();
        let ix = word.as_ref().map(|(r, _)| r.start).unwrap_or(0);
        let with_key = |label: &str, action: &dyn Action| {
            super::keys::label(action, cx)
                .map_or_else(|| label.to_string(), |key| format!("{label}   {key}"))
        };
        let (definition, usages) = (
            with_key("Go to definition", &super::GoToDefinition),
            with_key("Find usages", &super::FindUsages),
        );
        let link = self.line_link(Some(row), cx).is_some();
        let copy_link = with_key(
            if self.links_several(Some(row)) {
                "Copy link to lines"
            } else {
                "Copy link to line"
            },
            &super::CopyLink,
        );
        let item = |id: &'static str, label: String| {
            div()
                .id(id)
                .debug_selector(move || id.to_string())
                .px_3()
                .py_1()
                .rounded_sm()
                .cursor_pointer()
                .hover(|s| s.bg(p.hover))
                .child(label)
        };
        let can_nav = word.is_some()
            && matches!(self.rows.get(row), Some(Row::Line(l)) if l.kind != LineKind::Removed);
        let w = word.as_ref().map(|(_, w)| w.clone()).unwrap_or_default();
        let w2 = w.clone();
        let menu_el =
            v_flex()
                .min_w(px(220.))
                .p_1()
                .bg(cx.theme().popover)
                .border_1()
                .border_color(p.border)
                .rounded_md()
                .shadow_lg()
                .text_size(UI_SIZE)
                .when(can_nav, |d| {
                    d.child(item("m-def", definition).on_click(cx.listener(
                        move |v, _, window, cx| {
                            v.menu = None;
                            v.definition_at(row, ix, false, window, cx);
                        },
                    )))
                    .child(
                        item("m-def-tab", "Open definition in new tab".into()).on_click(
                            cx.listener(move |v, _, window, cx| {
                                v.menu = None;
                                v.definition_at(row, ix, true, window, cx);
                            }),
                        ),
                    )
                    .child(item("m-usages", usages).on_click(cx.listener(
                        move |v, _, window, cx| {
                            v.menu = None;
                            v.usages_at(row, ix, window, cx);
                        },
                    )))
                })
                .when(!w.is_empty(), |d| {
                    d.child(item("m-search", format!("Search “{w}” in repo")).on_click(
                        cx.listener(move |v, _, window, cx| {
                            v.menu = None;
                            let w = w2.clone();
                            let _ = v.app.update(cx, |app, cx| {
                                app.panel_open = true;
                                app.panel
                                    .update(cx, |p, cx| p.start_search(Some(w), true, window, cx));
                                cx.notify();
                            });
                        }),
                    ))
                })
                .child(
                    item("m-comment", "Add comment on this line".into()).on_click(cx.listener(
                        move |v, _, window, cx| {
                            v.menu = None;
                            v.open_composer_at(row, false, window, cx);
                        },
                    )),
                )
                .when(link, |d| {
                    d.child(item("m-copy-link", copy_link).on_click(cx.listener(
                        move |v, _, _, cx| {
                            v.menu = None;
                            v.copy_line_link(Some(row), cx);
                            cx.notify();
                        },
                    )))
                })
                .child(item("m-copy", "Copy line".into()).on_click(cx.listener(
                    move |v, _, _, cx| {
                        v.menu = None;
                        if let Some(Row::Line(l)) = v.rows.get(row) {
                            cx.write_to_clipboard(ClipboardItem::new_string(
                                l.text.as_str().to_string(),
                            ));
                        }
                        cx.notify();
                    },
                )));
        Some(
            deferred(
                anchored()
                    .position(menu.position)
                    .snap_to_window_with_margin(px(8.))
                    .child(
                        div()
                            // Presses on the menu don't reach the code under it, which would
                            // start a selection and shut the menu before the click lands.
                            .occlude()
                            .on_mouse_down_out(cx.listener(|v, _, _, cx| {
                                v.menu = None;
                                cx.notify();
                            }))
                            .child(menu_el),
                    ),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }
}

/// While a drag selects, follow the pointer through the whole window, also off the lines and
/// outside the list, and end the drag where the button comes up.
fn follow_drag(view: WeakEntity<CodeView>) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |_, _, window, _| {
            let moved = view.clone();
            window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
                if phase == DispatchPhase::Bubble {
                    let _ = moved.update(cx, |v, cx| v.on_drag_move(ev, cx));
                }
            });
            let view = view.clone();
            window.on_mouse_event(move |ev: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Bubble && ev.button == MouseButton::Left {
                    let _ = view.update(cx, |v, cx| {
                        v.end_drag();
                        cx.notify();
                    });
                }
            });
        },
    )
    .absolute()
    .size_0()
}

/// How far a drag scrolls each tick with the pointer at height `y`: from the last 16px inside
/// the list's edge on, faster the farther out. Negative scrolls up.
fn drag_scroll_speed(y: Pixels, list: Bounds<Pixels>) -> Option<Pixels> {
    const ZONE: f32 = 16.;
    const RAMP: f32 = 96.;
    const SLOW: f32 = 4.;
    const FAST: f32 = 48.;
    let speed = |past: Pixels| px(SLOW + (FAST - SLOW) * (f32::from(past) / RAMP).min(1.));
    if y > list.bottom() - px(ZONE) {
        Some(speed(y - (list.bottom() - px(ZONE))))
    } else if y < list.top() + px(ZONE) {
        Some(-speed(list.top() + px(ZONE) - y))
    } else {
        None
    }
}

/// Put `top` over `base`, splitting ranges where they overlap. Both are in order and don't
/// overlap among themselves, and so is the result.
fn layer(
    base: Vec<(Range<usize>, HighlightStyle)>,
    top: Vec<(Range<usize>, HighlightStyle)>,
) -> Vec<(Range<usize>, HighlightStyle)> {
    if top.is_empty() {
        return base;
    }
    let mut out = Vec::with_capacity(base.len() + 2 * top.len());
    let (mut base, mut top) = (base.into_iter().peekable(), top.into_iter().peekable());
    let mut at = 0;
    loop {
        // What covers `at` in each, or comes next.
        while base.next_if(|(r, _)| r.end <= at).is_some() {}
        while top.next_if(|(r, _)| r.end <= at).is_some() {}
        let (b, t) = (base.peek(), top.peek());
        let Some(start) = b.iter().chain(&t).map(|(r, _)| r.start.max(at)).min() else {
            return out;
        };
        let end = b
            .iter()
            .chain(&t)
            .map(|(r, _)| if r.start > start { r.start } else { r.end })
            .min()
            .unwrap_or(start);
        let over = |x: Option<&(Range<usize>, HighlightStyle)>| {
            x.filter(|(r, _)| r.start <= start).map(|(_, s)| *s)
        };
        let style = match (over(b), over(t)) {
            (Some(b), Some(t)) => b.highlight(t),
            (b, t) => b.or(t).unwrap_or_default(),
        };
        out.push((start..end, style));
        at = end;
    }
}

impl Focusable for CodeView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for CodeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.stale(cx) {
            self.rebuild(cx);
        }
        let width = self.list.viewport_bounds().size.width;
        if width != self.list_width {
            self.list_width = width;
            // Leaves the heights it knows as they are.
            let _ = self.list.clone().with_uniform_item_height(line_height(cx));
        }
        self.step_slides(window, cx);
        self.step_grows(window, cx);
        self.step_held_settle(window, cx);
        let p = palette(cx);
        let view = cx.entity().downgrade();
        let sticky = self.render_sticky_header(cx);
        let find_bar = self.render_find_bar(cx);
        let menu = self.render_menu(cx);
        let _ = window;
        div()
            .relative()
            .size_full()
            .bg(p.bg)
            .child(
                list(self.list.clone(), move |ix, window, cx| {
                    view.update(cx, |v, cx| v.render_row(ix, window, cx))
                        .unwrap_or_else(|_| div().into_any_element())
                })
                .size_full(),
            )
            .children(sticky)
            .child(watch_list_width(&self.list, width, cx.entity().downgrade()))
            .when(self.selecting, |d| {
                d.child(follow_drag(cx.entity().downgrade()))
            })
            .vertical_scrollbar(&ListBar(self.list.clone()))
            .children(find_bar)
            .children(menu)
    }
}

impl CodeView {
    /// Ease the scroll of a file shut from its held header by one frame, so its header ends
    /// fully in view rather than cut by the part of a line that showed under it.
    fn step_held_settle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = &mut self.held_settle else {
            return;
        };
        let header = self
            .rows
            .iter()
            .position(|r| matches!(r, Row::FileHeader(f) if *f == s.file));
        let top = self.list.logical_scroll_top();
        let Some(ix) = header.filter(|&ix| top.item_ix == ix && top.offset_in_item == s.last)
        else {
            self.held_settle = None;
            return;
        };
        let now = motion::now(cx);
        let offset = s.from + (HEADER_GAP - s.from) * s.tween.at(now);
        self.list.scroll_to(ListOffset {
            item_ix: ix,
            offset_in_item: offset,
        });
        s.last = offset;
        if s.tween.done(now) {
            self.held_settle = None;
        } else {
            window.request_animation_frame();
        }
    }

    /// Advance the growing and shrinking rows by one frame, and finish those that are done.
    fn step_grows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.grows.is_empty() {
            return;
        }
        let now = motion::now(cx);
        let mut done = vec![];
        for (i, g) in self.grows.iter_mut().enumerate() {
            g.step(now);
            g.frames.tick(now);
            if g.tween.done(now) {
                g.frames.report(
                    if matches!(g.end, GrowEnd::Keep) {
                        "grow"
                    } else {
                        "shrink"
                    },
                    &g.tween,
                    now,
                    window,
                    cx,
                );
                done.push(i);
            }
        }
        let mut rebuild = false;
        for i in done.into_iter().rev() {
            let g = self.grows.remove(i);
            match g.end {
                GrowEnd::Keep => {
                    // Back to its natural height.
                    if let Some(ix) = self.row_of(&g.key) {
                        self.list.remeasure_items(ix..ix + 1);
                    }
                }
                GrowEnd::CloseGroup(key) => {
                    self.open_groups.remove(&key);
                    rebuild = true;
                }
                GrowEnd::DropComposer => {
                    self.composer = None;
                    rebuild = true;
                }
            }
        }
        if rebuild {
            self.rebuild(cx);
        }
        for ix in self
            .grows
            .iter()
            .filter_map(|g| self.row_of(&g.key))
            .collect::<Vec<_>>()
        {
            self.list.remeasure_items(ix..ix + 1);
        }
        if !self.grows.is_empty() {
            window.request_animation_frame();
        }
    }

    /// Advance the slides by one frame: clip their rows anew and ask for the next frame.
    fn step_slides(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.slides.is_empty() {
            return;
        }
        let now = motion::now(cx);
        let mut finished = false;
        for s in &mut self.slides {
            s.frames.tick(now);
            if s.tween.done(now) {
                s.frames.report(
                    &format!("{} rows for {}", s.range.len() - s.out.len(), s.out.len()),
                    &s.tween,
                    now,
                    window,
                    cx,
                );
                finished = true;
            } else {
                s.layout(now);
            }
        }
        if finished {
            self.slides.retain(|s| !s.tween.done(now));
            self.rebuild(cx);
        }
        for s in &self.slides {
            self.list.remeasure_items(s.range.clone());
        }
        if !self.slides.is_empty() {
            window.request_animation_frame();
        }
    }
}

/// Whether the current noise level hides `f`: collapsed in Changes, gone from the sidebar.
pub fn hides(f: &ChangedFile, app: &ReviewApp) -> bool {
    may_hide_as_noise(f, app)
        && f.class
            .category
            .hidden_from()
            .is_some_and(|l| l <= app.noise)
}

/// Whether `f` is noise that Hide noise may take away: never the whole change (when no file
/// needs reading), and never a file someone is discussing.
pub fn may_hide_as_noise(f: &ChangedFile, app: &ReviewApp) -> bool {
    f.class.category != Category::Core
        && app.diff().is_some_and(|d| d.has_core)
        && !has_open_threads(f, app)
}

fn has_open_threads(f: &ChangedFile, app: &ReviewApp) -> bool {
    app.discussions().iter().any(|d| {
        !d.resolved
            && !d.is_system()
            && d.anchor
                .as_ref()
                .is_some_and(|a| a.new_path == f.diff.new_path || a.old_path == f.diff.old_path)
    })
}

/// "imports, moved from src/client.rs" for a folded run.
fn fold_label(
    run: &classify::FoldRun,
    lines: &[crate::diff_model::DiffLine],
    reasons: &[Option<Reason>],
    f: &ChangedFile,
    diff: &crate::session::DiffSet,
) -> String {
    let removed = lines.iter().filter(|l| l.kind == LineKind::Removed).count();
    let added = lines.iter().filter(|l| l.kind == LineKind::Added).count();
    let edited = lines
        .iter()
        .zip(reasons)
        .filter(|(l, r)| matches!(r, Some(Reason::MovedEdited { .. })) && !l.text.trim().is_empty())
        .count();
    run.reasons
        .iter()
        .map(|r| match r {
            Reason::Test => "test code".to_string(),
            Reason::Import => "imports".to_string(),
            Reason::Reexport => "re-exports".to_string(),
            Reason::SideEffectImport => "side-effect imports".to_string(),
            Reason::Format => "formatting".to_string(),
            Reason::Rename => match f.class.renames.as_slice() {
                [] => "renames".to_string(),
                [(a, b)] => format!("rename {a} → {b}"),
                [(a, b), rest @ ..] => format!("renames {a} → {b} +{}", rest.len()),
            },
            Reason::Moved { file } | Reason::MovedEdited { file } => {
                let other = diff
                    .files
                    .get(*file as usize)
                    .map(|o| o.path())
                    .unwrap_or("another file");
                let moved = if other == f.path() {
                    "moved within this file".to_string()
                } else if removed >= added {
                    format!("moved to {other}")
                } else {
                    format!("moved from {other}")
                };
                match edited {
                    0 => moved,
                    n => format!(
                        "{moved}, {n} line{} edited there",
                        if n == 1 { "" } else { "s" }
                    ),
                }
            }
            Reason::Comment => "comments".to_string(),
            Reason::Blank => String::new(),
        })
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::{SameRow, changed_rows, layer, word_at};
    use gpui::{HighlightStyle, hsla};

    /// Rows by letter: lines `a` to `z`, threads `A` to `Z`, and `.` for one never the same.
    fn rows(s: &str) -> Vec<Option<SameRow>> {
        s.chars()
            .map(|c| match c {
                '.' => None,
                'A'..='Z' => Some(SameRow::Thread(c.to_string())),
                _ => Some(SameRow::Line {
                    file: 0,
                    old: None,
                    new: Some(c as u32),
                    moved_from: false,
                }),
            })
            .collect()
    }

    fn changes(old: &str, new: &str) -> Vec<(String, String)> {
        let new_rows: Vec<SameRow> = rows(new).into_iter().flatten().collect();
        changed_rows(&rows(old), &new_rows)
            .into_iter()
            .map(|(o, n)| (old[o].to_string(), new[n].to_string()))
            .collect()
    }

    fn pairs(p: &[(&str, &str)]) -> Vec<(String, String)> {
        p.iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect()
    }

    #[test]
    fn only_the_changed_stretches_are_found() {
        assert_eq!(changes("abc", "abc"), []);
        assert_eq!(changes("abc", "axyc"), pairs(&[("b", "xy")]));
        assert_eq!(changes("ac", "abc"), pairs(&[("", "b")]));
        assert_eq!(changes("abcd", "ad"), pairs(&[("bc", "")]));
        assert_eq!(
            changes("abcde", "xbcdyz"),
            pairs(&[("a", "x"), ("e", "yz")])
        );
        assert_eq!(
            changes("a..d", "abcd"),
            pairs(&[("..", "bc")]),
            "sliding rows are always a stretch"
        );
    }

    #[test]
    fn a_thread_goes_with_the_line_above_it() {
        assert_eq!(
            changes("aTb", "aTxb"),
            pairs(&[("", "x")]),
            "it stays under its line"
        );
        assert_eq!(
            changes("abcT", "aTbc"),
            pairs(&[("", "T"), ("T", "")]),
            "moved up, it takes nothing with it"
        );
    }

    #[test]
    fn layers_split_where_they_overlap() {
        let text = |h: f32| HighlightStyle {
            color: Some(hsla(h, 1., 0.5, 1.)),
            ..Default::default()
        };
        let back = |h: f32| HighlightStyle {
            background_color: Some(hsla(h, 1., 0.5, 1.)),
            ..Default::default()
        };
        let both = |t: f32, b: f32| text(t).highlight(back(b));
        let base = vec![(0..4, text(0.1)), (4..6, text(0.2)), (10..12, text(0.3))];
        assert_eq!(layer(base.clone(), vec![]), base);
        assert_eq!(layer(vec![], vec![(1..3, back(0.5))]), [(1..3, back(0.5))]);
        assert_eq!(
            layer(
                base,
                vec![(2..5, back(0.5)), (8..11, back(0.6)), (14..15, back(0.7))]
            ),
            [
                (0..2, text(0.1)),
                (2..4, both(0.1, 0.5)),
                (4..5, both(0.2, 0.5)),
                (5..6, text(0.2)),
                (8..10, back(0.6)),
                (10..11, both(0.3, 0.6)),
                (11..12, text(0.3)),
                (14..15, back(0.7)),
            ]
        );
        assert_eq!(
            layer(vec![(0..6, back(0.5))], vec![(2..4, back(0.6))]),
            [(0..2, back(0.5)), (2..4, back(0.6)), (4..6, back(0.5))],
            "the top one wins"
        );
    }

    #[test]
    fn words() {
        assert_eq!(word_at("let foo_bar = 1;", 6).unwrap().1, "foo_bar");
        assert_eq!(word_at("a.b", 1), None);
        assert_eq!(word_at("x", 1).unwrap().1, "x");
    }
}
