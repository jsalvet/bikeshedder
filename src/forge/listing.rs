//! Lists of reviews to pick from, on every service the user is signed in to. Unlike a `Forge`,
//! this isn't tied to one review.

use super::{Forge, parse_time, s};
use crate::cli::{ForgeKind, Target};
use crate::util::{FORGE_TIMEOUT, TimedOut, run_output_within};
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Debug, PartialEq)]
pub struct Listed {
    pub target: Target,
    pub title: String,
    /// Login of who opened it; empty when their account is gone.
    pub author: String,
    pub created_at: DateTime<Utc>,
    pub draft: bool,
}

/// What one service answered.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Answer {
    pub reviews: Vec<Listed>,
    /// There are more than it lists at once.
    pub more: bool,
    /// What it said about those it left out, such as of an organization that wants another login.
    pub partial: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Problem {
    /// There is no `gh` or `glab`.
    NotInstalled,
    SignedOut,
    Unreachable,
    Other(String),
}

pub trait Services: Send + Sync {
    /// The hosts of a kind that the user is signed in to.
    fn hosts(&self, kind: ForgeKind) -> Result<Vec<String>, Problem>;
    /// A list of reviews there, of `projects` if it is `Projects` or `Here`.
    fn list(
        &self,
        list: List,
        kind: ForgeKind,
        host: &str,
        projects: &[String],
    ) -> Result<Answer, Problem>;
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

/// Which reviews to list. All are open ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum List {
    /// Those waiting for the user's review.
    ForReview,
    /// Those the user opened.
    Mine,
    /// Those in the projects that are asked for.
    Projects,
    /// Those in every project the user is a member of.
    Member,
    /// Those in the project of the clone `bs` runs in, which are asked for as with `Projects`.
    Here,
}

impl List {
    pub const COUNT: usize = 5;

    /// What a list has when a service has more than it lists at once.
    pub fn limits(self, kind: ForgeKind) -> String {
        match (self, kind) {
            (List::Projects | List::Here, _) => format!("the newest {LIMIT} of each project"),
            (List::Member, ForgeKind::GitHub) => format!(
                "the newest {GITHUB_PER_REPOSITORY} of each of your {LIMIT} most active repositories"
            ),
            (List::Member, ForgeKind::GitLab) => {
                format!("the newest {LIMIT} of each of your {LIMIT} most active projects")
            }
            _ => format!("the newest {LIMIT}"),
        }
    }
}

/// The most that both services give at once.
const LIMIT: usize = 100;
/// How many projects to ask for in one request. GitHub runs out of time with many large ones, and
/// GitLab takes no more.
const GITHUB_PROJECTS: usize = 10;
const GITLAB_PROJECTS: usize = 50;
/// For `Member`, which asks for all repositories at once, GitHub has no time for more of each.
const GITHUB_PER_REPOSITORY: usize = 30;
/// How many projects to ask for the names of in one request.
const GITHUB_NAMES: usize = 100;
/// How long to wait for `gh` and `glab` to say where the user is signed in. `glab` checks the hosts
/// in turn and gives each half a minute.
const STATUS_TIMEOUT: Duration = Duration::from_secs(300);

/// The query for a list, of `projects` if it is `Projects` or `Here`. It calls every list of reviews in it
/// `list`, for `parse` to find.
fn github_query(list: List, projects: &[String]) -> String {
    let reviews = "pageInfo { hasNextPage } nodes { ... on PullRequest { number title isDraft createdAt author { login } repository { nameWithOwner } } }";
    let search = |who: &str| {
        format!(
            "query {{ list: search(type: ISSUE, first: {LIMIT}, query: \"is:pr is:open archived:false {who} sort:created-desc\") {{ {reviews} }} }}"
        )
    };
    let list_of = |first: usize| {
        format!(
            "isArchived list: pullRequests(states: OPEN, first: {first}, orderBy: {{field: CREATED_AT, direction: DESC}}) {{ {reviews} }}"
        )
    };
    match list {
        // Includes requests to the user's teams, and leaves out reviews they have since given.
        List::ForReview => search("review-requested:@me"),
        List::Mine => search("author:@me"),
        List::Member => {
            let who = "[OWNER, COLLABORATOR, ORGANIZATION_MEMBER]";
            let list = list_of(GITHUB_PER_REPOSITORY);
            format!(
                "query {{ viewer {{ projects: repositories(first: {LIMIT}, affiliations: {who}, ownerAffiliations: {who}, orderBy: {{field: PUSHED_AT, direction: DESC}}) {{ pageInfo {{ hasNextPage }} nodes {{ {list} }} }} }} }}"
            )
        }
        List::Projects | List::Here => github_projects(projects, &list_of(LIMIT)),
    }
}

/// The query for `fields` of each of `projects`, as `project0` and so on.
fn github_projects(projects: &[String], fields: &str) -> String {
    let projects = projects.iter().enumerate().filter_map(|(i, project)| {
        let (owner, name) = project.split_once('/')?;
        Some(format!(
            " project{i}: repository(owner: {}, name: {}) {{ {fields} }}",
            quoted(owner),
            quoted(name)
        ))
    });
    format!("query {{{} }}", projects.collect::<String>())
}

/// See `github_query`. Being a reviewer outlasts the review on GitLab, so `states` asks for those
/// still to do, as its own "Review requested" list does. Older versions don't know that argument.
fn gitlab_query(list: List, projects: &[String], states: bool) -> String {
    let reviews = "pageInfo { hasNextPage } nodes { iid title draft createdAt author { username } project { fullPath } }";
    let args = format!("state: opened, sort: CREATED_DESC, first: {LIMIT}");
    match list {
        List::ForReview => {
            let states = if states {
                ", reviewStates: [UNREVIEWED, REVIEW_STARTED, UNAPPROVED]"
            } else {
                ""
            };
            format!(
                "query {{ currentUser {{ list: reviewRequestedMergeRequests({args}{states}) {{ {reviews} }} }} }}"
            )
        }
        List::Mine => format!(
            "query {{ currentUser {{ list: authoredMergeRequests({args}) {{ {reviews} }} }} }}"
        ),
        List::Projects | List::Member | List::Here => {
            let which = if list == List::Member {
                format!("membership: true, sort: \"latest_activity_desc\", first: {LIMIT}")
            } else {
                let paths: Vec<String> = projects.iter().map(|p| quoted(p)).collect();
                format!(
                    "fullPaths: [{}], first: {GITLAB_PROJECTS}",
                    paths.join(", ")
                )
            };
            format!(
                "query {{ currentUser {{ username }} projects({which}) {{ pageInfo {{ hasNextPage }} nodes {{ archived list: mergeRequests({args}) {{ {reviews} }} }} }} }}"
            )
        }
    }
}

/// A string in a query. JSON writes them as GraphQL does.
fn quoted(text: &str) -> String {
    Value::from(text).to_string()
}

/// The real ones, through `gh` and `glab`.
pub struct Cli;

impl Services for Cli {
    fn hosts(&self, kind: ForgeKind) -> Result<Vec<String>, Problem> {
        // The text rather than JSON, which older versions don't have. They exit with an error when
        // any host has a problem, and have moved the text between stdout and stderr.
        let status =
            |args: &[&str]| run(kind, args, STATUS_TIMEOUT).map(|o| o.stdout + "\n" + &o.stderr);
        let text = match kind {
            ForgeKind::GitHub => status(&["auth", "status"])?,
            ForgeKind::GitLab => {
                // Without `--all`, newer versions check only the host of the current folder.
                let text = status(&["auth", "status", "--all"])?;
                if text.contains("nknown flag") {
                    status(&["auth", "status"])?
                } else {
                    text
                }
            }
        };
        Ok(parse_hosts(&text))
    }

    fn list(
        &self,
        list: List,
        kind: ForgeKind,
        host: &str,
        projects: &[String],
    ) -> Result<Answer, Problem> {
        if !matches!(list, List::Projects | List::Here) {
            return ask(list, kind, host, &[]);
        }
        let size = match kind {
            ForgeKind::GitHub => GITHUB_PROJECTS,
            ForgeKind::GitLab => GITLAB_PROJECTS,
        };
        let answers: Vec<_> = std::thread::scope(|sc| {
            let asked: Vec<_> = projects
                .chunks(size)
                .map(|some| sc.spawn(move || ask(list, kind, host, some)))
                .collect();
            asked.into_iter().map(super::join).collect()
        });
        merge(answers)
    }

    fn renamed(&self, kind: ForgeKind, host: &str, projects: &[String]) -> Vec<Renamed> {
        // GitLab leaves out those asked for by an old name.
        if kind != ForgeKind::GitHub {
            return vec![];
        }
        let names = |some: &[String]| {
            let answer = graphql(kind, host, &github_projects(some, "nameWithOwner"));
            answer.map_or_else(|_| vec![], |out| parse_renamed(some, &out.stdout))
        };
        projects.chunks(GITHUB_NAMES).flat_map(names).collect()
    }
}

fn graphql(kind: ForgeKind, host: &str, query: &str) -> Result<Output, Problem> {
    let query = format!("query={query}");
    let args = ["api", "--hostname", host, "graphql", "-f", &query];
    run(kind, &args, FORGE_TIMEOUT)
}

fn ask(list: List, kind: ForgeKind, host: &str, projects: &[String]) -> Result<Answer, Problem> {
    let ask = |query: String| graphql(kind, host, &query);
    match kind {
        ForgeKind::GitHub => parse_github(host, &ask(github_query(list, projects))?),
        ForgeKind::GitLab => {
            let mut out = ask(gitlab_query(list, projects, true))?;
            if out.stdout.contains("\"errors\"") && out.stdout.contains("reviewStates") {
                out = ask(gitlab_query(list, projects, false))?;
            }
            parse_gitlab(host, &out)
        }
    }
}

/// The answers to several requests as one. It fails only if all did.
fn merge(answers: Vec<Result<Answer, Problem>>) -> Result<Answer, Problem> {
    let all_failed = answers.iter().all(Result::is_err);
    let mut merged = Answer::default();
    for answer in answers {
        match answer {
            Ok(answer) => {
                merged.reviews.extend(answer.reviews);
                merged.more |= answer.more;
                merged.partial = merged.partial.or(answer.partial);
            }
            Err(problem) if all_failed => return Err(problem),
            Err(Problem::Other(e)) => merged.partial = Some(e),
            Err(_) => merged.partial = Some("It didn’t answer for some projects".into()),
        }
    }
    Ok(merged)
}

struct Output {
    stdout: String,
    stderr: String,
}

fn run(kind: ForgeKind, args: &[&str], limit: Duration) -> Result<Output, Problem> {
    match run_output_within(limit, program(kind), args) {
        Ok(o) => Ok(Output {
            stdout: String::from_utf8_lossy(&o.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&o.stderr).into_owned(),
        }),
        Err(e) => Err(no_output(&e)),
    }
}

/// Why a program didn't even get to say what is wrong.
fn no_output(e: &anyhow::Error) -> Problem {
    let missing = e.chain().any(|c| {
        c.downcast_ref::<std::io::Error>()
            .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    });
    if missing {
        Problem::NotInstalled
    } else if e.is::<TimedOut>() {
        Problem::Unreachable
    } else {
        Problem::Other(format!("{e:#}"))
    }
}

/// The hosts in the output of `gh auth status` or `glab auth status`: a line for each, with what
/// there is to say about it indented below. One without a token isn't signed in to: `glab` lists
/// gitlab.com even if it was never used. One whose token was refused, or that can't be reached,
/// counts: asking it says what is wrong.
fn parse_hosts(text: &str) -> Vec<String> {
    let mut hosts: Vec<(String, bool)> = vec![];
    for line in text.lines() {
        let name = line.trim_end();
        // Not an address on a line of its own, as in what older versions say about an update.
        let is_host = name.starts_with(char::is_alphanumeric)
            && name
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | ':'));
        if is_host {
            hosts.push((name.to_string(), true));
        } else if line.starts_with(char::is_whitespace)
            && line.to_lowercase().contains("no token")
            && let Some((_, signed_in)) = hosts.last_mut()
        {
            *signed_in = false;
        }
    }
    hosts
        .into_iter()
        .filter(|(_, signed_in)| *signed_in)
        .map(|(host, _)| host)
        .collect()
}

/// Which of `projects` the answer to `github_projects` has under another name.
fn parse_renamed(projects: &[String], stdout: &str) -> Vec<Renamed> {
    let value: Value = serde_json::from_str(stdout).unwrap_or_default();
    let name = |(i, old): (usize, &String)| {
        let new = s(&value["data"][format!("project{i}")], "nameWithOwner");
        (!new.is_empty() && !new.eq_ignore_ascii_case(old)).then(|| Renamed {
            old: old.clone(),
            new,
        })
    };
    projects.iter().enumerate().filter_map(name).collect()
}

fn parse_github(host: &str, out: &Output) -> Result<Answer, Problem> {
    parse(out, |pr| Listed {
        target: Target {
            kind: ForgeKind::GitHub,
            host: host.into(),
            project: s(&pr["repository"], "nameWithOwner"),
            number: pr["number"].as_u64().unwrap_or(0),
        },
        title: s(pr, "title"),
        author: s(&pr["author"], "login"),
        created_at: parse_time(pr["createdAt"].as_str()),
        draft: pr["isDraft"].as_bool() == Some(true),
    })
}

fn parse_gitlab(host: &str, out: &Output) -> Result<Answer, Problem> {
    parse(out, |mr| Listed {
        // GitLab writes the number as a string.
        target: Target {
            kind: ForgeKind::GitLab,
            host: host.into(),
            project: s(&mr["project"], "fullPath"),
            number: s(mr, "iid").parse().unwrap_or(0),
        },
        title: s(mr, "title"),
        author: s(&mr["author"], "username"),
        created_at: parse_time(mr["createdAt"].as_str()),
        draft: mr["draft"].as_bool() == Some(true),
    })
}

/// Read every list in the answer. Some can be there along with errors about the rest.
fn parse(out: &Output, review: impl Fn(&Value) -> Listed) -> Result<Answer, Problem> {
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
        return Err(Problem::SignedOut);
    }
    let mut found = Found::default();
    found.search(&value["data"]);
    if !found.any && (error.is_some() || !value["data"].is_object()) {
        return Err(problem(error.as_deref(), &out.stderr));
    }
    // A node the user may not see comes without its fields.
    let mut reviews: Vec<Listed> = found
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
    Ok(Answer {
        reviews,
        more: found.more,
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

/// What went wrong, from the error in the answer and what the CLI said.
fn problem(error: Option<&str>, stderr: &str) -> Problem {
    let said = stderr.to_lowercase();
    let says = |any: &[&str]| any.iter().any(|s| said.contains(s));
    if says(&[
        "http 401",
        "401 unauthorized",
        "bad credentials",
        "auth login",
    ]) {
        Problem::SignedOut
    } else if says(&[
        "dial tcp",
        "error connecting to",
        "no such host",
        "connection refused",
        "connection reset",
        "network is unreachable",
        "deadline exceeded",
        "timeout",
        "timed out",
    ]) {
        Problem::Unreachable
    } else {
        let line = || {
            stderr
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty() && *l != "ERROR")
        };
        Problem::Other(
            error
                .or_else(line)
                .unwrap_or("It gave no answer")
                .to_string(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn out(stdout: &str, stderr: &str) -> Output {
        Output {
            stdout: stdout.into(),
            stderr: stderr.into(),
        }
    }

    #[test]
    fn reads_pull_requests() {
        let answer = parse_github(
            "github.com",
            &out(
                r#"{"data":{"list":{"pageInfo":{"hasNextPage":true},"nodes":[
                    {"number":128,"title":"Show moved code","isDraft":false,"createdAt":"2026-12-01T10:00:00Z","author":{"login":"ada"},"repository":{"nameWithOwner":"acme/app"}},
                    {"number":7,"title":"Try it","isDraft":true,"createdAt":"2026-11-01T10:00:00Z","author":null,"repository":{"nameWithOwner":"acme/lib"}}]}}}"#,
                "",
            ),
        )
        .unwrap();
        assert!(answer.more);
        assert_eq!(answer.partial, None);
        let [a, b] = &answer.reviews[..] else {
            panic!("{answer:?}")
        };
        assert_eq!(a.target.key(), "github.com/acme/app!128");
        assert_eq!(a.target.kind, ForgeKind::GitHub);
        assert_eq!(
            (a.title.as_str(), a.author.as_str(), a.draft),
            ("Show moved code", "ada", false)
        );
        assert_eq!(a.created_at.to_rfc3339(), "2026-12-01T10:00:00+00:00");
        assert_eq!(
            (b.author.as_str(), b.draft),
            ("", true),
            "the author's account is gone"
        );
    }

    #[test]
    fn reads_merge_requests() {
        let answer = parse_gitlab(
            "gitlab.example.com",
            &out(
                r#"{"data":{"currentUser":{"list":{"pageInfo":{"hasNextPage":false},"nodes":[
                    {"iid":"42","title":"Draft: Pay\n  out","draft":true,"createdAt":"2026-12-01T10:00:00Z","author":{"username":"bob"},"project":{"fullPath":"group/sub/proj"}}]}}}}"#,
                "",
            ),
        )
        .unwrap();
        assert!(!answer.more);
        assert_eq!(
            answer.reviews[0].target.key(),
            "gitlab.example.com/group/sub/proj!42"
        );
        assert_eq!(answer.reviews[0].target.kind, ForgeKind::GitLab);
        assert!(answer.reviews[0].draft);
        assert_eq!(answer.reviews[0].title, "Draft: Pay out", "on one line");
    }

    #[test]
    fn nothing_waiting_is_no_problem() {
        let answer = parse_github(
            "github.com",
            &out(
                r#"{"data":{"list":{"pageInfo":{"hasNextPage":false},"nodes":[]}}}"#,
                "",
            ),
        )
        .unwrap();
        assert_eq!(answer, Answer::default());
    }

    #[test]
    fn keeps_what_came_along_with_an_error() {
        let answer = parse_github(
            "github.com",
            &out(
                r#"{"data":{"list":{"nodes":[null,{},{"number":1,"title":"t","createdAt":"2026-12-01T10:00:00Z","repository":{"nameWithOwner":"o/r"}}]}},
                    "errors":[{"message":"Resource protected by organization SAML enforcement."}]}"#,
                "gh: Resource protected by organization SAML enforcement.",
            ),
        )
        .unwrap();
        assert_eq!(answer.reviews.len(), 1);
        assert_eq!(
            answer.partial.as_deref(),
            Some("Resource protected by organization SAML enforcement.")
        );
    }

    #[test]
    fn reads_the_projects() {
        let answer = parse_github(
            "github.com",
            &out(
                r#"{"data":{
                    "project0":{"isArchived":false,"list":{"pageInfo":{"hasNextPage":true},"nodes":[{"number":1,"title":"a","createdAt":"2026-12-01T10:00:00Z","repository":{"nameWithOwner":"o/r"}}]}},
                    "project1":{"isArchived":true,"list":{"nodes":[{"number":2,"title":"b","createdAt":"2026-12-01T10:00:00Z","repository":{"nameWithOwner":"o/old"}}]}},
                    "project2":null},
                    "errors":[{"type":"NOT_FOUND","path":["project2"],"message":"Could not resolve to a Repository with the name 'o/gone'."}]}"#,
                "gh: Could not resolve to a Repository with the name 'o/gone'.",
            ),
        )
        .unwrap();
        let keys: Vec<_> = answer.reviews.iter().map(|r| r.target.key()).collect();
        assert_eq!(keys, ["github.com/o/r!1"], "none of an archived project");
        assert!(answer.more);
        assert_eq!(answer.partial, None, "a project that is gone is no problem");
    }

    #[test]
    fn projects_that_are_all_gone_are_no_problem() {
        let github = r#"{"data":{"project0":null},"errors":[{"type":"NOT_FOUND","path":["project0"],"message":"Could not resolve"}]}"#;
        assert_eq!(
            parse_github("github.com", &out(github, "gh: Could not resolve")),
            Ok(Answer::default())
        );
        let gitlab = r#"{"data":{"currentUser":{"username":"ada"},"projects":{"nodes":[]}}}"#;
        assert_eq!(
            parse_gitlab("gitlab.com", &out(gitlab, "")),
            Ok(Answer::default())
        );
    }

    #[test]
    fn asks_for_the_projects_by_name() {
        let projects = ["group/app".to_string(), "a/\"b".to_string()];
        let github = github_query(List::Projects, &projects);
        assert!(
            github.contains(r#"project0: repository(owner: "group", name: "app")"#)
                && github.contains(r#"project1: repository(owner: "a", name: "\"b")"#),
            "{github}"
        );
        assert!(
            gitlab_query(List::Projects, &projects, true)
                .contains(r#"fullPaths: ["group/app", "a/\"b"]"#)
        );
        assert_eq!(
            github_query(List::Here, &projects),
            github_query(List::Projects, &projects)
        );
        assert_eq!(
            gitlab_query(List::Here, &projects, true),
            gitlab_query(List::Projects, &projects, true)
        );
        for list in [List::ForReview, List::Mine, List::Member] {
            assert!(
                !github_query(list, &projects).contains("group")
                    && !gitlab_query(list, &projects, true).contains("group")
            );
        }
        assert!(!gitlab_query(List::ForReview, &[], false).contains("reviewStates"));
    }

    #[test]
    fn finds_what_was_renamed() {
        let projects = ["acme/old", "Acme/Lib", "acme/gone"].map(String::from);
        assert!(
            github_projects(&projects, "nameWithOwner")
                .contains(r#"project2: repository(owner: "acme", name: "gone") { nameWithOwner }"#)
        );
        let answer = r#"{"data":{"project0":{"nameWithOwner":"acme/new"},"project1":{"nameWithOwner":"acme/lib"},"project2":null}}"#;
        assert_eq!(
            parse_renamed(&projects, answer),
            [Renamed {
                old: "acme/old".into(),
                new: "acme/new".into()
            }],
            "another case is no other name"
        );
        assert!(parse_renamed(&projects, "").is_empty());
    }

    #[test]
    fn one_request_failing_leaves_the_others() {
        let some = || {
            Ok(Answer {
                more: true,
                ..Default::default()
            })
        };
        assert_eq!(merge(vec![]), Ok(Answer::default()));
        assert_eq!(
            merge(vec![Err(Problem::Unreachable), Err(Problem::Unreachable)]),
            Err(Problem::Unreachable)
        );
        let merged = merge(vec![Err(Problem::Other("Too slow".into())), some()]).unwrap();
        assert!(merged.more);
        assert_eq!(merged.partial.as_deref(), Some("Too slow"));
    }

    #[test]
    fn tells_problems_apart() {
        let github = |stdout, stderr| parse_github("github.com", &out(stdout, stderr)).unwrap_err();
        assert_eq!(
            github(
                r#"{"message":"Bad credentials","status":"401"}"#,
                "gh: Bad credentials (HTTP 401)"
            ),
            Problem::SignedOut
        );
        assert_eq!(
            github(
                "",
                "To get started with GitHub CLI, please run:  gh auth login"
            ),
            Problem::SignedOut
        );
        assert_eq!(
            github(
                "",
                "error connecting to api.github.com\ncheck your internet connection or https://githubstatus.com"
            ),
            Problem::Unreachable
        );
        assert_eq!(
            github(
                "",
                r#"Post "https://api.github.com/graphql": dial tcp: lookup api.github.com: no such host"#
            ),
            Problem::Unreachable
        );
        assert_eq!(
            github("", "gh: Something went wrong (HTTP 502)"),
            Problem::Other("gh: Something went wrong (HTTP 502)".into())
        );
        assert_eq!(github("", ""), Problem::Other("It gave no answer".into()));

        let gitlab = |stdout, stderr| parse_gitlab("gitlab.com", &out(stdout, stderr)).unwrap_err();
        assert_eq!(
            gitlab(r#"{"data":{"currentUser":null}}"#, ""),
            Problem::SignedOut
        );
        assert_eq!(
            gitlab(
                "",
                "\n   ERROR\n\n  Get \"https://gitlab.com/api/graphql\": context deadline exceeded.\n"
            ),
            Problem::Unreachable
        );
        assert_eq!(
            gitlab(
                r#"{"errors":[{"message":"Query is too complex"}]}"#,
                "glab: Query is too complex"
            ),
            Problem::Other("Query is too complex".into())
        );
    }

    #[test]
    fn finds_the_hosts_of_gh() {
        let text = "github.com
  ✓ Logged in to github.com account ada (keyring)
  - Active account: true
  - Token: gho_************************************

  ✓ Logged in to github.com account work (keyring)
  - Active account: false

github.example.com
  X Failed to log in to github.example.com account ada (keyring)
  - The token in keyring is invalid.
";
        assert_eq!(parse_hosts(text), ["github.com", "github.example.com"]);
        assert!(
            parse_hosts(
                "You are not logged into any GitHub hosts. To log in, run: gh auth login\n"
            )
            .is_empty()
        );
    }

    #[test]
    fn finds_the_hosts_of_glab() {
        let text = "gitlab.com
  x gitlab.com: API call failed: 401 Unauthorized
  ✓ REST API Endpoint: https://gitlab.com/api/v4/
  ! No token found (checked config file, keyring, and environment variables).
gitlab.example.com:8443
  ✓ Logged in to gitlab.example.com:8443 as ada (keyring)
  ✓ Token found in operating system keyring: **************************
git.example.org
  x git.example.org: API call failed: context deadline exceeded

   ERROR

  x could not authenticate to one or more of the configured GitLab instances.
";
        assert_eq!(
            parse_hosts(text),
            ["gitlab.example.com:8443", "git.example.org"]
        );
    }

    #[test]
    fn an_update_of_glab_is_no_host() {
        // As up to 1.9x: https://gitlab.com/gitlab-org/cli
        let text = "gitlab.com
  ✓ Logged in to gitlab.com as ada (keyring)

A new version of glab has been released: 1.80.0 -> v1.140.0
https://gitlab.com/gitlab-org/cli/-/releases/v1.140.0
";
        assert_eq!(parse_hosts(text), ["gitlab.com"]);
    }

    #[test]
    fn tells_a_program_that_never_answers_from_a_missing_one() {
        let stalled = TimedOut {
            program: "glab".into(),
            limit: FORGE_TIMEOUT,
        };
        assert_eq!(no_output(&stalled.into()), Problem::Unreachable);
        let missing = run_output_within(FORGE_TIMEOUT, "no-such-program", [""; 0]);
        assert_eq!(no_output(&missing.unwrap_err()), Problem::NotInstalled);
    }
}
