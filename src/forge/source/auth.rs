//! Where the user is signed in, as `gh` and `glab` say it.

use super::{SourceError, run};
use crate::cli::ForgeKind;
use std::time::Duration;

/// How long to wait for `gh` and `glab` to say where the user is signed in. `glab` checks the hosts
/// in turn and gives each half a minute.
const STATUS_TIMEOUT: Duration = Duration::from_secs(300);

/// The hosts of a kind that the user is signed in to.
pub(super) fn hosts(kind: ForgeKind) -> Result<Vec<String>, SourceError> {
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
