//! Asking the services for reviews, and what they have answered.

use super::{ReviewPicker, Spot, Tab};
use crate::cli::{self, ForgeKind, Target, same_host};
use crate::forge::source::{ListResult, Renamed, ReviewList, SourceError, program};
use crate::store::Store;
use crate::{git, projects, session};
use gpui::{App, Context, Task};
use std::collections::HashSet;

const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];

/// A part of what a tab shows, which each service is asked for on its own.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Part {
    ForReview,
    Mine,
    /// Those in the user's projects.
    Projects,
    /// Those in every project they are a member of.
    Member,
    /// Those in the project of the clone `bs` runs in.
    Here,
}

impl Part {
    const COUNT: usize = 5;
}

/// A host the user is signed in to, and its reviews in each `Part`.
pub(super) struct Service {
    pub(super) kind: ForgeKind,
    pub(super) host: String,
    pub(super) parts: [Reviews; Part::COUNT],
    pub(super) names: Names,
}

/// What one service calls the user's projects by now.
#[derive(Default)]
pub(super) struct Names {
    /// Those it was asked for.
    pub(super) of: Vec<String>,
    /// Those with another name. Their reviews go by the one that the clone has: that is what its
    /// remote, and `bs` with a number, go by.
    pub(super) renamed: Vec<Renamed>,
    pub(super) asking: Option<Task<()>>,
}

/// One service's share of a part.
#[derive(Default)]
pub(super) struct Reviews {
    pub(super) answer: ListResult,
    pub(super) problem: Option<SourceError>,
    /// The request under way.
    pub(super) asking: Option<Task<()>>,
    /// Whether it was asked since the last refresh.
    pub(super) asked: bool,
}

/// What the services have answered so far, and what they are still asked for.
pub(super) struct Fetched {
    pub(super) services: Vec<Service>,
    /// Finding out where the user is signed in.
    pub(super) finding: Vec<(ForgeKind, Task<()>)>,
    /// Why a kind of service can't be asked at all.
    pub(super) unusable: Vec<(ForgeKind, SourceError)>,
    /// Host and project of the remotes of the clone that `bs` runs in.
    pub(super) here: Vec<(String, String)>,
    /// Finding those out. Nothing is asked before, as it decides which list to start with.
    pub(super) locating: bool,
    /// Whether to offer their list: not if they are on none of the services.
    pub(super) offers_here: bool,
}

impl Fetched {
    pub(super) fn new() -> Self {
        Self {
            services: vec![],
            finding: vec![],
            unusable: vec![],
            here: vec![],
            locating: true,
            offers_here: false,
        }
    }

    fn service_mut(&mut self, kind: ForgeKind, host: &str) -> Option<&mut Service> {
        self.services
            .iter_mut()
            .find(|s| s.kind == kind && s.host == host)
    }

    /// What a tab shows of each service.
    pub(super) fn shown(&self, tab: Tab) -> impl Iterator<Item = (&Service, Part, &Reviews)> {
        self.services.iter().flat_map(move |s| {
            tab.parts()
                .iter()
                .map(move |&part| (s, part, &s.parts[part as usize]))
        })
    }

    /// What is still missing from a tab, or `None` if nothing is.
    pub(super) fn waiting_for(&self, tab: Tab) -> Option<String> {
        let mut hosts: Vec<&str> = self
            .shown(tab)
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
    pub(super) fn host_note<'a>(&self, target: &'a Target) -> Option<&'a str> {
        let same_kind = self.services.iter().filter(|s| s.kind == target.kind);
        (same_kind.count() > 1).then_some(target.host.as_str())
    }

    /// The projects of the clone `bs` runs in that are on a host.
    pub(super) fn here_on(&self, host: &str) -> Vec<String> {
        let mut projects: Vec<String> = vec![];
        for (_, project) in self.here.iter().filter(|(h, _)| same_host(h, host)) {
            if !projects.iter().any(|p| p.eq_ignore_ascii_case(project)) {
                projects.push(project.clone());
            }
        }
        projects
    }

    /// The project of the clone `bs` runs in, if it is only one on the services that are asked. A fork
    /// has that of what it was forked from too.
    pub(super) fn only_here(&self) -> Option<&str> {
        let projects = self.services.iter().map(|s| self.here_on(&s.host).len());
        (projects.sum::<usize>() == 1).then(|| self.here_name())
    }

    /// The project of the clone `bs` runs in, or of what it was forked from.
    pub(super) fn here_name(&self) -> &str {
        self.here
            .first()
            .map_or("", |(_, project)| project.as_str())
    }

    pub(super) fn is_here(&self, t: &Target) -> bool {
        self.here
            .iter()
            .any(|(host, project)| t.is_in(host, project))
    }

    /// Whether the clone `bs` runs in comes from a service of this kind that isn't asked.
    pub(super) fn needed_here(&self, kind: ForgeKind) -> bool {
        // A name without a dot is an alias from the SSH configuration, which says nothing.
        self.here.iter().any(|(host, _)| {
            host.contains('.')
                && cli::kind_for_host(host) == kind
                && !self.services.iter().any(|s| same_host(&s.host, host))
        })
    }
}

impl ReviewPicker {
    /// Find the project of the clone `bs` runs in, whose list comes first then.
    pub(super) fn find_here(&self, cx: &mut Context<Self>) -> Task<()> {
        let dir = self.cwd.clone();
        cx.spawn(async move |this, cx| {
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
                p.fetched.locating = false;
                p.fetched.offers_here = !here.is_empty();
                p.fetched.here = here;
                if p.fetched.offers_here {
                    p.tab = Tab::Here;
                }
                p.check_here();
                p.ask_rest(cx);
                p.update_rows(cx);
            });
        })
    }

    pub(super) fn find_services(&mut self, cx: &mut Context<Self>) {
        self.fetched.finding = KINDS
            .into_iter()
            .map(|kind| {
                let source = self.source.clone();
                let task = cx.spawn(async move |this, cx| {
                    let hosts = cx
                        .background_executor()
                        .spawn(async move { source.hosts(kind) })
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
        hosts: Result<Vec<String>, SourceError>,
        cx: &mut Context<Self>,
    ) {
        self.fetched.finding.retain(|(k, _)| *k != kind);
        self.fetched.unusable.retain(|(k, _)| *k != kind);
        let hosts = match hosts {
            Ok(hosts) => hosts,
            // That says nothing about those known from the last time.
            Err(SourceError::Unreachable) => {
                self.fetched.unusable.push((kind, SourceError::Unreachable));
                self.check_here();
                self.ask_rest(cx);
                self.update_rows(cx);
                return;
            }
            Err(problem) => {
                self.fetched.unusable.push((kind, problem));
                vec![]
            }
        };
        if hosts.is_empty() && !self.fetched.unusable.iter().any(|(k, _)| *k == kind) {
            self.fetched.unusable.push((kind, SourceError::SignedOut));
        }
        self.fetched
            .services
            .retain(|s| s.kind != kind || hosts.contains(&s.host));
        for host in &hosts {
            if !self
                .fetched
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
        if self.fetched.locating || !self.fetched.finding.is_empty() {
            return;
        }
        self.fetched.offers_here = self
            .fetched
            .services
            .iter()
            .any(|s| !self.fetched.here_on(&s.host).is_empty());
        if !self.fetched.offers_here && self.tab == Tab::Here {
            self.tab = Tab::ForReview;
        }
    }

    /// Ask a service for what the tab shows. What it answered before shows until then.
    pub(super) fn ask(&mut self, kind: ForgeKind, host: String, cx: &mut Context<Self>) {
        let ix = self
            .fetched
            .services
            .iter()
            .position(|s| s.kind == kind && s.host == host)
            .unwrap_or_else(|| {
                self.fetched.services.push(Service {
                    kind,
                    host: host.clone(),
                    parts: Default::default(),
                    names: Default::default(),
                });
                self.fetched.services.len() - 1
            });
        if self.fetched.locating {
            return;
        }
        self.ask_names(ix, cx);
        for &part in self.tab.parts() {
            if self.fetched.services[ix].parts[part as usize].asked {
                continue;
            }
            let list = match part {
                Part::ForReview => ReviewList::ForReview,
                Part::Mine => ReviewList::Mine,
                Part::Member => ReviewList::Member,
                Part::Projects => ReviewList::Projects(self.projects_on(&host, cx)),
                Part::Here => ReviewList::Projects(self.fetched.here_on(&host)),
            };
            let reviews = &mut self.fetched.services[ix].parts[part as usize];
            reviews.asked = true;
            if matches!(&list, ReviewList::Projects(projects) if projects.is_empty()) {
                *reviews = Reviews {
                    asked: true,
                    ..Default::default()
                };
                continue;
            }
            let (source, h) = (self.source.clone(), host.clone());
            reviews.asking = Some(cx.spawn(async move |this, cx| {
                let host = h.clone();
                let (answer, own_clones) = cx
                    .background_executor()
                    .spawn(async move {
                        let answer = source.list(kind, &host, &list);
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
                    let Some(service) = p.fetched.service_mut(kind, &h) else {
                        return;
                    };
                    let reviews = &mut service.parts[part as usize];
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
        let (kind, host) = (
            self.fetched.services[ix].kind,
            self.fetched.services[ix].host.clone(),
        );
        let mut projects = self.projects_on(&host, cx);
        // Those taken off the list still open with the clone they had.
        for key in projects::get(cx).removed.keys() {
            if let Some((name, project)) = key.split_once('/')
                && same_host(name, &host)
            {
                projects.push(project.into());
            }
        }
        let names = &mut self.fetched.services[ix].names;
        if names.of == projects {
            return;
        }
        names.of = projects.clone();
        let source = self.source.clone();
        names.asking = Some(cx.spawn(async move |this, cx| {
            let h = host.clone();
            let renamed = cx
                .background_executor()
                .spawn(async move {
                    let mut renamed = source.renamed(kind, &h, &projects);
                    // With a clone under the new name as well, that is the one to use.
                    renamed.retain(|r| !projects.iter().any(|p| p.eq_ignore_ascii_case(&r.new)));
                    renamed
                })
                .await;
            let _ = this.update(cx, |p, cx| {
                if let Some(s) = p.fetched.service_mut(kind, &host) {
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
            parts,
            names,
        } in &mut self.fetched.services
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
            for review in parts.iter_mut().flat_map(|r| &mut r.answer.reviews) {
                rename(&mut review.target);
            }
            if let Some(Spot::Review(target)) = &mut self.moved_to {
                rename(target);
            }
        }
    }

    /// Ask the services for what they weren't asked yet of what the tab shows.
    pub(super) fn ask_rest(&mut self, cx: &mut Context<Self>) {
        let services: Vec<_> = self
            .fetched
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
            .fetched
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

    pub(super) fn projects_changed(&mut self, cx: &mut Context<Self>) {
        for service in &mut self.fetched.services {
            service.parts[Part::Projects as usize].asked = false;
        }
        if self.tab == Tab::All {
            self.ask_rest(cx);
        }
        if !self.fetched.locating {
            (0..self.fetched.services.len()).for_each(|ix| self.ask_names(ix, cx));
        }
        self.update_rows(cx);
    }

    pub(super) fn refresh(&mut self, cx: &mut Context<Self>) {
        // The other lists once they show.
        for reviews in self.fetched.services.iter_mut().flat_map(|s| &mut s.parts) {
            reviews.asked = false;
        }
        for service in &mut self.fetched.services {
            service.names.of.clear();
        }
        self.ask_rest(cx);
        self.find_services(cx);
        projects::rescan(cx);
        cx.notify();
    }
}
