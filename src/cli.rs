//! Command-line target parsing: `bs <number>` or `bs <url>`.

use anyhow::{Result, anyhow, bail};

/// Host name `--local` reviews are keyed under (also the first part of their worktree path).
pub const LOCAL_HOST: &str = "local";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum ForgeKind {
    GitLab,
    GitHub,
}

/// A fully resolved review target.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Target {
    pub kind: ForgeKind,
    pub host: String,
    /// `group/subgroup/project` on GitLab, `owner/repo` on GitHub.
    pub project: String,
    pub number: u64,
}

impl Target {
    pub fn key(&self) -> String {
        format!("{}/{}!{}", self.host, self.project, self.number)
    }
    pub fn project_key(&self) -> String {
        format!("{}/{}", self.host, self.project)
    }
    /// Whether it is in the project `project` on `host`, as a remote spells them.
    pub fn is_in(&self, host: &str, project: &str) -> bool {
        same_host(&self.host, host) && self.project.eq_ignore_ascii_case(project)
    }
    /// Ref holding the MR/PR head on the server (works for forks too).
    pub fn head_ref(&self) -> String {
        match self.kind {
            ForgeKind::GitLab => format!("refs/merge-requests/{}/head", self.number),
            ForgeKind::GitHub => format!("refs/pull/{}/head", self.number),
        }
    }
    pub fn label(&self) -> String {
        match self.kind {
            ForgeKind::GitLab => format!("!{}", self.number),
            ForgeKind::GitHub => format!("#{}", self.number),
        }
    }
}

/// Whether two host names are the same but for the port: a remote's may be for SSH, which says
/// nothing about the web's.
pub fn same_host(a: &str, b: &str) -> bool {
    let name = |host: &str| host.split(':').next().unwrap_or(host).to_lowercase();
    name(a) == name(b)
}

/// What the user typed.
#[derive(Debug, PartialEq, Eq)]
pub enum Arg {
    Number(u64),
    Url(Target),
}

pub fn parse_arg(s: &str) -> Result<Arg> {
    let s = s.trim();
    let num = s.trim_start_matches(['!', '#']);
    if let Ok(n) = num.parse::<u64>() {
        return Ok(Arg::Number(n));
    }
    parse_url(s).map(Arg::Url)
}

/// Parse a GitLab MR or GitHub PR URL.
pub fn parse_url(s: &str) -> Result<Target> {
    let url = url::Url::parse(s).map_err(|e| anyhow!("not an MR number or URL: {s} ({e})"))?;
    let host = url
        .host_str()
        .ok_or_else(|| anyhow!("URL has no host"))?
        .to_string();
    let host = match url.port() {
        Some(p) => format!("{host}:{p}"),
        None => host,
    };
    let segs: Vec<&str> = url
        .path_segments()
        .map(|s| s.filter(|x| !x.is_empty()).collect())
        .unwrap_or_default();

    // GitLab: <project path...>/-/merge_requests/<iid>[/...]
    if let Some(dash) = segs.iter().position(|s| *s == "-")
        && segs.get(dash + 1) == Some(&"merge_requests")
    {
        let number = segs
            .get(dash + 2)
            .and_then(|n| n.parse().ok())
            .ok_or_else(|| anyhow!("missing merge request number in URL"))?;
        if dash == 0 {
            bail!("missing project path in URL");
        }
        return Ok(Target {
            kind: ForgeKind::GitLab,
            host,
            project: segs[..dash].join("/"),
            number,
        });
    }
    // GitHub: <owner>/<repo>/pull/<n>[/...]
    if segs.len() >= 4 && segs[2] == "pull" {
        let number = segs[3]
            .parse()
            .map_err(|_| anyhow!("missing pull request number in URL"))?;
        return Ok(Target {
            kind: ForgeKind::GitHub,
            host,
            project: format!("{}/{}", segs[0], segs[1]),
            number,
        });
    }
    bail!("unrecognised MR/PR URL: {s}")
}

/// Parse a git remote URL into (host, project path).
pub fn parse_remote(remote: &str) -> Option<(String, String)> {
    let remote = remote.trim();
    let (host, path) = if let Ok(url) = url::Url::parse(remote) {
        if url.scheme() == "file" {
            return None;
        }
        let host = url.host_str()?.to_string();
        // ssh URLs carry the ssh port, which is not the web port; only keep http(s) ports.
        let host = match (url.scheme(), url.port()) {
            ("http" | "https", Some(p)) => format!("{host}:{p}"),
            _ => host,
        };
        (host, url.path().trim_start_matches('/').to_string())
    } else if let Some((user_host, path)) = remote.split_once(':') {
        // scp-like: git@host:group/project.git
        let host = user_host.rsplit('@').next()?.to_string();
        (host, path.to_string())
    } else {
        return None;
    };
    let path = path
        .trim_end_matches('/')
        .trim_end_matches(".git")
        .to_string();
    if path.is_empty() {
        return None;
    }
    Some((host, path))
}

/// Guess the forge from a host name; anything not GitHub is treated as GitLab.
pub fn kind_for_host(host: &str) -> ForgeKind {
    if host == "github.com" || host.ends_with(".github.com") || host.starts_with("github.") {
        ForgeKind::GitHub
    } else {
        ForgeKind::GitLab
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gitlab_url() {
        let t = parse_url("https://gitlab.example.com/group/sub/proj/-/merge_requests/1234/diffs")
            .unwrap();
        assert_eq!(t.kind, ForgeKind::GitLab);
        assert_eq!(t.host, "gitlab.example.com");
        assert_eq!(t.project, "group/sub/proj");
        assert_eq!(t.number, 1234);
    }

    #[test]
    fn github_url() {
        let t = parse_url("https://github.com/rust-lang/rust/pull/42#discussion_r1").unwrap();
        assert_eq!(t.kind, ForgeKind::GitHub);
        assert_eq!(t.project, "rust-lang/rust");
        assert_eq!(t.number, 42);
    }

    #[test]
    fn numbers() {
        assert_eq!(parse_arg("!12").unwrap(), Arg::Number(12));
        assert_eq!(parse_arg("#7").unwrap(), Arg::Number(7));
        assert_eq!(parse_arg("99").unwrap(), Arg::Number(99));
    }

    #[test]
    fn remotes() {
        assert_eq!(
            parse_remote("git@gitlab.com:group/proj.git"),
            Some(("gitlab.com".into(), "group/proj".into()))
        );
        assert_eq!(
            parse_remote("ssh://git@gitlab.example.com:2222/a/b/c.git"),
            Some(("gitlab.example.com".into(), "a/b/c".into()))
        );
        assert_eq!(
            parse_remote("https://github.com/o/r"),
            Some(("github.com".into(), "o/r".into()))
        );
    }
}
