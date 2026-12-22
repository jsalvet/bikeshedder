//! What the picker says: about its rows, in place of an empty list, and below it.

use super::open::Chosen;
use super::{ReviewPicker, Row, Tab};
use crate::cli::{self, ForgeKind, Target, same_host};
use crate::forge::source::{Limit, ReviewSummary, SourceError, program};
use crate::projects;
use gpui::{App, SharedString};
use std::collections::{BTreeSet, HashSet};

impl ReviewPicker {
    /// What the list shows, line by line.
    pub fn lines(&self, cx: &App) -> Vec<String> {
        let notes = |r: &ReviewSummary| {
            let host = self
                .fetched
                .host_note(&r.target)
                .map(|host| format!(" ({host})"));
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

    /// The reviews on the list.
    pub fn reviews(&self) -> impl Iterator<Item = &ReviewSummary> {
        self.rows.iter().filter_map(|row| match row {
            Row::Review(r) => Some(r),
            _ => None,
        })
    }

    /// What a review's row says below its title. The branches aren't there, as few of their names say
    /// more than the title, but the filter finds them.
    pub fn details(&self, r: &ReviewSummary, cx: &App) -> String {
        let label = r.target.label();
        // The line at the bottom says it once for all of them.
        let mut parts = if self.one_project().is_some() {
            vec![label]
        } else {
            vec![format!("{}{label}", r.target.project)]
        };
        parts.extend(self.fetched.host_note(&r.target).map(String::from));
        if !r.author.is_empty() {
            parts.push(r.author.clone());
        }
        if self.lacks_clone(&r.target, cx) {
            parts.push("not cloned".into());
        }
        parts.join("  ·  ")
    }

    /// The project of all reviews on the list, if the tab has only one.
    fn one_project(&self) -> Option<&str> {
        self.fetched.only_here().filter(|_| self.tab == Tab::Here)
    }

    /// The keys that do something now, and what.
    pub fn key_hints(&self) -> Vec<(&'static str, &'static str)> {
        match &self.chosen {
            Some(Chosen::Opening(_)) => vec![],
            Some(Chosen::Cloning(..)) => vec![("Esc", "Cancel")],
            Some(Chosen::AskToClone(..)) => vec![("Enter", "Clone"), ("Esc", "Cancel")],
            None => {
                let mut hints = vec![];
                if self.rows.iter().filter(|r| r.spot().is_some()).count() > 1 {
                    hints.push(("↑ ↓", "Select"));
                }
                if self.url_target().is_some() || self.selected_row().is_some() {
                    hints.push(("Enter", "Open"));
                }
                let back = if self.filter.is_empty() {
                    "Close"
                } else {
                    "Clear"
                };
                hints.push(("Esc", back));
                hints
            }
        }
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
        if let Some(target) = self.url_target() {
            let review = format!("{}{}", target.project, target.label());
            return Some((review.into(), "Press Enter to open it".into()));
        }
        if self.count.1 > 0 {
            return Some(("No reviews match".into(), "".into()));
        }
        if let Some(waiting) = self.fetched.waiting_for(self.tab) {
            return Some(("Looking for reviews…".into(), waiting.into()));
        }
        let mut asked: Vec<&str> = self
            .fetched
            .shown(self.tab)
            .filter(|(s, _, r)| {
                r.problem.is_none()
                    && (self.tab != Tab::Here || !self.fetched.here_on(&s.host).is_empty())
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
            Tab::Here => format!("Nothing is open in {}", self.fetched.here_name()),
        };
        Some((nothing.into(), format!("On {}", asked.join(" and ")).into()))
    }

    /// What went wrong or is missing from the list.
    pub fn problems(&self, cx: &App) -> Vec<String> {
        let mut out: Vec<String> = self.open_error.iter().map(|e| e.to_string()).collect();
        for (kind, problem) in &self.fetched.unusable {
            // Most people use one kind of service. Not having set up the other is a problem only
            // if nothing else can be asked, or if it has this clone's project.
            let alone = self.fetched.services.is_empty() && self.fetched.finding.is_empty();
            if !alone
                && !self.fetched.needed_here(*kind)
                && !matches!(problem, SourceError::Other(_))
            {
                continue;
            }
            let cli = program(*kind);
            let reviews = match kind {
                ForgeKind::GitHub => "GitHub pull requests",
                ForgeKind::GitLab => "GitLab merge requests",
            };
            out.push(match problem {
                SourceError::Unreachable => {
                    format!("{cli} didn’t say where you are signed in. Refresh to ask it again.")
                }
                SourceError::NotInstalled => {
                    format!("For {reviews}, install {cli} and sign in with `{cli} auth login`.")
                }
                SourceError::Other(e) => format!("{cli}: {e}"),
                _ => format!("For {reviews}, sign in with `{cli} auth login`."),
            });
        }
        if self.tab == Tab::All
            && self.fetched.finding.is_empty()
            && !self.fetched.services.is_empty()
        {
            let hosts: BTreeSet<&str> = projects::get(cx)
                .names()
                .map(|(host, _)| host)
                .filter(|host| {
                    !self
                        .fetched
                        .services
                        .iter()
                        .any(|s| same_host(&s.host, host))
                })
                .collect();
            out.extend(hosts.into_iter().map(|host| format!("Some of your projects are on {host}. Sign in there with `{} auth login --hostname {host}`.", program(cli::kind_for_host(host)))));
        }
        for (s, _, reviews) in self.fetched.shown(self.tab) {
            let cli = program(s.kind);
            match &reviews.problem {
                Some(SourceError::NotInstalled) => {
                    out.push(format!("{} needs {cli}, which isn’t installed.", s.host))
                }
                Some(SourceError::SignedOut) => out.push(format!(
                    "{} refused your login. Sign in again with `{cli} auth login --hostname {}`.",
                    s.host, s.host
                )),
                Some(SourceError::Unreachable) => out.push(format!("Can’t reach {}.", s.host)),
                Some(SourceError::Other(e)) => out.push(format!("{}: {e}", s.host)),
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
        self.fetched
            .shown(self.tab)
            .filter_map(|(s, _, reviews)| {
                let has = match reviews.answer.more_than? {
                    Limit::Newest(n) => format!("the newest {n}"),
                    Limit::NewestOfEach(n) => format!("the newest {n} of each project"),
                    Limit::MostActive { projects, reviews } => {
                        let what = match s.kind {
                            ForgeKind::GitHub => "repositories",
                            ForgeKind::GitLab => "projects",
                        };
                        format!(
                            "the newest {reviews} of each of your {projects} most active {what}"
                        )
                    }
                };
                Some(format!(
                    "{} has more than these: the list has {has}.",
                    s.host
                ))
            })
            .collect()
    }

    /// What the line at the bottom says, with what is still `waiting`.
    pub fn status(&self, waiting: Option<&str>) -> SharedString {
        let (found, all) = self.count;
        let of_one = self
            .one_project()
            .map_or_else(String::new, |project| format!(" in {project}"));
        match (&self.chosen, waiting, found) {
            (Some(Chosen::Opening(what)), ..) => what.clone(),
            // What became of it is all there is to say.
            (Some(Chosen::Cloning(..)), ..) => "".into(),
            // With an empty list, its place says so.
            (_, Some(waiting), 1..) => waiting.to_string().into(),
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
            (_, _, n) if n < all => format!("{n} of {all} reviews{of_one}").into(),
            (_, _, 1) => format!("1 review{of_one}").into(),
            (_, _, n) => format!("{n} reviews{of_one}").into(),
        }
    }
}
