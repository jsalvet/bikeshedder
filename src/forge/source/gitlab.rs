//! Lists of merge requests, from GitLab.

use super::{
    LIMIT, Limit, ListResult, Output, ReviewList, ReviewSummary, SourceError, graphql, quoted,
    read_lists,
};
use crate::cli::{ForgeKind, Target};
use crate::forge::{parse_time, s};

/// How many projects to ask for in one request. It takes no more.
pub(super) const PROJECTS_AT_ONCE: usize = 50;

pub(super) fn list(host: &str, list: &ReviewList) -> Result<ListResult, SourceError> {
    let ask = |states| graphql(ForgeKind::GitLab, host, &query(list, states));
    let mut out = ask(true)?;
    if out.stdout.contains("\"errors\"") && out.stdout.contains("reviewStates") {
        out = ask(false)?;
    }
    parse(host, list, &out)
}

fn limit(list: &ReviewList) -> Limit {
    match list {
        ReviewList::ForReview | ReviewList::Mine => Limit::Newest(LIMIT),
        ReviewList::Projects(_) => Limit::NewestOfEach(LIMIT),
        ReviewList::Member => Limit::MostActive {
            projects: LIMIT,
            reviews: LIMIT,
        },
    }
}

/// The query for a list, as `github::query` has it. Being a reviewer outlasts the review on GitLab, so
/// `states` asks for those still to do, as its own "Review requested" list does. Older versions
/// don't know that argument.
fn query(list: &ReviewList, states: bool) -> String {
    let reviews = "pageInfo { hasNextPage } nodes { iid title draft createdAt sourceBranch targetBranch author { username } project { fullPath } }";
    let args = format!("state: opened, sort: CREATED_DESC, first: {LIMIT}");
    let projects_query = |which: &str| {
        format!(
            "query {{ currentUser {{ username }} projects({which}) {{ pageInfo {{ hasNextPage }} nodes {{ archived list: mergeRequests({args}) {{ {reviews} }} }} }} }}"
        )
    };
    match list {
        ReviewList::ForReview => {
            let states = if states {
                ", reviewStates: [UNREVIEWED, REVIEW_STARTED, UNAPPROVED]"
            } else {
                ""
            };
            format!(
                "query {{ currentUser {{ list: reviewRequestedMergeRequests({args}{states}) {{ {reviews} }} }} }}"
            )
        }
        ReviewList::Mine => format!(
            "query {{ currentUser {{ list: authoredMergeRequests({args}) {{ {reviews} }} }} }}"
        ),
        ReviewList::Projects(projects) => {
            let paths: Vec<String> = projects.iter().map(|p| quoted(p)).collect();
            projects_query(&format!(
                "fullPaths: [{}], first: {PROJECTS_AT_ONCE}",
                paths.join(", ")
            ))
        }
        ReviewList::Member => projects_query(&format!(
            "membership: true, sort: \"latest_activity_desc\", first: {LIMIT}"
        )),
    }
}

pub(super) fn parse(
    host: &str,
    list: &ReviewList,
    out: &Output,
) -> Result<ListResult, SourceError> {
    read_lists(out, limit(list), |mr| ReviewSummary {
        // GitLab writes the number as a string.
        target: Target {
            kind: ForgeKind::GitLab,
            host: host.into(),
            project: s(&mr["project"], "fullPath"),
            number: s(mr, "iid").parse().unwrap_or(0),
        },
        title: s(mr, "title"),
        author: s(&mr["author"], "username"),
        source_branch: s(mr, "sourceBranch"),
        target_branch: s(mr, "targetBranch"),
        created_at: parse_time(mr["createdAt"].as_str()),
        draft: mr["draft"].as_bool() == Some(true),
    })
}

#[cfg(test)]
mod tests {
    use super::super::output;
    use super::*;

    #[test]
    fn reads_merge_requests() {
        let answer = parse(
            "gitlab.example.com",
            &ReviewList::ForReview,
            &output(
                r#"{"data":{"currentUser":{"list":{"pageInfo":{"hasNextPage":false},"nodes":[
                    {"iid":"42","title":"Draft: Pay\n  out","draft":true,"createdAt":"2026-12-01T10:00:00Z","sourceBranch":"pay-out","targetBranch":"release","author":{"username":"bob"},"project":{"fullPath":"group/sub/proj"}}]}}}}"#,
                "",
            ),
        )
        .unwrap();
        assert_eq!(answer.more_than, None);
        assert_eq!(
            answer.reviews[0].target.key(),
            "gitlab.example.com/group/sub/proj!42"
        );
        assert_eq!(answer.reviews[0].target.kind, ForgeKind::GitLab);
        assert!(answer.reviews[0].draft);
        assert_eq!(answer.reviews[0].source_branch, "pay-out");
        assert_eq!(answer.reviews[0].target_branch, "release");
        assert_eq!(answer.reviews[0].title, "Draft: Pay out", "on one line");
    }

    #[test]
    fn projects_that_are_all_gone_are_no_problem() {
        let gone = r#"{"data":{"currentUser":{"username":"ada"},"projects":{"nodes":[]}}}"#;
        let list = ReviewList::Projects(vec!["o/gone".into()]);
        assert_eq!(
            parse("gitlab.com", &list, &output(gone, "")),
            Ok(ListResult::default())
        );
    }

    #[test]
    fn asks_for_the_projects_by_name() {
        let projects = ["group/app", "a/\"b"].map(String::from).to_vec();
        assert!(
            query(&ReviewList::Projects(projects), true)
                .contains(r#"fullPaths: ["group/app", "a/\"b"]"#)
        );
    }

    #[test]
    fn older_versions_are_asked_without_states() {
        assert!(query(&ReviewList::ForReview, true).contains("reviewStates"));
        assert!(!query(&ReviewList::ForReview, false).contains("reviewStates"));
    }
}
