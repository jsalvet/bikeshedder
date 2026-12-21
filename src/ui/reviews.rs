//! The window `bs` opens without arguments: the reviews waiting for the user, their own, all in
//! their projects or, inside a clone, those of its project, to pick one. Those in the projects
//! of the settings, which have a clone, come before the others.

use super::app::modal_layer;
use super::badge::Badge;
use super::settings::projects::choose_folder;
use super::settings::{Section, Settings};
use super::window_controls::{
    Side, TRAFFIC_LIGHTS_INSET, WindowDrag, in_title_bar, window_controls,
};
use super::*;
use crate::cli::{self, ForgeKind, Target, same_host};
use crate::forge::Forge;
use crate::forge::listing::{Answer, List, Listed, Problem, Renamed, Services, program};
use crate::projects::{self, Projects};
use crate::store::Store;
use crate::{config, git, instance, session, util};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::ButtonVariants as _;
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::spinner::Spinner;
use gpui_component::{
    Disableable as _, Sizable as _, VirtualListScrollHandle, h_flex, v_flex, v_virtual_list,
};
use nucleo_matcher::pattern::{AtomKind, CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use std::collections::{BTreeSet, HashSet};
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];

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
    fn lists(self) -> &'static [List] {
        match self {
            Tab::ForReview => &[List::ForReview],
            Tab::Mine => &[List::Mine],
            Tab::All => &[List::Projects, List::Member],
            Tab::Here => &[List::Here],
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
    Review(Listed),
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

/// A host the user is signed in to, and its reviews in each `List`.
struct Service {
    kind: ForgeKind,
    host: String,
    lists: [Reviews; List::COUNT],
    names: Names,
}

/// What one service calls the user's projects by now.
#[derive(Default)]
struct Names {
    /// Those it was asked for.
    of: Vec<String>,
    /// Those with another name. Their reviews go by the one that the clone has: that is what its
    /// remote, and `bs` with a number, go by.
    renamed: Vec<Renamed>,
    asking: Option<Task<()>>,
}

/// One service's share of a list.
#[derive(Default)]
struct Reviews {
    answer: Answer,
    problem: Option<Problem>,
    /// The request under way.
    asking: Option<Task<()>>,
    /// Whether it was asked since the last refresh.
    asked: bool,
}

/// What became of the review the user chose.
enum Chosen {
    Opening(SharedString),
    /// Its project is being cloned, which can take minutes.
    Cloning(Target, #[allow(dead_code)] StopClone),
    /// There is no local clone that the app knows of: whether to make one. With what was wrong
    /// with the one the user chose instead.
    AskToClone(Target, Arc<dyn Forge>, Option<SharedString>),
}

/// Stops a clone under way when dropped: the user went back to the list or closed the window. Waits
/// a moment for it, so that it can still clean up if the app quits now.
struct StopClone {
    stop: Arc<AtomicBool>,
    /// Closes once the clone is over.
    over: mpsc::Receiver<()>,
}

impl Drop for StopClone {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.over.recv_timeout(Duration::from_millis(300));
    }
}

/// Shows a review in a window of its own, and then closes this one.
pub type OpenReview = Rc<dyn Fn(Target, Arc<dyn Forge>, PathBuf, &mut Window, &mut App)>;

pub struct ReviewPicker {
    platform: Arc<dyn Services>,
    cwd: PathBuf,
    open_review: OpenReview,
    input: Entity<InputState>,
    /// What was last typed in it.
    filter: SharedString,
    services: Vec<Service>,
    tab: Tab,
    /// Finding out where the user is signed in.
    finding: Vec<(ForgeKind, Task<()>)>,
    /// Why a kind of service can't be asked at all.
    unusable: Vec<(ForgeKind, Problem)>,
    /// Host and project of the remotes of the clone that `bs` runs in.
    here: Vec<(String, String)>,
    /// Finding those out. Nothing is asked before, as it decides which list to start with.
    locating: bool,
    /// Whether to offer their list: not if they are on none of the services.
    offers_here: bool,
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
    _here: Task<()>,
    opening: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl ReviewPicker {
    pub fn new(
        platform: Arc<dyn Services>,
        cwd: PathBuf,
        open_review: OpenReview,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Filter by title, project, number or author…")
        });
        input.update(cx, |i, cx| i.focus(window, cx));
        let subscriptions = vec![
            cx.subscribe_in(
                &input,
                window,
                |p, _, ev: &InputEvent, window, cx| match ev {
                    // Enter says so as well, though it changes nothing.
                    InputEvent::Change if p.input.read(cx).value() != p.filter => {
                        p.filter = p.input.read(cx).value();
                        p.filter_changed(cx)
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
        let dir = cwd.clone();
        let here = cx.spawn(async move |this, cx| {
            let here = cx
                .background_executor()
                .spawn(async move {
                    let mut remotes = git::repo_root(&dir)
                        .map(|root| git::remotes(&root))
                        .unwrap_or_default();
                    // A fork's reviews are in the project it was forked from, which names the tab.
                    remotes.sort_by_key(|(name, _)| name != "upstream");
                    remotes
                        .iter()
                        .filter_map(|(_, url)| cli::parse_remote(url))
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update(cx, |p, cx| {
                p.locating = false;
                p.offers_here = !here.is_empty();
                p.here = here;
                if p.offers_here {
                    p.tab = Tab::Here;
                }
                p.check_here();
                p.ask_rest(cx);
                p.update_rows(cx);
            });
        });
        let mut p = Self {
            platform,
            cwd,
            open_review,
            input,
            filter: "".into(),
            services: vec![],
            tab: Tab::ForReview,
            finding: vec![],
            unusable: vec![],
            here: vec![],
            locating: true,
            offers_here: false,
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
            _here: here,
            opening: None,
            _subscriptions: subscriptions,
        };
        // Those known from the last time needn't wait: `glab` can take long to say where the user
        // is signed in, as it checks every host in turn.
        for (kind, host) in Store::load().services {
            p.ask(kind, host, cx);
        }
        p.find_services(cx);
        projects::rescan(cx);
        p
    }

    // ---------------------------------------------------------------- listing

    fn find_services(&mut self, cx: &mut Context<Self>) {
        self.finding = KINDS
            .into_iter()
            .map(|kind| {
                let platform = self.platform.clone();
                let task = cx.spawn(async move |this, cx| {
                    let hosts = cx
                        .background_executor()
                        .spawn(async move { platform.hosts(kind) })
                        .await;
                    let _ = this.update(cx, |p, cx| p.found_services(kind, hosts, cx));
                });
                (kind, task)
            })
            .collect();
    }

    fn found_services(
        &mut self,
        kind: ForgeKind,
        hosts: Result<Vec<String>, Problem>,
        cx: &mut Context<Self>,
    ) {
        self.finding.retain(|(k, _)| *k != kind);
        self.unusable.retain(|(k, _)| *k != kind);
        let hosts = match hosts {
            Ok(hosts) => hosts,
            // That says nothing about those known from the last time.
            Err(Problem::Unreachable) => {
                self.unusable.push((kind, Problem::Unreachable));
                self.check_here();
                self.ask_rest(cx);
                self.update_rows(cx);
                return;
            }
            Err(problem) => {
                self.unusable.push((kind, problem));
                vec![]
            }
        };
        if hosts.is_empty() && !self.unusable.iter().any(|(k, _)| *k == kind) {
            self.unusable.push((kind, Problem::SignedOut));
        }
        self.services
            .retain(|s| s.kind != kind || hosts.contains(&s.host));
        for host in &hosts {
            if !self
                .services
                .iter()
                .any(|s| s.kind == kind && s.host == *host)
            {
                self.ask(kind, host.clone(), cx);
            }
        }
        cx.background_executor()
            .spawn(async move {
                let found: Vec<_> = hosts.into_iter().map(|h| (kind, h)).collect();
                let known = Store::load().services;
                if known.iter().filter(|(k, _)| *k == kind).ne(&found) {
                    Store::update(|s| {
                        s.services.retain(|(k, _)| *k != kind);
                        s.services.extend(found);
                    });
                }
            })
            .detach();
        self.check_here();
        self.ask_rest(cx);
        self.update_rows(cx);
    }

    /// Once all services are known, offer the list of this clone's project only if one has it.
    fn check_here(&mut self) {
        if self.locating || !self.finding.is_empty() {
            return;
        }
        self.offers_here = self
            .services
            .iter()
            .any(|s| !self.here_on(&s.host).is_empty());
        if !self.offers_here && self.tab == Tab::Here {
            self.tab = Tab::ForReview;
        }
    }

    /// Ask a service for what the tab shows. What it answered before shows until then.
    fn ask(&mut self, kind: ForgeKind, host: String, cx: &mut Context<Self>) {
        let ix = self
            .services
            .iter()
            .position(|s| s.kind == kind && s.host == host)
            .unwrap_or_else(|| {
                self.services.push(Service {
                    kind,
                    host: host.clone(),
                    lists: Default::default(),
                    names: Default::default(),
                });
                self.services.len() - 1
            });
        if self.locating {
            return;
        }
        self.ask_names(ix, cx);
        for &list in self.tab.lists() {
            if self.services[ix].lists[list as usize].asked {
                continue;
            }
            let projects = match list {
                List::Projects => self.projects_on(&host, cx),
                List::Here => self.here_on(&host),
                _ => vec![],
            };
            let reviews = &mut self.services[ix].lists[list as usize];
            reviews.asked = true;
            if matches!(list, List::Projects | List::Here) && projects.is_empty() {
                *reviews = Reviews {
                    asked: true,
                    ..Default::default()
                };
                continue;
            }
            let (platform, h) = (self.platform.clone(), host.clone());
            reviews.asking = Some(cx.spawn(async move |this, cx| {
                let host = h.clone();
                let (answer, own_clones) = cx
                    .background_executor()
                    .spawn(async move {
                        let answer = platform.list(list, kind, &host, &projects);
                        let found: HashSet<String> = answer
                            .iter()
                            .flat_map(|a| &a.reviews)
                            .filter(|r| session::own_clone(&r.target).is_some())
                            .map(|r| r.target.project_key())
                            .collect();
                        (answer, found)
                    })
                    .await;
                let _ = this.update(cx, |p, cx| {
                    let Some(service) = p
                        .services
                        .iter_mut()
                        .find(|s| s.kind == kind && s.host == h)
                    else {
                        return;
                    };
                    let reviews = &mut service.lists[list as usize];
                    reviews.asking = None;
                    p.own_clones.extend(own_clones);
                    match answer {
                        Ok(answer) => (reviews.answer, reviews.problem) = (answer, None),
                        Err(problem) => reviews.problem = Some(problem),
                    }
                    p.use_clones_names();
                    p.update_rows(cx);
                });
            }));
        }
    }

    /// Ask a service which of the user's projects have another name than their clones say.
    fn ask_names(&mut self, ix: usize, cx: &mut Context<Self>) {
        let (kind, host) = (self.services[ix].kind, self.services[ix].host.clone());
        let mut projects = self.projects_on(&host, cx);
        // Those taken off the list still open with the clone they had.
        for key in projects::get(cx).removed.keys() {
            if let Some((name, project)) = key.split_once('/')
                && same_host(name, &host)
            {
                projects.push(project.into());
            }
        }
        let names = &mut self.services[ix].names;
        if names.of == projects {
            return;
        }
        names.of = projects.clone();
        let platform = self.platform.clone();
        names.asking = Some(cx.spawn(async move |this, cx| {
            let h = host.clone();
            let renamed = cx
                .background_executor()
                .spawn(async move {
                    let mut renamed = platform.renamed(kind, &h, &projects);
                    // With a clone under the new name as well, that is the one to use.
                    renamed.retain(|r| !projects.iter().any(|p| p.eq_ignore_ascii_case(&r.new)));
                    renamed
                })
                .await;
            let _ = this.update(cx, |p, cx| {
                let mut services = p.services.iter_mut();
                if let Some(s) = services.find(|s| s.kind == kind && s.host == host) {
                    s.names.renamed = renamed;
                    s.names.asking = None;
                    p.use_clones_names();
                    p.update_rows(cx);
                }
            });
        }));
    }

    /// Call the projects that were renamed what their clones do.
    fn use_clones_names(&mut self) {
        for Service {
            kind,
            host,
            lists,
            names,
        } in &mut self.services
        {
            let rename = |target: &mut Target| {
                let is_it = |r: &&Renamed| r.new.eq_ignore_ascii_case(&target.project);
                if target.kind == *kind
                    && target.host == *host
                    && let Some(r) = names.renamed.iter().find(is_it)
                {
                    target.project = r.old.clone();
                }
            };
            for review in lists.iter_mut().flat_map(|l| &mut l.answer.reviews) {
                rename(&mut review.target);
            }
            if let Some(Spot::Review(target)) = &mut self.moved_to {
                rename(target);
            }
        }
    }

    /// Ask the services for what they weren't asked yet of what the tab shows.
    fn ask_rest(&mut self, cx: &mut Context<Self>) {
        let services: Vec<_> = self
            .services
            .iter()
            .map(|s| (s.kind, s.host.clone()))
            .collect();
        for (kind, host) in services {
            self.ask(kind, host, cx);
        }
    }

    /// The user's projects on a host, and that of the clone they are in.
    fn projects_on(&self, host: &str, cx: &App) -> Vec<String> {
        let here = self
            .here
            .iter()
            .map(|(name, project)| (name.as_str(), project.as_str()));
        let mut projects: Vec<String> = vec![];
        for (_, project) in projects::get(cx)
            .names()
            .chain(here)
            .filter(|(name, _)| same_host(name, host))
        {
            if !projects.iter().any(|p| p.eq_ignore_ascii_case(project)) {
                projects.push(project.to_string());
            }
        }
        projects
    }

    /// The projects of the clone `bs` runs in that are on a host.
    fn here_on(&self, host: &str) -> Vec<String> {
        let mut projects: Vec<String> = vec![];
        for (_, project) in self.here.iter().filter(|(h, _)| same_host(h, host)) {
            if !projects.iter().any(|p| p.eq_ignore_ascii_case(project)) {
                projects.push(project.clone());
            }
        }
        projects
    }

    /// The tabs of the switch: that of this clone's project only inside one.
    fn tabs(&self) -> Vec<Tab> {
        Tab::ALL
            .into_iter()
            .filter(|&t| t != Tab::Here || self.offers_here)
            .collect()
    }

    fn projects_changed(&mut self, cx: &mut Context<Self>) {
        for service in &mut self.services {
            service.lists[List::Projects as usize].asked = false;
        }
        if self.tab == Tab::All {
            self.ask_rest(cx);
        }
        if !self.locating {
            (0..self.services.len()).for_each(|ix| self.ask_names(ix, cx));
        }
        self.update_rows(cx);
    }

    /// Whether a review's project is one of those with a clone.
    fn is_cloned(&self, target: &Target, cx: &App) -> bool {
        self.is_here(target) || projects::get(cx).contains(target)
    }

    /// Whether a review opens without asking for a clone first.
    fn has_clone(&self, target: &Target, cx: &App) -> bool {
        self.is_cloned(target, cx)
            || projects::get(cx).is_removed(target)
            || self.own_clones.contains(&target.project_key())
    }

    /// Whether to say so on its row. In All, its heading does.
    fn lacks_clone(&self, target: &Target, cx: &App) -> bool {
        self.tab != Tab::All && !self.has_clone(target, cx)
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        // The other lists once they show.
        for reviews in self.services.iter_mut().flat_map(|s| &mut s.lists) {
            reviews.asked = false;
        }
        for service in &mut self.services {
            service.names.of.clear();
        }
        self.ask_rest(cx);
        self.find_services(cx);
        projects::rescan(cx);
        cx.notify();
    }

    fn show_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        if self.tab == tab
            || self.locating
            || matches!(self.chosen, Some(Chosen::Opening(_) | Chosen::Cloning(..)))
            || !self.tabs().contains(&tab)
        {
            return;
        }
        self.tab = tab;
        self.ask_rest(cx);
        self.filter_changed(cx);
    }

    /// What the tab shows of each service.
    fn shown(&self) -> impl Iterator<Item = (&Service, List, &Reviews)> {
        self.services.iter().flat_map(|s| {
            self.tab
                .lists()
                .iter()
                .map(move |&list| (s, list, &s.lists[list as usize]))
        })
    }

    /// What is still missing from the list, or `None` if nothing is.
    fn waiting_for(&self) -> Option<String> {
        let mut hosts: Vec<&str> = self
            .shown()
            .filter(|(_, _, r)| self.locating || r.asking.is_some())
            .map(|(s, ..)| s.host.as_str())
            .collect();
        hosts.dedup();
        if !hosts.is_empty() {
            return Some(format!("Asking {}…", hosts.join(", ")));
        }
        // With a login known from the last time, another new one is too unlikely to mention.
        let clis: Vec<&str> = self
            .finding
            .iter()
            .map(|(k, _)| *k)
            .filter(|k| !self.services.iter().any(|s| s.kind == *k))
            .map(program)
            .collect();
        (!clis.is_empty()).then(|| format!("Checking your {} login…", clis.join(" and ")))
    }

    /// The host of a review, if its row has to say it: with several services of a kind, the same
    /// project and number can be on each.
    fn host_note<'a>(&self, target: &'a Target) -> Option<&'a str> {
        let same_kind = self.services.iter().filter(|s| s.kind == target.kind);
        (same_kind.count() > 1).then_some(target.host.as_str())
    }

    /// The project of the clone `bs` runs in, or of what it was forked from.
    fn here_name(&self) -> &str {
        self.here
            .first()
            .map_or("", |(_, project)| project.as_str())
    }

    fn is_here(&self, t: &Target) -> bool {
        self.here
            .iter()
            .any(|(host, project)| t.is_in(host, project))
    }

    /// Whether the clone `bs` runs in comes from a service of this kind that isn't asked.
    fn needed_here(&self, kind: ForgeKind) -> bool {
        // A name without a dot is an alias from the SSH configuration, which says nothing.
        self.here.iter().any(|(host, _)| {
            host.contains('.')
                && cli::kind_for_host(host) == kind
                && !self.services.iter().any(|s| same_host(&s.host, host))
        })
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
        let reviews: Vec<&Listed> = self
            .shown()
            .flat_map(|(_, _, r)| &r.answer.reviews)
            .filter(|r| !(all && projects.is_removed(&r.target)) && seen.insert(&r.target))
            .collect();
        let total = reviews.len();
        let mut found: Vec<Listed> = reviews
            .into_iter()
            .filter(|r| {
                let text = format!(
                    "{} {}{} {} {}",
                    r.title,
                    r.target.project,
                    r.target.label(),
                    self.host_note(&r.target).unwrap_or_default(),
                    r.author
                );
                pattern
                    .score(Utf32Str::new(&text, &mut buf), &mut matcher)
                    .is_some()
            })
            .cloned()
            .collect();
        found.sort_by_key(|r| (!self.is_here(&r.target), std::cmp::Reverse(r.created_at)));
        self.count = (found.len(), total);
        self.rows = if all {
            let (cloned, others): (Vec<_>, Vec<_>) = found
                .into_iter()
                .partition(|r| self.is_cloned(&r.target, cx));
            // Closed, they would hide that the filter found something, or that there is anything.
            let nothing_cloned = cloned.is_empty()
                && !self
                    .shown()
                    .any(|(_, list, r)| list == List::Projects && r.asking.is_some());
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

    // ---------------------------------------------------------------- opening

    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.chosen {
            Some(Chosen::Opening(_) | Chosen::Cloning(..)) => {}
            Some(Chosen::AskToClone(..)) => self.clone_and_open(window, cx),
            None => match self.selected_row().and_then(|ix| self.rows[ix].spot()) {
                Some(Spot::Review(target)) => self.choose(target, window, cx),
                Some(Spot::NotCloned) => self.toggle_not_cloned(cx),
                None => {}
            },
        }
    }

    /// Open a review as `bs <url>` does, or come to its window if it is open.
    fn choose(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        self.moved_to = Some(Spot::Review(target.clone()));
        self.open_error = None;
        self.chosen = Some(Chosen::Opening(
            format!("Opening {}{}…", target.project, target.label()).into(),
        ));
        let forge = self.platform.connect(&target);
        let cwd = self.cwd.clone();
        self.opening = Some(cx.spawn_in(window, async move |this, cx| {
            let t = target.clone();
            let (focused, clone) = cx
                .background_executor()
                .spawn(async move {
                    let focused = instance::focus(&instance::address(&t.key()));
                    (
                        focused,
                        if focused {
                            None
                        } else {
                            session::find_clone(&t, &cwd)
                        },
                    )
                })
                .await;
            let _ = this.update_in(cx, |p, window, cx| match clone {
                _ if focused => window.remove_window(),
                Some(clone) => p.open(target, forge, clone, false, window, cx),
                None => {
                    p.chosen = Some(Chosen::AskToClone(target, forge, None));
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    /// Open a review's window, unless it was `focused` because it is open.
    fn open(
        &mut self,
        target: Target,
        forge: Arc<dyn Forge>,
        clone: PathBuf,
        focused: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if focused {
            window.remove_window();
        } else {
            (self.open_review.clone())(target, forge, clone, window, cx);
        }
    }

    fn clone_and_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Chosen::AskToClone(target, forge, _)) = self.chosen.take() else {
            return;
        };
        let (stop, (running, over)) = (Arc::new(AtomicBool::new(false)), mpsc::channel());
        let stops = StopClone {
            stop: stop.clone(),
            over,
        };
        self.chosen = Some(Chosen::Cloning(target.clone(), stops));
        self.opening = Some(cx.spawn_in(window, async move |this, cx| {
            let (t, f) = (target.clone(), forge.clone());
            let clone = cx
                .background_executor()
                .spawn(async move {
                    let _running: mpsc::Sender<()> = running;
                    let clone = session::clone_project(&t, f.as_ref(), &stop)?;
                    anyhow::Ok((clone, opened_since(&t)))
                })
                .await;
            let _ = this.update_in(cx, |p, window, cx| match clone {
                Ok((clone, focused)) => p.open(target, forge, clone, focused, window, cx),
                Err(e) => p.open_failed(format!("Could not clone {}: {e:#}", target.project), cx),
            });
        }));
        cx.notify();
    }

    /// Open the review with a clone that the user has somewhere else.
    fn choose_clone(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Chosen::AskToClone(target, forge, _)) = &self.chosen else {
            return;
        };
        let (target, forge) = (target.clone(), forge.clone());
        let platform = self.platform.clone();
        let folder = choose_folder("Choose", cx);
        self.opening = Some(cx.spawn_in(window, async move |this, cx| {
            let folder = folder.await;
            let Some(folder) = folder.transpose() else {
                return;
            };
            let (t, f) = (target.clone(), forge.clone());
            let clone = cx
                .background_executor()
                .spawn(async move {
                    let (t, f, clone) = add_clone_for(t, f, &folder?, platform.as_ref())?;
                    let focused = opened_since(&t);
                    anyhow::Ok((t, f, clone, focused))
                })
                .await;
            let _ = this.update_in(cx, |p, window, cx| {
                // Unless they went back to the list meanwhile.
                if !matches!(p.chosen, Some(Chosen::AskToClone(..))) {
                    return;
                }
                match clone {
                    Ok((target, forge, clone, focused)) => {
                        p.chosen = Some(Chosen::Opening(
                            format!("Opening {}{}…", target.project, target.label()).into(),
                        ));
                        p.open(target, forge, clone, focused, window, cx)
                    }
                    Err(e) => {
                        p.chosen = Some(Chosen::AskToClone(
                            target,
                            forge,
                            Some(format!("{e:#}.").into()),
                        ))
                    }
                }
                cx.notify();
            });
        }));
    }

    fn add_projects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings(Section::Projects, window, cx);
        if let Some(settings) = &self.settings {
            settings.update(cx, |s, cx| s.add_projects(cx));
        }
    }

    fn open_settings(&mut self, section: Section, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.is_none() {
            let this = cx.entity().downgrade();
            let close = Rc::new(move |window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |p, cx| p.close_settings(window, cx));
            });
            let (platform, cwd) = (self.platform.clone(), self.cwd.clone());
            self.settings =
                Some(cx.new(|cx| Settings::new(close, section, platform, cwd, &[], window, cx)));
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

    /// Back to the list, saying why the review didn't open.
    pub fn open_failed(&mut self, error: String, cx: &mut Context<Self>) {
        self.chosen = None;
        self.open_error = Some(error.into());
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

    // ---------------------------------------------------------------- what it says

    /// What the list shows, line by line.
    pub fn lines(&self, cx: &App) -> Vec<String> {
        let notes = |r: &Listed| {
            let host = self.host_note(&r.target).map(|host| format!(" ({host})"));
            let notes = [
                (r.draft, " (draft)"),
                (self.lacks_clone(&r.target, cx), " (not cloned)"),
            ]
            .into_iter()
            .filter_map(|(is, note)| is.then_some(note))
            .collect::<String>();
            host.unwrap_or_default() + &notes
        };
        let line = |row: &Row| match row {
            Row::Cloned => "On this computer".into(),
            Row::NotCloned { count, open } => format!(
                "Not cloned: {count}{}",
                if *open { "" } else { " (closed)" }
            ),
            Row::Review(r) => format!(
                "{}{} {}{}",
                r.target.project,
                r.target.label(),
                r.title,
                notes(r)
            ),
        };
        self.rows.iter().map(line).collect()
    }

    pub fn selected(&self) -> Option<&Target> {
        match &self.rows[self.selected_row()?] {
            Row::Review(r) => Some(&r.target),
            _ => None,
        }
    }

    /// What stands in for the list while it is empty: a heading and, below it, more about it.
    pub fn placeholder(&self) -> Option<(SharedString, SharedString)> {
        if !self.rows.is_empty() {
            return None;
        }
        if self.count.1 > 0 {
            return Some(("No reviews match".into(), "".into()));
        }
        if let Some(waiting) = self.waiting_for() {
            return Some(("Looking for reviews…".into(), waiting.into()));
        }
        let mut asked: Vec<&str> = self
            .shown()
            .filter(|(s, _, r)| {
                r.problem.is_none() && (self.tab != Tab::Here || !self.here_on(&s.host).is_empty())
            })
            .map(|(s, ..)| s.host.as_str())
            .collect();
        asked.dedup();
        if asked.is_empty() {
            return Some(("Couldn’t look for reviews".into(), "".into()));
        }
        let nothing = match self.tab {
            Tab::ForReview => "Nothing is waiting for your review".into(),
            Tab::Mine => "You have nothing open".into(),
            Tab::All => "Nothing is open in your projects".into(),
            Tab::Here => format!("Nothing is open in {}", self.here_name()),
        };
        Some((nothing.into(), format!("On {}", asked.join(" and ")).into()))
    }

    /// What went wrong or is missing from the list.
    pub fn problems(&self, cx: &App) -> Vec<String> {
        let mut out: Vec<String> = self.open_error.iter().map(|e| e.to_string()).collect();
        for (kind, problem) in &self.unusable {
            // Most people use one kind of service. Not having set up the other is a problem only
            // if nothing else can be asked, or if it has this clone's project.
            let alone = self.services.is_empty() && self.finding.is_empty();
            if !alone && !self.needed_here(*kind) && !matches!(problem, Problem::Other(_)) {
                continue;
            }
            let cli = program(*kind);
            let reviews = match kind {
                ForgeKind::GitHub => "GitHub pull requests",
                ForgeKind::GitLab => "GitLab merge requests",
            };
            out.push(match problem {
                Problem::Unreachable => {
                    format!("{cli} didn’t say where you are signed in. Refresh to ask it again.")
                }
                Problem::NotInstalled => {
                    format!("For {reviews}, install {cli} and sign in with `{cli} auth login`.")
                }
                Problem::Other(e) => format!("{cli}: {e}"),
                _ => format!("For {reviews}, sign in with `{cli} auth login`."),
            });
        }
        if self.tab == Tab::All && self.finding.is_empty() && !self.services.is_empty() {
            let hosts: BTreeSet<&str> = projects::get(cx)
                .names()
                .map(|(host, _)| host)
                .filter(|host| !self.services.iter().any(|s| same_host(&s.host, host)))
                .collect();
            out.extend(hosts.into_iter().map(|host| format!("Some of your projects are on {host}. Sign in there with `{} auth login --hostname {host}`.", program(cli::kind_for_host(host)))));
        }
        for (s, _, reviews) in self.shown() {
            let cli = program(s.kind);
            match &reviews.problem {
                Some(Problem::NotInstalled) => {
                    out.push(format!("{} needs {cli}, which isn’t installed.", s.host))
                }
                Some(Problem::SignedOut) => out.push(format!(
                    "{} refused your login. Sign in again with `{cli} auth login --hostname {}`.",
                    s.host, s.host
                )),
                Some(Problem::Unreachable) => out.push(format!("Can’t reach {}.", s.host)),
                Some(Problem::Other(e)) => out.push(format!("{}: {e}", s.host)),
                None => {}
            }
            if let Some(e) = &reviews.answer.partial {
                out.push(format!("{} left some out: {e}", s.host));
            }
        }
        // All asks each service twice, and often both have the same problem.
        let mut seen = HashSet::new();
        out.retain(|e| seen.insert(e.clone()));
        out
    }

    /// Which services have more than the list does. No problem, and always so for many people.
    pub fn limits(&self) -> Vec<String> {
        self.shown()
            .filter(|(_, _, reviews)| reviews.answer.more)
            .map(|(s, list, _)| {
                format!(
                    "{} has more than these: the list has {}.",
                    s.host,
                    list.limits(s.kind)
                )
            })
            .collect()
    }

    // ---------------------------------------------------------------- rendering

    fn render_row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let p = palette(cx);
        let selected = self.selected_row() == Some(ix);
        let r = match self.rows.get(ix) {
            Some(Row::Review(r)) => r,
            Some(Row::Cloned) => return heading(&p).child("On this computer").into_any_element(),
            Some(Row::NotCloned { count, open }) => {
                return self.render_not_cloned(*count, *open, selected, cx);
            }
            None => return div().into_any_element(),
        };
        let badge = Badge::of("open", r.draft, None);
        let target = r.target.clone();
        let note = if self.lacks_clone(&r.target, cx) {
            " · not cloned"
        } else {
            ""
        };
        // Before the author, as it says which project it is and a long line is cut off.
        let on = self
            .host_note(&r.target)
            .map_or_else(String::new, |host| format!(" · {host}"));
        let by = if r.author.is_empty() {
            String::new()
        } else {
            format!(" · {}", r.author)
        };
        h_flex()
            .id(("review", ix))
            .debug_selector(|| format!("review:{}", r.target.key()))
            .w_full()
            .h(ROW_HEIGHT)
            .px_3()
            .gap_3()
            .rounded_md()
            .cursor_pointer()
            .when(selected, |d| d.bg(p.highlight))
            .when(!selected, |d| d.hover(|s| s.bg(p.hover)))
            .child(icons::icon(badge.icon(), badge.color(&p), px(14.)))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .w_full()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_color(p.fg)
                            .child(r.title.clone()),
                    )
                    .child(
                        div()
                            .w_full()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_size(LABEL_SIZE)
                            .text_color(p.muted)
                            .child(format!(
                                "{}{}{on}{by}{note}",
                                r.target.project,
                                r.target.label()
                            )),
                    ),
            )
            .when(r.draft, |d| d.child(super::app::tag("Draft", p.muted, cx)))
            .child(
                div()
                    .flex_none()
                    .text_size(LABEL_SIZE)
                    .text_color(p.muted)
                    .child(util::human_time_ago(r.created_at)),
            )
            .on_click(cx.listener(move |p, _, window, cx| {
                if p.chosen.is_none() {
                    p.choose(target.clone(), window, cx);
                }
            }))
            .into_any_element()
    }

    fn render_not_cloned(
        &self,
        count: usize,
        open: bool,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = palette(cx);
        let no_folders = projects::get(cx).folders.is_empty();
        heading(&p)
            .id("not-cloned")
            .debug_selector(|| "not-cloned".into())
            .rounded_md()
            .cursor_pointer()
            .when(selected, |d| d.bg(p.highlight))
            .hover(|s| s.text_color(p.fg))
            .child(icons::chevron(open, p.muted))
            .child("Not cloned")
            .child(div().flex_1().text_color(p.subtle).child(count.to_string()))
            // Until they say where their clones are, some of these may be among them.
            .when(no_folders, |d| {
                d.child(
                    inline_button("reviews-add", "Add folder of clones…")
                        .debug_selector(|| "reviews-add".into())
                        .outline()
                        .on_click(cx.listener(|p, _, window, cx| {
                            cx.stop_propagation();
                            p.add_projects(window, cx)
                        })),
                )
            })
            .on_click(cx.listener(|p, _, _, cx| p.toggle_not_cloned(cx)))
            .into_any_element()
    }

    /// The switch between the lists.
    fn render_switch(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let cloning = matches!(self.chosen, Some(Chosen::Cloning(..)));
        let choice = |(ix, tab): (usize, Tab)| {
            let (id, label, tip) = match tab {
                Tab::ForReview => (
                    "list-for-review",
                    "For review",
                    "Waiting for your review".into(),
                ),
                Tab::Mine => ("list-mine", "Mine", "Opened by you".into()),
                Tab::All => ("list-all", "All", "Everything open in your projects".into()),
                Tab::Here => (
                    "list-here",
                    "Repository",
                    format!("Everything open in {}", self.here_name()),
                ),
            };
            let key = if cfg!(target_os = "macos") {
                "⌘"
            } else {
                "Ctrl+"
            };
            switch::Choice {
                id,
                label,
                icon: None,
                enabled: !cloning,
                tip: format!("{tip} ({key}{})", ix + 1).into(),
                on_click: Box::new(cx.listener(move |p, _, _, cx| p.show_tab(tab, cx))),
            }
        };
        let tabs = self.tabs();
        let selected = tabs.iter().position(|&t| t == self.tab).unwrap_or(0);
        let choices = tabs.into_iter().enumerate().map(choice).collect();
        in_title_bar(switch::sliding(
            cx.entity_id(),
            "reviews",
            selected,
            choices,
            cx,
        ))
        // Not a drag of the title bar underneath.
        .on_mouse_down(MouseButton::Left, |_, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
        })
    }

    fn render_list(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .relative()
            .size_full()
            .child(
                v_virtual_list(
                    cx.entity(),
                    "reviews",
                    self.heights.clone(),
                    |p, range: Range<usize>, _, cx| {
                        range.map(|ix| p.render_row(ix, cx)).collect::<Vec<_>>()
                    },
                )
                .track_scroll(&self.scroll)
                .size_full(),
            )
            .vertical_scrollbar(&self.scroll)
            .into_any_element()
    }

    fn render_cloning(&self, target: &Target, cx: &mut Context<Self>) -> AnyElement {
        let p = palette(cx);
        let review = format!("{}{}", target.project, target.label());
        centered()
            .debug_selector(|| "cloning".into())
            .child(Spinner::new().with_size(px(20.)).color(p.muted))
            .child(
                div()
                    .text_size(TITLE_SIZE)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("Cloning {}…", target.project)),
            )
            .child(
                div()
                    .max_w(px(480.))
                    .text_center()
                    .text_color(p.muted)
                    .child(format!(
                        "{review} opens once it’s done, which can take a few minutes."
                    )),
            )
            .child(
                div().pt_2().child(
                    action_button("cloning-cancel", "Cancel")
                        .debug_selector(|| "cloning-cancel".into())
                        .outline()
                        .on_click(cx.listener(|p, _, window, cx| p.dismiss(window, cx))),
                ),
            )
            .into_any_element()
    }

    fn render_question(
        &self,
        target: &Target,
        error: Option<SharedString>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = palette(cx);
        let dest = config::shorten(&session::clone_dest(target));
        centered()
            .child(div().text_size(TITLE_SIZE).font_weight(FontWeight::SEMIBOLD).child(format!("Clone {}?", target.project)))
            .child(
                div()
                    .max_w(px(480.))
                    .text_center()
                    .text_color(p.muted)
                    .child(format!("It isn’t among your projects yet. The clone goes to {dest} and fetches the contents of files as they are needed. If you have one already, choose its folder.")),
            )
            .children(error.map(|e| div().debug_selector(|| "clone-error".into()).max_w(px(480.)).text_center().text_color(p.pending).child(e)))
            .child(
                h_flex()
                    .pt_2()
                    .gap_2()
                    .child(action_button("clone-cancel", "Cancel").debug_selector(|| "clone-cancel".into()).outline().on_click(cx.listener(|p, _, window, cx| p.dismiss(window, cx))))
                    .child(action_button("clone-choose", "Choose folder…").debug_selector(|| "clone-choose".into()).outline().on_click(cx.listener(|p, _, window, cx| p.choose_clone(window, cx))))
                    .child(action_button("clone", "Clone").debug_selector(|| "clone".into()).primary().on_click(cx.listener(|p, _, window, cx| p.clone_and_open(window, cx)))),
            )
            .into_any_element()
    }
}

/// Which of the number keys was pressed with `held`, from 0, for the tabs. That goes by the place of
/// the key, as gpui knows it for the layout in use: on a Czech keyboard, say, those keys type digits
/// only with Shift. The digits themselves count too, such as on a number pad.
fn number_key(
    pressed: &Keystroke,
    held: Modifiers,
    map: impl Fn(Keystroke, bool) -> KeybindingKeystroke,
) -> Option<usize> {
    (0..Tab::ALL.len()).find(|ix| {
        let key = Keystroke {
            modifiers: held,
            key: (ix + 1).to_string(),
            key_char: None,
        };
        [true, false]
            .into_iter()
            .any(|by_place| pressed.should_match(&map(key.clone(), by_place)))
    })
}

/// Whether the review got a window while its clone was made or chosen, which then comes to the
/// front. That can take minutes, and a second window would take the first one's place.
fn opened_since(target: &Target) -> bool {
    instance::focus(&instance::address(&target.key()))
}

/// Use the clone at `folder` or in it for a review. If the project was renamed since it was cloned,
/// the review goes by the name that the clone has. Blocks.
fn add_clone_for(
    target: Target,
    forge: Arc<dyn Forge>,
    folder: &std::path::Path,
    platform: &dyn Services,
) -> anyhow::Result<(Target, Arc<dyn Forge>, PathBuf)> {
    let error = match projects::add_for(&target, folder) {
        Ok(clone) => return Ok((target, forge, clone)),
        Err(e) => e,
    };
    let names = projects::names_at(folder, &target.host);
    let renamed = platform.renamed(target.kind, &target.host, &names);
    let is_it = |r: &Renamed| r.new.eq_ignore_ascii_case(&target.project);
    let Some(renamed) = renamed.into_iter().find(is_it) else {
        return Err(error);
    };
    let target = Target {
        project: renamed.old,
        ..target
    };
    let clone = projects::add_for(&target, folder)?;
    let forge = platform.connect(&target);
    Ok((target, forge, clone))
}

const ROW_HEIGHT: Pixels = px(46.);
const HEADING_HEIGHT: Pixels = px(30.);

fn heading(p: &Palette) -> Div {
    h_flex()
        .w_full()
        .h(HEADING_HEIGHT)
        .px_3()
        .gap_1()
        .text_size(LABEL_SIZE)
        .text_color(p.muted)
}

fn centered() -> Div {
    v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .gap_2()
        .p_4()
}

impl Render for ReviewPicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let (problems, limits) = (self.problems(cx), self.limits());
        let cloning = matches!(self.chosen, Some(Chosen::Cloning(..)));
        let waiting = self.waiting_for();
        let content = match (&self.chosen, self.placeholder()) {
            (Some(Chosen::AskToClone(target, _, error)), _) => {
                self.render_question(target, error.clone(), cx)
            }
            (Some(Chosen::Cloning(target, _)), _) => self.render_cloning(target, cx),
            (_, Some((heading, more))) => centered()
                .debug_selector(|| "reviews-placeholder".into())
                .child(div().font_weight(FontWeight::MEDIUM).child(heading))
                .when(!more.is_empty(), |d| {
                    d.child(
                        div()
                            .max_w(px(480.))
                            .text_center()
                            .text_color(p.muted)
                            .child(more),
                    )
                })
                .into_any_element(),
            _ => self.render_list(cx),
        };
        let (found, all) = self.count;
        let status: SharedString = match (&self.chosen, &waiting, found) {
            (Some(Chosen::Opening(what)), ..) => what.clone(),
            // What became of it is all there is to say.
            (Some(Chosen::Cloning(..)), ..) => "".into(),
            // With an empty list, its place says so.
            (_, Some(waiting), 1..) => waiting.clone().into(),
            (_, _, 0) => "".into(),
            (_, _, n)
                if self
                    .rows
                    .iter()
                    .any(|r| matches!(r, Row::NotCloned { open: false, .. })) =>
            {
                let closed: usize = self
                    .rows
                    .iter()
                    .map(|r| {
                        if let Row::NotCloned { count, .. } = r {
                            *count
                        } else {
                            0
                        }
                    })
                    .sum();
                format!("{} reviews, and {closed} not cloned", n - closed).into()
            }
            (_, _, n) if n < all => format!("{n} of {all} reviews").into(),
            (_, _, 1) => "1 review".into(),
            (_, _, n) => format!("{n} reviews").into(),
        };
        let inset = cfg!(target_os = "macos") && !window.is_fullscreen();
        v_flex()
            .id("review-picker")
            // The shortcuts of a review's window, for those that make sense here too.
            .key_context(CONTEXT)
            .size_full()
            .bg(p.bg)
            .text_color(p.fg)
            .text_size(UI_SIZE)
            .on_action(cx.listener(|p, _: &Dismiss, window, cx| p.dismiss(window, cx)))
            .on_action(|_: &CloseTab, window, _| window.remove_window())
            .on_action(cx.listener(|p, _: &OpenSettings, window, cx| {
                p.open_settings(Section::General, window, cx)
            }))
            .on_action(cx.listener(|p, _: &Refresh, _, cx| p.refresh(cx)))
            .on_key_down(cx.listener(
                |p, ev: &KeyDownEvent, _, cx| match ev.keystroke.key.as_str() {
                    _ if p.settings.is_some() => {}
                    "up" => p.move_selection(-1, cx),
                    "down" => p.move_selection(1, cx),
                    "pageup" => p.move_selection(-8, cx),
                    "pagedown" => p.move_selection(8, cx),
                    _ => {
                        let (held, mapper) = (Modifiers::secondary_key(cx), cx.keyboard_mapper());
                        let ix = number_key(&ev.keystroke, held, |key, by_place| {
                            KeybindingKeystroke::new_with_mapper(key, by_place, mapper.as_ref())
                        });
                        let Some(ix) = ix else { return };
                        if let Some(&tab) = p.tabs().get(ix) {
                            p.show_tab(tab, cx);
                        }
                        cx.stop_propagation();
                    }
                },
            ))
            .child(
                self.drag
                    .area(
                        h_flex()
                            .h(px(44.))
                            .flex_none()
                            .px_4()
                            .when(inset, |d| d.pl(TRAFFIC_LIGHTS_INSET))
                            .gap_3(),
                    )
                    .children(window_controls(Side::Left, window, cx))
                    // Not before its choices are known, so that they don't move.
                    .when(!self.locating, |d| d.child(self.render_switch(cx)))
                    .child(div().flex_1())
                    .children(window_controls(Side::Right, window, cx)),
            )
            .child(
                div()
                    .flex_none()
                    .px_4()
                    .pb_3()
                    // There is no list to filter. It keeps the focus, for Escape.
                    .when(cloning, |d| d.opacity(0.5))
                    .child(Input::new(&self.input).readonly(cloning)),
            )
            .child(div().flex_1().min_h_0().px_2().child(content))
            .when(!problems.is_empty() || !limits.is_empty(), |d| {
                d.child(
                    v_flex()
                        .debug_selector(|| "reviews-problems".into())
                        .flex_none()
                        .px_4()
                        .py_2()
                        .gap_1()
                        .border_t_1()
                        .border_color(p.border)
                        .text_color(p.pending)
                        .children(problems.into_iter().map(|e| div().w_full().child(e)))
                        .children(limits.into_iter().map(|e| {
                            div()
                                .w_full()
                                .text_size(LABEL_SIZE)
                                .text_color(p.muted)
                                .child(e)
                        })),
                )
            })
            .child(
                h_flex()
                    .h(px(36.))
                    .flex_none()
                    .px_4()
                    .border_t_1()
                    .border_color(p.border)
                    .text_size(LABEL_SIZE)
                    .text_color(p.muted)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(status),
                    )
                    .gap_2()
                    .child(
                        inline_button("reviews-projects", "Projects…")
                            .debug_selector(|| "reviews-projects".into())
                            .outline()
                            .on_click(cx.listener(|p, _, window, cx| {
                                p.open_settings(Section::Projects, window, cx)
                            })),
                    )
                    .child(
                        inline_button("reviews-refresh", "Refresh")
                            .debug_selector(|| "reviews-refresh".into())
                            .outline()
                            .tooltip(keys::hint("Look again", &Refresh, cx))
                            .disabled(waiting.is_some())
                            .on_click(cx.listener(|p, _, _, cx| p.refresh(cx))),
                    ),
            )
            .children(self.settings.clone().map(|s| {
                modal_layer(
                    s.into_any_element(),
                    cx.listener(|p, _, window, cx| p.close_settings(window, cx)),
                )
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What gpui makes of a shortcut's key on a Czech keyboard.
    fn czech(mut key: Keystroke, by_place: bool) -> KeybindingKeystroke {
        if by_place && let Some(ix) = ["1", "2", "3", "4"].iter().position(|k| *k == key.key) {
            key.key = ["+", "ě", "š", "č"][ix].into();
        }
        KeybindingKeystroke::from_keystroke(key)
    }

    #[::core::prelude::v1::test]
    fn number_keys_go_by_their_place() {
        let held = Modifiers::command();
        let press = |key: &str, modifiers| Keystroke {
            modifiers,
            key: key.into(),
            key_char: None,
        };
        for (ix, key) in ["+", "ě", "š", "č"].into_iter().enumerate() {
            let digit = (ix + 1).to_string();
            assert_eq!(number_key(&press(key, held), held, czech), Some(ix));
            assert_eq!(number_key(&press(&digit, held), held, czech), Some(ix));
            assert_eq!(
                number_key(&press(&digit, held), held, |key, _| {
                    KeybindingKeystroke::from_keystroke(key)
                }),
                Some(ix)
            );
        }
        assert_eq!(number_key(&press("ř", held), held, czech), None);
        assert_eq!(
            number_key(&press("ě", Modifiers::none()), held, czech),
            None,
            "typed in the filter"
        );
    }
}
