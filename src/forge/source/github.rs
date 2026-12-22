//! Lists of pull requests, from GitHub.

use super::{
    LIMIT, Limit, ListResult, Output, Renamed, ReviewList, ReviewSummary, SourceError, graphql,
    quoted, read_lists,
};
use crate::cli::{ForgeKind, Target};
use crate::forge::{parse_time, s};
use serde_json::Value;

/// How many projects to ask for in one request. It runs out of time with many large ones.
pub(super) const PROJECTS_AT_ONCE: usize = 10;
/// For `Member`, which asks for all repositories at once, it has no time for more of each.
const PER_REPOSITORY: usize = 30;
/// How many projects to ask for the names of in one request.
const NAMES_AT_ONCE: usize = 100;

pub(super) fn list(host: &str, list: &ReviewList) -> Result<ListResult, SourceError> {
    parse(host, list, &graphql(ForgeKind::GitHub, host, &query(list))?)
}

/// Which of `projects` have another name by now.
pub(super) fn renamed(host: &str, projects: &[String]) -> Vec<Renamed> {
    let names = |some: &[String]| {
        let query = projects_query(some, "nameWithOwner");
        let answer = graphql(ForgeKind::GitHub, host, &query);
        answer.map_or_else(|_| vec![], |out| parse_renamed(some, &out.stdout))
    };
    projects.chunks(NAMES_AT_ONCE).flat_map(names).collect()
}

fn limit(list: &ReviewList) -> Limit {
    match list {
        ReviewList::ForReview | ReviewList::Mine => Limit::Newest(LIMIT),
        ReviewList::Projects(_) => Limit::NewestOfEach(LIMIT),
        ReviewList::Member => Limit::MostActive {
            projects: LIMIT,
            reviews: PER_REPOSITORY,
        },
    }
}

/// The query for a list. It calls every list of reviews in it `list`, for `read_lists` to find.
fn query(list: &ReviewList) -> String {
    let reviews = "pageInfo { hasNextPage } nodes { ... on PullRequest { number title isDraft createdAt headRefName baseRefName author { login } repository { nameWithOwner } } }";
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
        ReviewList::ForReview => search("review-requested:@me"),
        ReviewList::Mine => search("author:@me"),
        ReviewList::Member => {
            let who = "[OWNER, COLLABORATOR, ORGANIZATION_MEMBER]";
            let list = list_of(PER_REPOSITORY);
            format!(
                "query {{ viewer {{ projects: repositories(first: {LIMIT}, affiliations: {who}, ownerAffiliations: {who}, orderBy: {{field: PUSHED_AT, direction: DESC}}) {{ pageInfo {{ hasNextPage }} nodes {{ {list} }} }} }} }}"
            )
        }
        ReviewList::Projects(projects) => projects_query(projects, &list_of(LIMIT)),
    }
}

/// The query for `fields` of each of `projects`, as `project0` and so on.
fn projects_query(projects: &[String], fields: &str) -> String {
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

pub(super) fn parse(
    host: &str,
    list: &ReviewList,
    out: &Output,
) -> Result<ListResult, SourceError> {
    read_lists(out, limit(list), |pr| ReviewSummary {
        target: Target {
            kind: ForgeKind::GitHub,
            host: host.into(),
            project: s(&pr["repository"], "nameWithOwner"),
            number: pr["number"].as_u64().unwrap_or(0),
        },
        title: s(pr, "title"),
        author: s(&pr["author"], "login"),
        source_branch: s(pr, "headRefName"),
        target_branch: s(pr, "baseRefName"),
        created_at: parse_time(pr["createdAt"].as_str()),
        draft: pr["isDraft"].as_bool() == Some(true),
    })
}

/// Which of `projects` the answer to `projects_query` has under another name.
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

#[cfg(test)]
mod tests {
    use super::super::output;
    use super::*;

    #[test]
    fn reads_pull_requests() {
        let answer = parse(
            "github.com",
            &ReviewList::ForReview,
            &output(
                r#"{"data":{"list":{"pageInfo":{"hasNextPage":true},"nodes":[
                    {"number":128,"title":"Show moved code","isDraft":false,"createdAt":"2026-12-01T10:00:00Z","headRefName":"moved-code","baseRefName":"main","author":{"login":"ada"},"repository":{"nameWithOwner":"acme/app"}},
                    {"number":7,"title":"Try it","isDraft":true,"createdAt":"2026-11-01T10:00:00Z","author":null,"repository":{"nameWithOwner":"acme/lib"}}]}}}"#,
                "",
            ),
        )
        .unwrap();
        assert_eq!(answer.more_than, Some(Limit::Newest(100)));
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
        assert_eq!(
            (a.source_branch.as_str(), a.target_branch.as_str()),
            ("moved-code", "main")
        );
        assert_eq!(a.created_at.to_rfc3339(), "2026-12-01T10:00:00+00:00");
        assert_eq!(
            (b.author.as_str(), b.draft),
            ("", true),
            "the author's account is gone"
        );
    }

    #[test]
    fn nothing_waiting_is_no_problem() {
        let answer = parse(
            "github.com",
            &ReviewList::ForReview,
            &output(
                r#"{"data":{"list":{"pageInfo":{"hasNextPage":false},"nodes":[]}}}"#,
                "",
            ),
        )
        .unwrap();
        assert_eq!(answer, ListResult::default());
    }

    #[test]
    fn keeps_what_came_along_with_an_error() {
        let answer = parse(
            "github.com",
            &ReviewList::ForReview,
            &output(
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
        let answer = parse(
            "github.com",
            &ReviewList::Projects(vec![]),
            &output(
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
        assert_eq!(answer.more_than, Some(Limit::NewestOfEach(100)));
        assert_eq!(answer.partial, None, "a project that is gone is no problem");
    }

    #[test]
    fn projects_that_are_all_gone_are_no_problem() {
        let gone = r#"{"data":{"project0":null},"errors":[{"type":"NOT_FOUND","path":["project0"],"message":"Could not resolve"}]}"#;
        let list = ReviewList::Projects(vec!["o/gone".into()]);
        assert_eq!(
            parse("github.com", &list, &output(gone, "gh: Could not resolve")),
            Ok(ListResult::default())
        );
    }

    #[test]
    fn asks_for_the_projects_by_name() {
        let projects = ["group/app", "a/\"b"].map(String::from).to_vec();
        let query = query(&ReviewList::Projects(projects));
        assert!(
            query.contains(r#"project0: repository(owner: "group", name: "app")"#)
                && query.contains(r#"project1: repository(owner: "a", name: "\"b")"#),
            "{query}"
        );
    }

    #[test]
    fn finds_what_was_renamed() {
        let projects = ["acme/old", "Acme/Lib", "acme/gone"].map(String::from);
        assert!(
            projects_query(&projects, "nameWithOwner")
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
}
