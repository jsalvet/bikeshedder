//! The window `bs` opens without arguments: the reviews waiting for the user, their own, all in
//! their projects or, inside a clone, those of its project, to pick one. Those in the projects
//! of the settings, which have a clone, come before the others.

mod fetch;
mod messages;
mod open;
mod render;

use super::settings::{Section, Settings};
use super::window_controls::WindowDrag;
use super::*;
use crate::cli::{self, Target};
use crate::forge::Forge;
use crate::forge::source::{ReviewSource, ReviewSummary};
use crate::projects::{self, Projects};
use crate::store::Store;
use fetch::{Fetched, Part};
use gpui::*;
use gpui_component::VirtualListScrollHandle;
use gpui_component::input::{InputEvent, InputState};
use nucleo_matcher::pattern::{AtomKind, CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use open::Chosen;
use render::{HEADING_HEIGHT, ROW_HEIGHT};
use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

/// What the switch at the top chooses from.
#[derive(Clone, Copy, PartialEq)]
enum Tab {
    /// The project of the clone `bs` runs in. Only there, and it starts here then.
    Here,
    ForReview,
    Mine,
    All,
}

impl Tab {
    const ALL: [Tab; 4] = [Tab::Here, Tab::ForReview, Tab::Mine, Tab::All];

    /// What to ask the services for. For All, the projects with a clone are the quicker answer.
    fn parts(self) -> &'static [Part] {
        match self {
            Tab::ForReview => &[Part::ForReview],
            Tab::Mine => &[Part::Mine],
            Tab::All => &[Part::Projects, Part::Member],
            Tab::Here => &[Part::Here],
        }
    }
}

/// A line of the list.
enum Row {
    /// Heading of those with a clone.
    Cloned,
    /// Heading of those without, which opens and closes them.
    NotCloned {
        count: usize,
        open: bool,
    },
    Review(ReviewSummary),
}

/// What the user can move to in the list.
#[derive(Clone, PartialEq)]
enum Spot {
    Review(Target),
    NotCloned,
}

impl Row {
    fn spot(&self) -> Option<Spot> {
        match self {
            Row::Cloned => None,
            Row::NotCloned { .. } => Some(Spot::NotCloned),
            Row::Review(r) => Some(Spot::Review(r.target.clone())),
        }
    }
    fn height(&self) -> Pixels {
        if matches!(self, Row::Review(_)) {
            ROW_HEIGHT
        } else {
            HEADING_HEIGHT
        }
    }
}

/// Shows a review in a window of its own, and then closes this one.
pub type OpenReview = Rc<dyn Fn(Target, Arc<dyn Forge>, PathBuf, &mut Window, &mut App)>;

pub struct ReviewPicker {
    source: Arc<dyn ReviewSource>,
    cwd: PathBuf,
    open_review: OpenReview,
    input: Entity<InputState>,
    /// What was last typed in it.
    filter: SharedString,
    fetched: Fetched,
    tab: Tab,
    /// Projects the app has made clones of, also if they are not on the user's list.
    own_clones: HashSet<String>,
    settings: Option<Entity<Settings>>,
    /// What the list shows.
    rows: Vec<Row>,
    heights: Rc<Vec<Size<Pixels>>>,
    /// How many reviews match the filter, and how many there are.
    count: (usize, usize),
    /// Whether All shows those without a clone, once the user has said so.
    not_cloned_open: Option<bool>,
    /// What the user moved to, which Enter opens, also once others arrive around it. Until they
    /// move, it is the first review.
    moved_to: Option<Spot>,
    chosen: Option<Chosen>,
    open_error: Option<SharedString>,
    scroll: VirtualListScrollHandle,
    drag: WindowDrag,
    _find_here: Task<()>,
    opening: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl ReviewPicker {
    pub fn new(
        source: Arc<dyn ReviewSource>,
        cwd: PathBuf,
        open_review: OpenReview,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Filter by title, project, number, author or branch, or paste a URL")
        });
        input.update(cx, |i, cx| i.focus(window, cx));
        let subscriptions = vec![
            cx.subscribe_in(
                &input,
                window,
                |p, _, ev: &InputEvent, window, cx| match ev {
                    // Enter says so as well, though it changes nothing.
                    InputEvent::Change if p.input.read(cx).value() != p.filter => {
                        let before = std::mem::replace(&mut p.filter, p.input.read(cx).value());
                        p.filter_changed(cx);
                        // Pasted, it is all there. Typed, it may go on: Enter opens it then.
                        if p.filter.len() > before.len() + 1 && p.chosen.is_none() {
                            p.open_url(window, cx);
                        }
                    }
                    InputEvent::PressEnter { .. } => p.confirm(window, cx),
                    _ => {}
                },
            ),
            cx.on_focus_lost(window, |p, window, cx| {
                if p.settings.is_none() {
                    p.input.update(cx, |i, cx| i.focus(window, cx));
                }
            }),
            cx.observe_global::<Projects>(|p, cx| p.projects_changed(cx)),
            cx.observe_global_in::<crate::settings::Settings>(window, |_, window, cx| {
                sync_theme(window, cx);
                cx.notify();
            }),
            window.observe_window_appearance(sync_theme),
            cx.observe_button_layout_changed(window, |_, _, cx| cx.notify()),
            cx.on_app_quit(|p, _| {
                p.chosen = None;
                async {}
            }),
        ];
        let mut p = Self {
            source,
            cwd,
            open_review,
            input,
            filter: "".into(),
            fetched: Fetched::new(),
            tab: Tab::ForReview,
            own_clones: HashSet::new(),
            settings: None,
            rows: vec![],
            heights: Rc::default(),
            count: (0, 0),
            not_cloned_open: None,
            moved_to: None,
            chosen: None,
            open_error: None,
            scroll: VirtualListScrollHandle::new(),
            drag: WindowDrag::default(),
            _find_here: Task::ready(()),
            opening: None,
            _subscriptions: subscriptions,
        };
        p._find_here = p.find_here(cx);
        // Those known from the last time needn't wait: `glab` can take long to say where the user
        // is signed in, as it checks every host in turn.
        for (kind, host) in Store::load().services {
            p.ask(kind, host, cx);
        }
        p.find_services(cx);
        projects::rescan(cx);
        p
    }

    /// The tabs of the switch: that of this clone's project only inside one.
    fn tabs(&self) -> Vec<Tab> {
        Tab::ALL
            .into_iter()
            .filter(|&t| t != Tab::Here || self.fetched.offers_here)
            .collect()
    }

    fn show_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        if self.tab == tab
            || self.fetched.locating
            || matches!(self.chosen, Some(Chosen::Opening(_) | Chosen::Cloning(..)))
            || !self.tabs().contains(&tab)
        {
            return;
        }
        self.tab = tab;
        self.ask_rest(cx);
        self.filter_changed(cx);
    }

    /// Whether a review's project is on the user's list, or that of the clone `bs` runs in.
    fn is_on_list(&self, target: &Target, cx: &App) -> bool {
        self.fetched.is_here(target) || projects::get(cx).contains(target)
    }

    /// Whether there is a clone to open a review with. Without one, it asks whether to make one.
    fn opens_without_asking(&self, target: &Target, cx: &App) -> bool {
        self.is_on_list(target, cx)
            || projects::get(cx).is_removed(target)
            || self.own_clones.contains(&target.project_key())
    }

    /// Whether to say so on its row. In All, its heading does.
    fn lacks_clone(&self, target: &Target, cx: &App) -> bool {
        self.tab != Tab::All && !self.opens_without_asking(target, cx)
    }

    /// List what matches the filter: this clone's project first, then the newest. In All, those
    /// with a clone come before the others.
    fn update_rows(&mut self, cx: &mut Context<Self>) {
        let query = self.input.read(cx).value().trim().to_string();
        // Words in any order, each in one piece: a fuzzy match of short titles finds too much.
        let pattern = Pattern::new(
            &query,
            CaseMatching::Ignore,
            Normalization::Smart,
            AtomKind::Substring,
        );
        let mut matcher = Matcher::new(Config::DEFAULT);
        let mut buf = vec![];
        let all = self.tab == Tab::All;
        let projects = projects::get(cx);
        // The projects with a clone are usually among those the user is a member of.
        let mut seen = HashSet::new();
        let reviews: Vec<&ReviewSummary> = self
            .fetched
            .shown(self.tab)
            .flat_map(|(_, _, r)| &r.answer.reviews)
            .filter(|r| !(all && projects.is_removed(&r.target)) && seen.insert(&r.target))
            .collect();
        let total = reviews.len();
        let mut found: Vec<ReviewSummary> = reviews
            .into_iter()
            .filter(|r| {
                let text = format!(
                    "{} {}{} {} {} {} {}",
                    r.title,
                    r.target.project,
                    r.target.label(),
                    self.fetched.host_note(&r.target).unwrap_or_default(),
                    r.author,
                    r.source_branch,
                    r.target_branch
                );
                pattern
                    .score(Utf32Str::new(&text, &mut buf), &mut matcher)
                    .is_some()
            })
            .cloned()
            .collect();
        found.sort_by_key(|r| {
            (
                !self.fetched.is_here(&r.target),
                std::cmp::Reverse(r.created_at),
            )
        });
        self.count = (found.len(), total);
        self.rows = if all {
            let (cloned, others): (Vec<_>, Vec<_>) = found
                .into_iter()
                .partition(|r| self.is_on_list(&r.target, cx));
            // Closed, they would hide that the filter found something, or that there is anything.
            let nothing_cloned = cloned.is_empty()
                && !self
                    .fetched
                    .shown(self.tab)
                    .any(|(_, part, r)| part == Part::Projects && r.asking.is_some());
            let open = !query.is_empty() || self.not_cloned_open.unwrap_or(nothing_cloned);
            let heading = (!cloned.is_empty()).then_some(Row::Cloned);
            let not_cloned = (!others.is_empty()).then_some(Row::NotCloned {
                count: others.len(),
                open,
            });
            let others = if open { others } else { vec![] };
            heading
                .into_iter()
                .chain(cloned.into_iter().map(Row::Review))
                .chain(not_cloned)
                .chain(others.into_iter().map(Row::Review))
                .collect()
        } else {
            found.into_iter().map(Row::Review).collect()
        };
        self.heights = Rc::new(self.rows.iter().map(|r| size(px(0.), r.height())).collect());
        self.show_selected();
        cx.notify();
    }

    fn toggle_not_cloned(&mut self, cx: &mut Context<Self>) {
        let open = self
            .rows
            .iter()
            .any(|r| matches!(r, Row::NotCloned { open: true, .. }));
        self.not_cloned_open = Some(!open);
        self.moved_to = Some(Spot::NotCloned);
        self.update_rows(cx);
        if let (false, Some(ix)) = (open, self.selected_row()) {
            // It is often the last line: bring some of what it opened into view.
            self.scroll
                .scroll_to_item((ix + 5).min(self.rows.len() - 1), ScrollStrategy::Nearest);
        }
    }

    fn filter_changed(&mut self, cx: &mut Context<Self>) {
        if matches!(self.chosen, Some(Chosen::AskToClone(..))) {
            self.chosen = None;
        }
        self.moved_to = None;
        self.update_rows(cx);
    }

    fn selected_row(&self) -> Option<usize> {
        let find = |spot: &Spot| {
            self.rows
                .iter()
                .position(|r| r.spot().as_ref() == Some(spot))
        };
        let first = || {
            self.rows
                .iter()
                .position(|r| matches!(r, Row::Review(_)))
                .or_else(|| find(&Spot::NotCloned))
        };
        self.moved_to.as_ref().and_then(find).or_else(first)
    }

    fn show_selected(&self) {
        if let Some(ix) = self.selected_row() {
            // With the heading above the first one.
            let ix = if ix == 1 && matches!(self.rows[0], Row::Cloned) {
                0
            } else {
                ix
            };
            self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        }
    }

    fn move_selection(&mut self, d: isize, cx: &mut Context<Self>) {
        let (Some(row), None) = (self.selected_row(), &self.chosen) else {
            return;
        };
        let spots: Vec<usize> = (0..self.rows.len())
            .filter(|&ix| self.rows[ix].spot().is_some())
            .collect();
        let Some(at) = spots.iter().position(|&ix| ix == row) else {
            return;
        };
        self.moved_to = self.rows[spots[at.saturating_add_signed(d).min(spots.len() - 1)]].spot();
        self.show_selected();
        cx.notify();
    }

    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.chosen {
            Some(Chosen::Opening(_) | Chosen::Cloning(..)) => {}
            Some(Chosen::AskToClone(..)) => self.clone_and_open(window, cx),
            None => {
                if self.open_url(window, cx) {
                    return;
                }
                match self.selected_row().and_then(|ix| self.rows[ix].spot()) {
                    Some(Spot::Review(target)) => self.choose(target, window, cx),
                    Some(Spot::NotCloned) => self.toggle_not_cloned(cx),
                    None => {}
                }
            }
        }
    }

    /// The review whose URL is in the filter.
    fn url_target(&self) -> Option<Target> {
        cli::parse_url(self.filter.trim()).ok()
    }

    /// Open the review whose URL is in the filter, and return whether there is one.
    fn open_url(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let target = self.url_target();
        let is_url = target.is_some();
        if let Some(target) = target {
            self.choose(target, window, cx);
        }
        is_url
    }

    fn open_settings(&mut self, section: Section, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.is_none() {
            let this = cx.entity().downgrade();
            let close = Rc::new(move |window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |p, cx| p.close_settings(window, cx));
            });
            let (source, cwd) = (self.source.clone(), self.cwd.clone());
            self.settings =
                Some(cx.new(|cx| Settings::new(close, section, source, cwd, &[], window, cx)));
            cx.notify();
        }
    }

    fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(settings) = self.settings.take() {
            settings.update(cx, |s, cx| s.finish(cx));
        }
        self.input.update(cx, |i, cx| i.focus(window, cx));
        cx.notify();
    }

    fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.is_some() {
            self.close_settings(window, cx);
        } else if matches!(
            self.chosen,
            Some(Chosen::AskToClone(..) | Chosen::Cloning(..))
        ) {
            self.opening = None;
            self.chosen = None;
            cx.notify();
        } else if self.chosen.is_none() && !self.filter.is_empty() {
            self.filter = "".into();
            self.input.update(cx, |i, cx| i.set_value("", window, cx));
            self.filter_changed(cx);
        } else {
            window.remove_window();
        }
    }
}
