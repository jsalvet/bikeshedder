//! What can go wrong with asking a service for lists.

use crate::util::TimedOut;

#[derive(Clone, Debug, PartialEq)]
pub enum SourceError {
    /// There is no `gh` or `glab`.
    NotInstalled,
    SignedOut,
    Unreachable,
    Other(String),
}

impl SourceError {
    /// Why a program didn't even get to say what is wrong.
    pub(super) fn of_run(e: &anyhow::Error) -> SourceError {
        let missing = e.chain().any(|c| {
            c.downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        });
        if missing {
            SourceError::NotInstalled
        } else if e.is::<TimedOut>() {
            SourceError::Unreachable
        } else {
            SourceError::Other(format!("{e:#}"))
        }
    }

    /// What went wrong, from the error in the answer and what the CLI said.
    pub(super) fn of_answer(error: Option<&str>, stderr: &str) -> SourceError {
        let said = stderr.to_lowercase();
        let says = |any: &[&str]| any.iter().any(|s| said.contains(s));
        if says(&[
            "http 401",
            "401 unauthorized",
            "bad credentials",
            "auth login",
        ]) {
            SourceError::SignedOut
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
            SourceError::Unreachable
        } else {
            let line = || {
                stderr
                    .lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty() && *l != "ERROR")
            };
            SourceError::Other(
                error
                    .or_else(line)
                    .unwrap_or("It gave no answer")
                    .to_string(),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{ReviewList, github, gitlab, output};
    use super::*;
    use crate::util::{FORGE_TIMEOUT, run_output_within};

    #[test]
    fn tells_problems_apart() {
        let from_github = |stdout, stderr| {
            github::parse("github.com", &ReviewList::Mine, &output(stdout, stderr)).unwrap_err()
        };
        assert_eq!(
            from_github(
                r#"{"message":"Bad credentials","status":"401"}"#,
                "gh: Bad credentials (HTTP 401)"
            ),
            SourceError::SignedOut
        );
        assert_eq!(
            from_github(
                "",
                "To get started with GitHub CLI, please run:  gh auth login"
            ),
            SourceError::SignedOut
        );
        assert_eq!(
            from_github(
                "",
                "error connecting to api.github.com\ncheck your internet connection or https://githubstatus.com"
            ),
            SourceError::Unreachable
        );
        assert_eq!(
            from_github(
                "",
                r#"Post "https://api.github.com/graphql": dial tcp: lookup api.github.com: no such host"#
            ),
            SourceError::Unreachable
        );
        assert_eq!(
            from_github("", "gh: Something went wrong (HTTP 502)"),
            SourceError::Other("gh: Something went wrong (HTTP 502)".into())
        );
        assert_eq!(
            from_github("", ""),
            SourceError::Other("It gave no answer".into())
        );

        let from_gitlab = |stdout, stderr| {
            gitlab::parse("gitlab.com", &ReviewList::Mine, &output(stdout, stderr)).unwrap_err()
        };
        assert_eq!(
            from_gitlab(r#"{"data":{"currentUser":null}}"#, ""),
            SourceError::SignedOut
        );
        assert_eq!(
            from_gitlab(
                "",
                "\n   ERROR\n\n  Get \"https://gitlab.com/api/graphql\": context deadline exceeded.\n"
            ),
            SourceError::Unreachable
        );
        assert_eq!(
            from_gitlab(
                r#"{"errors":[{"message":"Query is too complex"}]}"#,
                "glab: Query is too complex"
            ),
            SourceError::Other("Query is too complex".into())
        );
    }

    #[test]
    fn tells_a_program_that_never_answers_from_a_missing_one() {
        let stalled = TimedOut {
            program: "glab".into(),
            limit: FORGE_TIMEOUT,
        };
        assert_eq!(
            SourceError::of_run(&stalled.into()),
            SourceError::Unreachable
        );
        let missing = run_output_within(FORGE_TIMEOUT, "no-such-program", [""; 0]);
        assert_eq!(
            SourceError::of_run(&missing.unwrap_err()),
            SourceError::NotInstalled
        );
    }
}
