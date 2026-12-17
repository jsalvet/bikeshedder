//! The window `bs` opens without arguments: the reviews waiting for the user, their own or all
//! in their projects, to pick one. The projects are those in the settings.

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
use crate::forge::listing::{Answer, List, Listed, Problem, Services, program};
use crate::projects::{self, Projects};
use crate::store::Store;
use crate::{config, git, instance, session, util};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::ButtonVariants as _;
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{Disableable as _, h_flex, v_flex};
use nucleo_matcher::pattern::{AtomKind, CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use std::collections::{BTreeSet, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];

/// A host the user is signed in to, and its reviews in each `List`.
struct Service {
    kind: ForgeKind,
    host: String,
    lists: [Reviews; List::ALL.len()],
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
    /// There is no local clone that the app knows of: whether to make one. With what was wrong
    /// with the one the user chose instead.
    AskToClone(Target, Arc<dyn Forge>, Option<SharedString>),
}

/// Shows a review in a window of its own, and then closes this one.
pub type OpenReview = Rc<dyn Fn(Target, Arc<dyn Forge>, PathBuf, &mut Window, &mut App)>;

pub struct ReviewPicker {
    platform: Arc<dyn Services>,
    cwd: PathBuf,
    open_review: OpenReview,
    input: Entity<InputState>,
    services: Vec<Service>,
    list: List,
    /// Finding out where the user is signed in.
    finding: Vec<(ForgeKind, Task<()>)>,
    /// Why a kind of service can't be asked at all.
    unusable: Vec<(ForgeKind, Problem)>,
    /// Host and project of the remotes of the clone that `bs` runs in.
    here: Vec<(String, String)>,
    /// Projects the app has made clones of, also if they are not on the user's list.
    own_clones: HashSet<String>,
    settings: Option<Entity<Settings>>,
    /// What the list shows.
    rows: Vec<Listed>,
    /// The review the user moved to, which Enter opens, also once others arrive around it.
    /// Until they move, it is the first one.
    moved_to: Option<Target>,
    chosen: Option<Chosen>,
    open_error: Option<SharedString>,
    scroll: UniformListScrollHandle,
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
                    InputEvent::Change => p.filter_changed(cx),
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
            window.observe_window_appearance(|window, cx| sync_theme(window, cx)),
            cx.observe_button_layout_changed(window, |_, _, cx| cx.notify()),
        ];
        let dir = cwd.clone();
        let here = cx.spawn(async move |this, cx| {
            let here = cx
                .background_executor()
                .spawn(async move {
                    git::repo_root(&dir)
                        .map(|root| git::remotes(&root))
                        .unwrap_or_default()
                        .iter()
                        .filter_map(|(_, url)| cli::parse_remote(url))
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update(cx, |p, cx| {
                p.here = here;
                p.projects_changed(cx);
            });
        });
        let mut p = Self {
            platform,
            cwd,
            open_review,
            input,
            services: vec![],
            list: List::ForReview,
            finding: vec![],
            unusable: vec![],
            here: vec![],
            own_clones: HashSet::new(),
            settings: None,
            rows: vec![],
            moved_to: None,
            chosen: None,
            open_error: None,
            scroll: UniformListScrollHandle::new(),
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
        self.update_rows(cx);
    }

    /// Ask a service for the list that shows. What it answered before shows until then.
    fn ask(&mut self, kind: ForgeKind, host: String, cx: &mut Context<Self>) {
        let (platform, list, h) = (self.platform.clone(), self.list, host.clone());
        let projects = self.projects_on(&host, cx);
        let asking = cx.spawn(async move |this, cx| {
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
                p.update_rows(cx);
            });
        });
        let ix = self
            .services
            .iter()
            .position(|s| s.kind == kind && s.host == host)
            .unwrap_or_else(|| {
                self.services.push(Service {
                    kind,
                    host,
                    lists: Default::default(),
                });
                self.services.len() - 1
            });
        let reviews = &mut self.services[ix].lists[list as usize];
        reviews.asking = Some(asking);
        reviews.asked = true;
    }

    /// Ask the services that weren't yet for the list that shows.
    fn ask_rest(&mut self, cx: &mut Context<Self>) {
        let rest: Vec<_> = self
            .services
            .iter()
            .filter(|s| !s.lists[self.list as usize].asked)
            .map(|s| (s.kind, s.host.clone()))
            .collect();
        for (kind, host) in rest {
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

    /// All lists others now.
    fn projects_changed(&mut self, cx: &mut Context<Self>) {
        for service in &mut self.services {
            service.lists[List::All as usize].asked = false;
        }
        if self.list == List::All {
            self.ask_rest(cx);
        }
        self.update_rows(cx);
    }

    /// Whether All has no projects to list.
    fn lacks_projects(&self, cx: &App) -> bool {
        self.list == List::All && self.here.is_empty() && projects::get(cx).0.is_empty()
    }

    /// Whether a review opens without asking for a clone first.
    fn has_clone(&self, target: &Target, cx: &App) -> bool {
        self.is_here(target)
            || projects::get(cx).contains(target)
            || self.own_clones.contains(&target.project_key())
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        // The other lists once they show.
        for reviews in self.services.iter_mut().flat_map(|s| &mut s.lists) {
            reviews.asked = false;
        }
        self.ask_rest(cx);
        self.find_services(cx);
        cx.notify();
    }

    fn show_list(&mut self, list: List, cx: &mut Context<Self>) {
        if self.list == list || matches!(self.chosen, Some(Chosen::Opening(_))) {
            return;
        }
        self.list = list;
        self.ask_rest(cx);
        self.filter_changed(cx);
    }

    /// Each service with its share of the list that shows.
    fn shown(&self) -> impl Iterator<Item = (&Service, &Reviews)> {
        self.services
            .iter()
            .map(|s| (s, &s.lists[self.list as usize]))
    }

    /// What is still missing from the list, or `None` if nothing is.
    fn waiting_for(&self) -> Option<String> {
        let hosts: Vec<&str> = self
            .shown()
            .filter(|(_, r)| r.asking.is_some())
            .map(|(s, _)| s.host.as_str())
            .collect();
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

    /// List what matches the filter: this clone's project first, then the newest.
    fn update_rows(&mut self, cx: &mut Context<Self>) {
        let query = self.input.read(cx).value().to_string();
        // Words in any order, each in one piece: a fuzzy match of short titles finds too much.
        let pattern = Pattern::new(
            query.trim(),
            CaseMatching::Ignore,
            Normalization::Smart,
            AtomKind::Substring,
        );
        let mut matcher = Matcher::new(Config::DEFAULT);
        let mut buf = vec![];
        let mut rows: Vec<Listed> = self
            .shown()
            .flat_map(|(_, r)| &r.answer.reviews)
            .filter(|r| {
                let text = format!(
                    "{} {}{} {}",
                    r.title,
                    r.target.project,
                    r.target.label(),
                    r.author
                );
                pattern
                    .score(Utf32Str::new(&text, &mut buf), &mut matcher)
                    .is_some()
            })
            .cloned()
            .collect();
        rows.sort_by_key(|r| (!self.is_here(&r.target), std::cmp::Reverse(r.created_at)));
        self.rows = rows;
        self.show_selected();
        cx.notify();
    }

    fn filter_changed(&mut self, cx: &mut Context<Self>) {
        if matches!(self.chosen, Some(Chosen::AskToClone(..))) {
            self.chosen = None;
        }
        self.moved_to = None;
        self.update_rows(cx);
    }

    fn selected_row(&self) -> Option<usize> {
        let moved_to = self
            .rows
            .iter()
            .position(|r| Some(&r.target) == self.moved_to.as_ref());
        moved_to.or((!self.rows.is_empty()).then_some(0))
    }

    fn show_selected(&self) {
        if let Some(ix) = self.selected_row() {
            self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        }
    }

    fn move_selection(&mut self, d: isize, cx: &mut Context<Self>) {
        let (Some(ix), None) = (self.selected_row(), &self.chosen) else {
            return;
        };
        let ix = ix.saturating_add_signed(d).min(self.rows.len() - 1);
        self.moved_to = Some(self.rows[ix].target.clone());
        self.show_selected();
        cx.notify();
    }

    // ---------------------------------------------------------------- opening

    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.chosen {
            Some(Chosen::Opening(_)) => {}
            Some(Chosen::AskToClone(..)) => self.clone_and_open(window, cx),
            None => {
                if let Some(target) = self.selected().cloned() {
                    self.choose(target, window, cx);
                }
            }
        }
    }

    /// Open a review as `bs <url>` does, or come to its window if it is open.
    fn choose(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        self.moved_to = Some(target.clone());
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
                Some(clone) => (p.open_review.clone())(target, forge, clone, window, cx),
                None => {
                    p.chosen = Some(Chosen::AskToClone(target, forge, None));
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    fn clone_and_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Chosen::AskToClone(target, forge, _)) = self.chosen.take() else {
            return;
        };
        self.chosen = Some(Chosen::Opening(
            format!("Cloning {}…", target.project).into(),
        ));
        self.opening = Some(cx.spawn_in(window, async move |this, cx| {
            let (t, f) = (target.clone(), forge.clone());
            let clone = cx
                .background_executor()
                .spawn(async move { session::clone_project(&t, f.as_ref()) })
                .await;
            let _ = this.update_in(cx, |p, window, cx| match clone {
                Ok(clone) => (p.open_review.clone())(target, forge, clone, window, cx),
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
        let folder = choose_folder("Choose", cx);
        self.opening = Some(cx.spawn_in(window, async move |this, cx| {
            let folder = folder.await;
            let Some(folder) = folder.transpose() else {
                return;
            };
            let t = target.clone();
            let clone = cx
                .background_executor()
                .spawn(async move { projects::add_for(&t, &folder?) })
                .await;
            let _ = this.update_in(cx, |p, window, cx| {
                // Unless they went back to the list meanwhile.
                if !matches!(p.chosen, Some(Chosen::AskToClone(..))) {
                    return;
                }
                match clone {
                    Ok(clone) => {
                        p.chosen = Some(Chosen::Opening(
                            format!("Opening {}{}…", target.project, target.label()).into(),
                        ));
                        (p.open_review.clone())(target, forge, clone, window, cx)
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
            let cwd = self.cwd.clone();
            self.settings = Some(cx.new(|cx| Settings::new(close, section, cwd, &[], window, cx)));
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
        } else if matches!(self.chosen, Some(Chosen::AskToClone(..))) {
            self.chosen = None;
            cx.notify();
        } else {
            window.remove_window();
        }
    }

    // ---------------------------------------------------------------- what it says

    /// What the list shows, a line for each review.
    pub fn lines(&self, cx: &App) -> Vec<String> {
        let notes = |r: &Listed| {
            [
                (r.draft, " (draft)"),
                (!self.has_clone(&r.target, cx), " (not cloned)"),
            ]
            .into_iter()
            .filter_map(|(is, note)| is.then_some(note))
            .collect::<String>()
        };
        self.rows
            .iter()
            .map(|r| {
                format!(
                    "{}{} {}{}",
                    r.target.project,
                    r.target.label(),
                    r.title,
                    notes(r)
                )
            })
            .collect()
    }

    pub fn selected(&self) -> Option<&Target> {
        self.selected_row().map(|ix| &self.rows[ix].target)
    }

    /// What stands in for the list while it is empty: a heading and, below it, more about it.
    pub fn placeholder(&self, cx: &App) -> Option<(SharedString, SharedString)> {
        if self.lacks_projects(cx) {
            return Some((
                "Which projects are yours?".into(),
                "Add the folder you keep your code in to see what’s open there.".into(),
            ));
        }
        if !self.rows.is_empty() {
            return None;
        }
        if self.shown().any(|(_, r)| !r.answer.reviews.is_empty()) {
            return Some(("No reviews match".into(), "".into()));
        }
        if let Some(waiting) = self.waiting_for() {
            return Some(("Looking for reviews…".into(), waiting.into()));
        }
        let asked: Vec<&str> = self
            .shown()
            .filter(|(_, r)| r.problem.is_none())
            .map(|(s, _)| s.host.as_str())
            .collect();
        if asked.is_empty() {
            return Some(("Couldn’t look for reviews".into(), "".into()));
        }
        let nothing = match self.list {
            List::ForReview => "Nothing is waiting for your review",
            List::Mine => "You have nothing open",
            List::All => "Nothing is open in your projects",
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
                Problem::NotInstalled => {
                    format!("For {reviews}, install {cli} and sign in with `{cli} auth login`.")
                }
                Problem::Other(e) => format!("{cli}: {e}"),
                _ => format!("For {reviews}, sign in with `{cli} auth login`."),
            });
        }
        if self.list == List::All && self.finding.is_empty() && !self.services.is_empty() {
            let hosts: BTreeSet<&str> = projects::get(cx)
                .names()
                .map(|(host, _)| host)
                .filter(|host| !self.services.iter().any(|s| same_host(&s.host, host)))
                .collect();
            out.extend(hosts.into_iter().map(|host| format!("Some of your projects are on {host}. Sign in there with `{} auth login --hostname {host}`.", program(cli::kind_for_host(host)))));
        }
        for (s, reviews) in self.shown() {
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
            if reviews.answer.more {
                out.push(format!(
                    "{} has more than these: the list has {}.",
                    s.host,
                    self.list.limits()
                ));
            }
        }
        out
    }

    // ---------------------------------------------------------------- rendering

    fn render_row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let p = palette(cx);
        let Some(r) = self.rows.get(ix) else {
            return div().into_any_element();
        };
        let selected = self.selected_row() == Some(ix);
        let badge = Badge::of("open", r.draft, None);
        let target = r.target.clone();
        let note = if self.has_clone(&r.target, cx) {
            ""
        } else {
            " · not cloned"
        };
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
                                "{}{}{by}{note}",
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

    /// The switch between the lists.
    fn render_switch(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let choice = |(ix, list): (usize, List)| {
            let (id, label, tip) = match list {
                List::ForReview => ("list-for-review", "For review", "Waiting for your review"),
                List::Mine => ("list-mine", "Mine", "Opened by you"),
                List::All => ("list-all", "All", "Everything open in your projects"),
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
                enabled: true,
                tip: format!("{tip} ({key}{})", ix + 1).into(),
                on_click: Box::new(cx.listener(move |p, _, _, cx| p.show_list(list, cx))),
            }
        };
        let choices = List::ALL.into_iter().enumerate().map(choice).collect();
        in_title_bar(switch::sliding(
            cx.entity_id(),
            "reviews",
            self.list as usize,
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
        let view = cx.entity().downgrade();
        div()
            .relative()
            .size_full()
            .child(
                uniform_list("reviews", self.rows.len(), move |range, _, cx| {
                    range
                        .map(|ix| {
                            view.update(cx, |p, cx| p.render_row(ix, cx))
                                .unwrap_or_else(|_| div().into_any_element())
                        })
                        .collect::<Vec<_>>()
                })
                .track_scroll(&self.scroll)
                .size_full(),
            )
            .vertical_scrollbar(&self.scroll)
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

const ROW_HEIGHT: Pixels = px(46.);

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
        let problems = self.problems(cx);
        let waiting = self.waiting_for();
        let lacks_projects = self.lacks_projects(cx);
        let content = match (&self.chosen, self.placeholder(cx)) {
            (Some(Chosen::AskToClone(target, _, error)), _) => {
                self.render_question(target, error.clone(), cx)
            }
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
                .when(lacks_projects, |d| {
                    d.child(
                        div().pt_2().child(
                            action_button("reviews-add", "Add folder…")
                                .debug_selector(|| "reviews-add".into())
                                .primary()
                                .on_click(
                                    cx.listener(|p, _, window, cx| p.add_projects(window, cx)),
                                ),
                        ),
                    )
                })
                .into_any_element(),
            _ => self.render_list(cx),
        };
        let all: usize = self.shown().map(|(_, r)| r.answer.reviews.len()).sum();
        let status: SharedString = match (&self.chosen, &waiting, self.rows.len()) {
            (Some(Chosen::Opening(what)), ..) => what.clone(),
            // With an empty list, its place says so.
            (_, Some(waiting), 1..) => waiting.clone().into(),
            (_, _, 0) => "".into(),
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
                    "1" | "2" | "3" if ev.keystroke.modifiers == Modifiers::secondary_key(cx) => {
                        let ix = ev.keystroke.key.parse::<usize>().map_or(0, |n| n - 1);
                        p.show_list(List::ALL[ix], cx);
                        cx.stop_propagation();
                    }
                    "up" => p.move_selection(-1, cx),
                    "down" => p.move_selection(1, cx),
                    "pageup" => p.move_selection(-8, cx),
                    "pagedown" => p.move_selection(8, cx),
                    _ => {}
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
                    .child(self.render_switch(cx))
                    .child(div().flex_1())
                    .children(window_controls(Side::Right, window, cx)),
            )
            .child(
                div()
                    .flex_none()
                    .px_4()
                    .pb_3()
                    .child(Input::new(&self.input)),
            )
            .child(div().flex_1().min_h_0().px_2().child(content))
            .when(!problems.is_empty(), |d| {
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
                        .children(problems.into_iter().map(|e| div().w_full().child(e))),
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
