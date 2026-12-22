//! Where the review picker gets its lists: every service the user is signed in to, through `gh` and
//! `glab`. Unlike a `Forge`, this isn't tied to one review.

mod auth;
mod error;
mod github;
mod gitlab;

pub use error::SourceError;

use super::{Forge, s};
use crate::cli::{ForgeKind, Target};
use crate::util::{FORGE_TIMEOUT, run_output_within};
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;

/// What a list says about a review.
#[derive(Clone, Debug, PartialEq)]
pub struct ReviewSummary {
    pub target: Target,
    pub title: String,
    /// Login of who opened it; empty when their account is gone.
    pub author: String,
    pub source_branch: String,
    pub target_branch: String,
    pub created_at: DateTime<Utc>,
    pub draft: bool,
}

/// Which reviews to list. All are open ones.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ReviewList {
    /// Those waiting for the user's review.
    ForReview,
    /// Those the user opened.
    Mine,
    /// Those in these projects.
    Projects(Vec<String>),
    /// Those in every project the user is a member of.
    Member,
}

/// What one service answered.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ListResult {
    pub reviews: Vec<ReviewSummary>,
    /// How much it lists at once, if there are more.
    pub more_than: Option<Limit>,
    /// What it said about those it left out, such as of an organization that wants another login.
    pub partial: Option<String>,
}

/// The most that a list has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Limit {
    /// So many reviews, the newest.
    Newest(usize),
    /// So many of each project.
    NewestOfEach(usize),
    /// So many of each of the most active projects.
    MostActive { projects: usize, reviews: usize },
}

pub trait ReviewSource: Send + Sync {
    /// The hosts of a kind that the user is signed in to.
    fn hosts(&self, kind: ForgeKind) -> Result<Vec<String>, SourceError>;
    /// A list of reviews there.
    fn list(
        &self,
        kind: ForgeKind,
        host: &str,
        list: &ReviewList,
    ) -> Result<ListResult, SourceError>;
    /// Which of `projects` have another name by now: the one they were asked for by, as clones
    /// from before still have it, and the new one, which the lists have.
    fn renamed(&self, _kind: ForgeKind, _host: &str, _projects: &[String]) -> Vec<Renamed> {
        vec![]
    }
    fn connect(&self, target: &Target) -> Arc<dyn Forge> {
        super::connect(target)
    }
}

/// A project that was renamed or moved.
#[derive(Clone, Debug, PartialEq)]
pub struct Renamed {
    pub old: String,
    pub new: String,
}

/// The program that talks to a kind of service.
pub fn program(kind: ForgeKind) -> &'static str {
    match kind {
        ForgeKind::GitHub => "gh",
        ForgeKind::GitLab => "glab",
    }
}

/// The most that both services give at once.
const LIMIT: usize = 100;

/// The real one, through `gh` and `glab`.
pub struct CliSource;

impl ReviewSource for CliSource {
    fn hosts(&self, kind: ForgeKind) -> Result<Vec<String>, SourceError> {
        auth::hosts(kind)
    }

    fn list(
        &self,
        kind: ForgeKind,
        host: &str,
        list: &ReviewList,
    ) -> Result<ListResult, SourceError> {
        let (ask, at_once): (fn(&str, &ReviewList) -> _, _) = match kind {
            ForgeKind::GitHub => (github::list, github::PROJECTS_AT_ONCE),
            ForgeKind::GitLab => (gitlab::list, gitlab::PROJECTS_AT_ONCE),
        };
        let ReviewList::Projects(projects) = list else {
            return ask(host, list);
        };
        let answers: Vec<_> = std::thread::scope(|sc| {
            let asked: Vec<_> = projects
                .chunks(at_once)
                .map(|some| sc.spawn(move || ask(host, &ReviewList::Projects(some.to_vec()))))
                .collect();
            asked.into_iter().map(super::join).collect()
        });
        merge(answers)
    }

    fn renamed(&self, kind: ForgeKind, host: &str, projects: &[String]) -> Vec<Renamed> {
        match kind {
            ForgeKind::GitHub => github::renamed(host, projects),
            // It leaves out those asked for by an old name.
            ForgeKind::GitLab => vec![],
        }
    }
}

/// The answers to several requests as one. It fails only if all did.
fn merge(answers: Vec<Result<ListResult, SourceError>>) -> Result<ListResult, SourceError> {
    let all_failed = answers.iter().all(Result::is_err);
    let mut merged = ListResult::default();
    for answer in answers {
        match answer {
            Ok(answer) => {
                merged.reviews.extend(answer.reviews);
                merged.more_than = merged.more_than.or(answer.more_than);
                merged.partial = merged.partial.or(answer.partial);
            }
            Err(problem) if all_failed => return Err(problem),
            Err(SourceError::Other(e)) => merged.partial = Some(e),
            Err(_) => merged.partial = Some("It didn’t answer for some projects".into()),
        }
    }
    Ok(merged)
}

struct Output {
    stdout: String,
    stderr: String,
}

fn run(kind: ForgeKind, args: &[&str], limit: Duration) -> Result<Output, SourceError> {
    match run_output_within(limit, program(kind), args) {
        Ok(o) => Ok(Output {
            stdout: String::from_utf8_lossy(&o.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&o.stderr).into_owned(),
        }),
        Err(e) => Err(SourceError::of_run(&e)),
    }
}

fn graphql(kind: ForgeKind, host: &str, query: &str) -> Result<Output, SourceError> {
    let query = format!("query={query}");
    let args = ["api", "--hostname", host, "graphql", "-f", &query];
    run(kind, &args, FORGE_TIMEOUT)
}

/// A string in a query. JSON writes them as GraphQL does.
fn quoted(text: &str) -> String {
    Value::from(text).to_string()
}

/// Read every list in an answer, which the queries call `list`. Some can be there along with errors
/// about the rest.
fn read_lists(
    out: &Output,
    limit: Limit,
    review: impl Fn(&Value) -> ReviewSummary,
) -> Result<ListResult, SourceError> {
    let value: Value = serde_json::from_str(&out.stdout).unwrap_or_default();
    let errors = value["errors"].as_array().into_iter().flatten();
    // A clone's project may be gone by now. GitLab leaves those out without an error.
    let errors: Vec<String> = errors
        .filter(|e| e["type"] != "NOT_FOUND")
        .map(|e| s(e, "message"))
        .collect();
    let error = (!errors.is_empty()).then(|| errors.join("; "));
    // GitLab answers with no user, rather than an error, to a token it doesn't accept.
    if error.is_none()
        && value
            .pointer("/data/currentUser")
            .is_some_and(Value::is_null)
    {
        return Err(SourceError::SignedOut);
    }
    let mut found = Found::default();
    found.search(&value["data"]);
    if !found.any && (error.is_some() || !value["data"].is_object()) {
        return Err(SourceError::of_answer(error.as_deref(), &out.stderr));
    }
    // A node the user may not see comes without its fields.
    let mut reviews: Vec<ReviewSummary> = found
        .reviews
        .into_iter()
        .filter(|n| n.is_object())
        .map(review)
        .filter(|r| r.target.number > 0 && !r.target.project.is_empty())
        .collect();
    for r in &mut reviews {
        // GitLab allows line breaks in titles.
        r.title = r.title.split_whitespace().collect::<Vec<_>>().join(" ");
    }
    Ok(ListResult {
        reviews,
        more_than: found.more.then_some(limit),
        partial: error,
    })
}

#[derive(Default)]
struct Found<'a> {
    reviews: Vec<&'a Value>,
    /// Whether any list or any projects were there, if only empty ones.
    any: bool,
    more: bool,
}

impl<'a> Found<'a> {
    fn search(&mut self, value: &'a Value) {
        let Some(fields) = value.as_object() else {
            return;
        };
        if value["archived"] == true || value["isArchived"] == true {
            return;
        }
        for (name, field) in fields {
            let Some(nodes) = field["nodes"].as_array() else {
                self.search(field);
                continue;
            };
            self.any = true;
            self.more |= field["pageInfo"]["hasNextPage"] == true;
            if name == "list" {
                self.reviews.extend(nodes);
            } else {
                nodes.iter().for_each(|n| self.search(n));
            }
        }
    }
}

/// What a program answered, for the tests.
#[cfg(test)]
fn output(stdout: &str, stderr: &str) -> Output {
    Output {
        stdout: stdout.into(),
        stderr: stderr.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_request_failing_leaves_the_others() {
        let some = || {
            Ok(ListResult {
                more_than: Some(Limit::Newest(100)),
                ..Default::default()
            })
        };
        assert_eq!(merge(vec![]), Ok(ListResult::default()));
        assert_eq!(
            merge(vec![
                Err(SourceError::Unreachable),
                Err(SourceError::Unreachable)
            ]),
            Err(SourceError::Unreachable)
        );
        let merged = merge(vec![Err(SourceError::Other("Too slow".into())), some()]).unwrap();
        assert_eq!(merged.more_than, Some(Limit::Newest(100)));
        assert_eq!(merged.partial.as_deref(), Some("Too slow"));
    }
}
