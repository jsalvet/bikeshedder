use super::*;
use crate::util::{run_bytes, run_output};
use anyhow::{Context as _, anyhow, bail};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

pub struct GitHub {
    target: Target,
    owner: String,
    repo: String,
    me: OnceLock<User>,
    pr_node_id: Mutex<Option<String>>,
    /// Conditional-request cache for `change_marker`: endpoint -> (ETag, digest).
    etags: Mutex<HashMap<String, (String, String)>>,
    /// Comments updated since this time are part of the change marker (set once).
    since: OnceLock<String>,
    /// The PR's head commit as of the last load; the change marker watches its CI.
    head_sha: Mutex<String>,
    /// The PR's `author_association`, for the author's profile.
    author_association: Mutex<String>,
}

const THREADS_QUERY: &str = r#"
query($owner: String!, $name: String!, $number: Int!, $endCursor: String) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      reviewThreads(first: 50, after: $endCursor) {
        pageInfo { hasNextPage endCursor }
        nodes {
          id isResolved isOutdated path line originalLine startLine originalStartLine diffSide startDiffSide
          comments(first: 100) {
            nodes {
              id databaseId body createdAt
              author { login __typename avatarUrl url }
              pullRequestReview { id state }
              commit { oid }
              originalCommit { oid }
            }
          }
        }
      }
    }
  }
}"#;

/// The PR's changed files with the current user's "Viewed" mark on each.
const FILES_QUERY: &str = r#"
query($owner: String!, $name: String!, $number: Int!, $endCursor: String) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      files(first: 100, after: $endCursor) {
        pageInfo { hasNextPage endCursor }
        nodes { path viewerViewedState }
      }
    }
  }
}"#;

impl GitHub {
    pub fn new(target: Target) -> Self {
        let (owner, repo) = target
            .project
            .split_once('/')
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .unwrap_or_default();
        Self {
            target,
            owner,
            repo,
            me: OnceLock::new(),
            pr_node_id: Mutex::new(None),
            etags: Mutex::new(HashMap::new()),
            since: OnceLock::new(),
            head_sha: Mutex::new(String::new()),
            author_association: Mutex::new(String::new()),
        }
    }

    /// A digest of `endpoint`'s answer, asked with `If-None-Match` so an unchanged answer
    /// is a `304`, which GitHub doesn't count against the rate limit. `digest` reduces the
    /// JSON to what matters, so noise (a repository's push time) doesn't count as a change.
    fn conditional_digest(&self, endpoint: &str, digest: fn(&Value) -> String) -> Result<String> {
        let cached = self.etags.lock().unwrap().get(endpoint).cloned();
        let mut args = vec![
            "api".to_string(),
            "--hostname".into(),
            self.target.host.clone(),
            "--include".into(),
        ];
        if let Some((etag, _)) = &cached {
            args.push("-H".into());
            args.push(format!("If-None-Match: {etag}"));
        }
        args.push(endpoint.to_string());
        let out = run_output("gh", &args)?;
        let resp = HttpResponse::parse(&out.stdout).ok_or_else(|| {
            anyhow!(
                "unexpected answer from {endpoint}: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )
        })?;
        log::debug!("change check {endpoint}: HTTP {}", resp.status);
        match resp.status {
            304 => cached
                .map(|(_, d)| d)
                .ok_or_else(|| anyhow!("{endpoint}: 304 without an earlier answer")),
            200..=299 => {
                let value: Value = serde_json::from_str(&resp.body)
                    .with_context(|| format!("unexpected response from {endpoint}"))?;
                let d = digest(&value);
                if let Some(etag) = resp.etag {
                    self.etags
                        .lock()
                        .unwrap()
                        .insert(endpoint.to_string(), (etag, d.clone()));
                }
                Ok(d)
            }
            status => bail!(
                "{endpoint}: HTTP {status}: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        }
    }

    fn repo_path(&self, rest: &str) -> String {
        format!("repos/{}/{}{}", self.owner, self.repo, rest)
    }

    fn api(&self, method: &str, endpoint: &str, body: Option<&Value>) -> Result<Value> {
        let mut args = vec![
            "api",
            "--hostname",
            &self.target.host,
            "-X",
            method,
            endpoint,
        ];
        let input = match body {
            Some(b) => {
                args.extend(["--input", "-"]);
                Some(serde_json::to_vec(b)?)
            }
            None => None,
        };
        let out = run_bytes("gh", &args, None, input.as_deref())?;
        if out.iter().all(|b| b.is_ascii_whitespace()) {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&out).with_context(|| format!("unexpected response from {endpoint}"))
    }

    fn get_all(&self, endpoint: &str) -> Result<Vec<Value>> {
        let sep = if endpoint.contains('?') { '&' } else { '?' };
        let endpoint = format!("{endpoint}{sep}per_page=100");
        let out = run_bytes(
            "gh",
            [
                "api",
                "--hostname",
                &self.target.host,
                "--paginate",
                "--slurp",
                &endpoint,
            ],
            None,
            None,
        )?;
        let pages: Value = serde_json::from_slice(&out)?;
        Ok(pages
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|p| p.as_array().cloned().unwrap_or_default())
            .collect())
    }

    fn graphql(&self, query: &str, vars: Value) -> Result<Value> {
        let body = json!({ "query": query, "variables": vars });
        let v = self.api("POST", "graphql", Some(&body))?;
        if let Some(errs) = v
            .get("errors")
            .and_then(Value::as_array)
            .filter(|e| !e.is_empty())
        {
            bail!(
                "GitHub GraphQL error: {}",
                errs.iter()
                    .map(|e| s(e, "message"))
                    .collect::<Vec<_>>()
                    .join("; ")
            );
        }
        Ok(v.get("data").cloned().unwrap_or(Value::Null))
    }

    /// Every node of the PR's `connection`, following its pages (GraphQL).
    fn pr_connection(&self, query: &str, connection: &str) -> Result<Vec<Value>> {
        let mut out = vec![];
        let mut cursor: Option<String> = None;
        loop {
            let data = self.graphql(query, json!({ "owner": self.owner, "name": self.repo, "number": self.target.number, "endCursor": cursor }))?;
            let page = &data["repository"]["pullRequest"][connection];
            out.extend(page["nodes"].as_array().into_iter().flatten().cloned());
            if page["pageInfo"]["hasNextPage"].as_bool() == Some(true) {
                cursor = page["pageInfo"]["endCursor"].as_str().map(str::to_string);
            } else {
                return Ok(out);
            }
        }
    }

    /// All review threads of the PR.
    fn review_threads(&self) -> Result<Vec<Value>> {
        self.pr_connection(THREADS_QUERY, "reviewThreads")
    }

    /// The current user's "Viewed" marks, path -> viewed. GitHub's `DISMISSED` (changed
    /// since it was marked) counts as not viewed, as it does in the web UI.
    fn viewed_files(&self) -> Result<HashMap<String, bool>> {
        Ok(viewed_map(&self.pr_connection(FILES_QUERY, "files")?))
    }

    fn me(&self) -> Result<User> {
        if let Some(u) = self.me.get() {
            return Ok(u.clone());
        }
        let u = user(&self.api("GET", "user", None)?);
        let _ = self.me.set(u.clone());
        Ok(u)
    }

    fn pr_node_id(&self) -> Result<String> {
        if let Some(id) = self.pr_node_id.lock().unwrap().clone() {
            return Ok(id);
        }
        let pr = self.api(
            "GET",
            &self.repo_path(&format!("/pulls/{}", self.target.number)),
            None,
        )?;
        let id = s(&pr, "node_id");
        *self.pr_node_id.lock().unwrap() = Some(id.clone());
        Ok(id)
    }

    /// The current user's pending review id (GraphQL node id), creating one if asked.
    fn pending_review(&self, create: bool) -> Result<Option<(String, u64)>> {
        let me = self.me()?;
        for r in self.get_all(&self.repo_path(&format!("/pulls/{}/reviews", self.target.number)))? {
            if s(&r, "state") == "PENDING"
                && r.get("user").map(|u| s(u, "login")) == Some(me.username.clone())
            {
                return Ok(Some((
                    s(&r, "node_id"),
                    r.get("id").and_then(Value::as_u64).unwrap_or(0),
                )));
            }
        }
        if !create {
            return Ok(None);
        }
        let data = self.graphql(
            "mutation($pr: ID!) { addPullRequestReview(input: {pullRequestId: $pr}) { pullRequestReview { id databaseId } } }",
            json!({ "pr": self.pr_node_id()? }),
        )?;
        let r = &data["addPullRequestReview"]["pullRequestReview"];
        Ok(Some((
            s(r, "id"),
            r.get("databaseId").and_then(Value::as_u64).unwrap_or(0),
        )))
    }

    fn side(old: Option<u32>, new: Option<u32>) -> (&'static str, u32) {
        match (old, new) {
            (_, Some(n)) => ("RIGHT", n),
            (Some(o), None) => ("LEFT", o),
            _ => ("RIGHT", 1),
        }
    }
}

fn user(v: &Value) -> User {
    let login = s(v, "login");
    let bot = s(v, "type") == "Bot" || s(v, "__typename") == "Bot" || login.ends_with("[bot]");
    // REST names the fields `avatar_url`/`html_url`, GraphQL `avatarUrl`/`url`.
    let either = |a: &str, b: &str| {
        Some(s(v, a))
            .filter(|x| !x.is_empty())
            .unwrap_or_else(|| s(v, b))
    };
    User {
        name: login.clone(),
        id: login.clone(),
        username: login,
        bot,
        avatar_url: either("avatar_url", "avatarUrl"),
        web_url: either("html_url", "url"),
    }
}

/// A profile from `users/:login` and the PR's `author_association`.
fn profile(u: &Value, association: &str) -> Profile {
    let text = |k: &str| Some(s(u, k).trim().to_string()).filter(|t| !t.is_empty());
    let role = match association {
        "OWNER" => Some("Owner"),
        "MEMBER" => Some("Member"),
        "COLLABORATOR" => Some("Collaborator"),
        "CONTRIBUTOR" => Some("Contributor"),
        "FIRST_TIME_CONTRIBUTOR" => Some("First-time contributor"),
        "FIRST_TIMER" => Some("First contribution on GitHub"),
        _ => None,
    };
    Profile {
        name: text("name"),
        role: role.map(String::from),
        status: None,
        details: [text("company"), text("location")]
            .into_iter()
            .flatten()
            .collect(),
        bio: text("bio"),
        joined: text("created_at").map(|d| d.chars().take(10).collect()),
    }
}

/// A `gh api --include` answer: status line, headers, blank line, body.
struct HttpResponse {
    status: u16,
    etag: Option<String>,
    body: String,
}

impl HttpResponse {
    fn parse(out: &[u8]) -> Option<Self> {
        let text = String::from_utf8_lossy(out);
        let (head, body) = match text.find("\r\n\r\n") {
            Some(i) => (&text[..i], &text[i + 4..]),
            None => match text.find("\n\n") {
                Some(i) => (&text[..i], &text[i + 2..]),
                None => (&text[..], ""),
            },
        };
        let mut lines = head.lines();
        let status = lines.next()?.split_whitespace().nth(1)?.parse().ok()?;
        let etag = lines.find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim()
                .eq_ignore_ascii_case("etag")
                .then(|| v.trim().to_string())
        });
        Some(Self {
            status,
            etag,
            body: body.to_string(),
        })
    }
}

/// `files` nodes (`path`, `viewerViewedState`) as path -> viewed.
fn viewed_map(files: &[Value]) -> HashMap<String, bool> {
    files
        .iter()
        .map(|f| {
            (
                s(f, "path"),
                f["viewerViewedState"].as_str() == Some("VIEWED"),
            )
        })
        .collect()
}

/// What a refresh would show of the PR itself: new commits, title/body edits, state, and
/// `updated_at`, which reviews and comments bump.
fn pr_digest(pr: &Value) -> String {
    format!(
        "{}|{}|{}|{}|{}",
        s(pr, "updated_at"),
        s(&pr["head"], "sha"),
        s(pr, "state"),
        pr["draft"],
        crate::util::short_hash(&format!("{}{}", s(pr, "title"), s(pr, "body")))
    )
}

/// The ids and update times of a list (comments, reviews): new, edited and deleted items.
fn list_digest(items: &Value) -> String {
    let parts: Vec<String> = items
        .as_array()
        .into_iter()
        .flatten()
        .map(|i| format!("{}@{}{}", i["id"], s(i, "updated_at"), s(i, "submitted_at")))
        .collect();
    crate::util::short_hash(&parts.join(","))
}

/// One CI state for the head commit from its commit statuses and check runs: "failure" if
/// anything failed, else "pending" if anything is still running, else "success"; `None`
/// when there is no CI at all.
fn ci_state(status: Option<&Value>, runs: Option<&Value>) -> Option<String> {
    let mut states: Vec<&str> = vec![];
    // The combined status says "pending" when there are no statuses at all.
    if let Some(st) = status.filter(|st| st["total_count"].as_u64().unwrap_or(0) > 0) {
        states.push(match st["state"].as_str() {
            Some("failure" | "error") => "failure",
            Some("success") => "success",
            _ => "pending",
        });
    }
    for run in runs
        .and_then(|r| r["check_runs"].as_array())
        .into_iter()
        .flatten()
    {
        states.push(if run["status"].as_str() != Some("completed") {
            "pending"
        } else {
            match run["conclusion"].as_str() {
                Some("failure" | "timed_out" | "action_required" | "startup_failure") => "failure",
                Some("cancelled") => continue,
                _ => "success",
            }
        });
    }
    ["failure", "pending", "success"]
        .into_iter()
        .find(|s| states.contains(s))
        .map(str::to_string)
}

/// When `me` last reviewed the PR, and the commit they reviewed. GitHub wraps every reply to
/// a thread in a review of its own, often on another commit than the one last reviewed, so
/// a review holding nothing but replies doesn't count.
fn last_review(reviews: &[Value], threads: &[Value], me: &str) -> Option<(DateTime<Utc>, String)> {
    // Reviews that opened a thread.
    let opened: HashSet<&str> = threads
        .iter()
        .filter_map(|t| t["comments"]["nodes"][0]["pullRequestReview"]["id"].as_str())
        .collect();
    reviews
        .iter()
        .filter(|r| r["user"]["login"].as_str() == Some(me))
        .filter(|r| match r["state"].as_str() {
            Some("PENDING") => false,
            Some("COMMENTED") => {
                !s(r, "body").trim().is_empty()
                    || r["node_id"].as_str().is_some_and(|id| opened.contains(id))
            }
            _ => true,
        })
        .map(|r| (parse_time(r["submitted_at"].as_str()), s(r, "commit_id")))
        .max_by_key(|(t, _)| *t)
}

impl Forge for GitHub {
    fn kind(&self) -> ForgeKind {
        ForgeKind::GitHub
    }
    fn target(&self) -> &Target {
        &self.target
    }

    fn load(&self) -> Result<Snapshot> {
        let n = self.target.number;
        // The requests are independent (the commit status only needs the PR), so they run at once.
        let (me, pr_res, reviews_res, comments_res, threads_res, viewed_res) =
            std::thread::scope(|sc| {
                let me = sc.spawn(|| self.me());
                let pr = sc.spawn(|| {
                    let pr = self.api("GET", &self.repo_path(&format!("/pulls/{n}")), None)?;
                    let head_sha = s(&pr["head"], "sha");
                    // Commit statuses (external CI) and check runs (GitHub Actions) are separate APIs.
                    let (status, runs) = std::thread::scope(|sc| {
                        let status = sc.spawn(|| {
                            self.api(
                                "GET",
                                &self.repo_path(&format!("/commits/{head_sha}/status")),
                                None,
                            )
                            .ok()
                        });
                        let runs = sc.spawn(|| {
                            self.api(
                                "GET",
                                &self.repo_path(&format!(
                                    "/commits/{head_sha}/check-runs?per_page=100"
                                )),
                                None,
                            )
                            .ok()
                        });
                        (join(status), join(runs))
                    });
                    anyhow::Ok((pr, ci_state(status.as_ref(), runs.as_ref())))
                });
                let reviews =
                    sc.spawn(|| self.get_all(&self.repo_path(&format!("/pulls/{n}/reviews"))));
                let comments =
                    sc.spawn(|| self.get_all(&self.repo_path(&format!("/issues/{n}/comments"))));
                let threads = sc.spawn(|| self.review_threads());
                let viewed = sc.spawn(|| self.viewed_files());
                (
                    join(me),
                    join(pr),
                    join(reviews),
                    join(comments),
                    join(threads),
                    join(viewed),
                )
            });
        // Viewed marks are a nicety: without them the local ones stay as they are.
        let viewed = viewed_res
            .inspect_err(|e| log::warn!("reading viewed files failed: {e:#}"))
            .ok();
        let me = me?;
        let (pr, status) = pr_res?;
        *self.pr_node_id.lock().unwrap() = Some(s(&pr, "node_id"));
        let head_sha = s(&pr["head"], "sha");
        *self.head_sha.lock().unwrap() = head_sha.clone();
        *self.author_association.lock().unwrap() = s(&pr, "author_association");
        let base_tip = s(&pr["base"], "sha");

        let reviews = reviews_res?;
        let mut approved: Vec<(String, User)> = vec![];
        let threads = threads_res?;
        let (my_last_review, my_last_review_sha) =
            last_review(&reviews, &threads, &me.username).unzip();
        for r in &reviews {
            let state = s(r, "state");
            let u = user(r.get("user").unwrap_or(&Value::Null));
            if matches!(
                state.as_str(),
                "APPROVED" | "CHANGES_REQUESTED" | "DISMISSED"
            ) {
                approved.retain(|(login, _)| *login != u.username);
                if state == "APPROVED" {
                    approved.push((u.username.clone(), u.clone()));
                }
            }
        }

        let mut discussions = Vec::new();
        // General conversation.
        for c in comments_res? {
            discussions.push(Discussion {
                id: format!("issue-{}", c.get("id").and_then(Value::as_u64).unwrap_or(0)),
                notes: vec![Note {
                    id: c.get("id").map(|i| i.to_string()).unwrap_or_default(),
                    author: user(c.get("user").unwrap_or(&Value::Null)),
                    body: s(&c, "body"),
                    created_at: parse_time(c.get("created_at").and_then(Value::as_str)),
                    system: false,
                    pending: false,
                    suggestion_ids: vec![],
                }],
                resolvable: false,
                resolved: false,
                anchor: None,
                outdated: false,
                draft_only: false,
            });
        }
        for t in &threads {
            let comments: Vec<&Value> = t["comments"]["nodes"]
                .as_array()
                .into_iter()
                .flatten()
                .collect();
            let notes: Vec<Note> = comments
                .iter()
                .map(|c| Note {
                    id: c
                        .get("databaseId")
                        .map(|i| i.to_string())
                        .unwrap_or_default(),
                    author: user(c.get("author").unwrap_or(&Value::Null)),
                    body: s(c, "body"),
                    created_at: parse_time(c.get("createdAt").and_then(Value::as_str)),
                    system: false,
                    pending: c["pullRequestReview"]["state"].as_str() == Some("PENDING"),
                    suggestion_ids: vec![],
                })
                .collect();
            let side_right = t["diffSide"].as_str() != Some("LEFT");
            let line = line_no(t, "line").or_else(|| line_no(t, "originalLine"));
            let start = line_no(t, "startLine").or_else(|| line_no(t, "originalStartLine"));
            let path = s(t, "path");
            // An outdated thread's line is on the commit it was written on.
            let commit_field = if line_no(t, "line").is_some() {
                "commit"
            } else {
                "originalCommit"
            };
            let commit = comments
                .first()
                .map(|c| s(&c[commit_field], "oid"))
                .unwrap_or_default();
            let (old_line, new_line) = if side_right {
                (None, line)
            } else {
                (line, None)
            };
            let start = start.map(|st| {
                if t["startDiffSide"].as_str() == Some("LEFT") {
                    (Some(st), None)
                } else {
                    (None, Some(st))
                }
            });
            let draft_only = !notes.is_empty() && notes.iter().all(|n| n.pending);
            discussions.push(Discussion {
                id: s(t, "id"),
                notes,
                resolvable: true,
                resolved: t["isResolved"].as_bool().unwrap_or(false),
                anchor: Some(Anchor {
                    old_path: path.clone(),
                    new_path: path,
                    old_line,
                    new_line,
                    start,
                    head_sha: commit,
                    base_sha: String::new(),
                    start_sha: String::new(),
                }),
                outdated: t["isOutdated"].as_bool().unwrap_or(false),
                draft_only,
            });
        }

        let pipeline_status = status;

        Ok(Snapshot {
            info: MrInfo {
                title: s(&pr, "title"),
                description: s(&pr, "body"),
                author: user(pr.get("user").unwrap_or(&Value::Null)),
                source_branch: s(&pr["head"], "ref"),
                target_branch: s(&pr["base"], "ref"),
                web_url: s(&pr, "html_url"),
                state: if pr["merged"].as_bool() == Some(true) {
                    "merged".into()
                } else {
                    s(&pr, "state")
                },
                draft: pr["draft"].as_bool().unwrap_or(false),
                head_sha,
                // The session replaces this with the real merge base once commits are local.
                base_sha: base_tip.clone(),
                start_sha: base_tip,
                pipeline_status,
                approved_by: approved.into_iter().map(|(_, u)| u).collect(),
                head_ref: self.target.head_ref(),
                fork: is_fork(&pr["head"]["repo"]["id"], &pr["base"]["repo"]["id"]),
            },
            versions: vec![],
            discussions,
            me,
            generated: vec![],
            my_last_review,
            my_last_review_sha,
            supports_request_changes: true,
            viewed,
        })
    }

    /// Conditional requests, all free when nothing changed: the PR, its reviews, the code
    /// and general comments updated since this window opened, and the head commit's CI. Resolving a thread
    /// shows only in GraphQL; the periodic full refresh picks that up.
    fn change_marker(&self) -> Result<Option<String>> {
        let n = self.target.number;
        let since = self.since.get_or_init(|| {
            (Utc::now() - chrono::Duration::minutes(10))
                .format("%Y-%m-%dT%H:%M:%SZ")
                .to_string()
        });
        let mut endpoints: Vec<(String, fn(&Value) -> String)> = vec![
            (self.repo_path(&format!("/pulls/{n}")), pr_digest),
            (
                self.repo_path(&format!("/pulls/{n}/reviews?per_page=100")),
                list_digest,
            ),
            (
                self.repo_path(&format!("/pulls/{n}/comments?since={since}&per_page=100")),
                list_digest,
            ),
            (
                self.repo_path(&format!("/issues/{n}/comments?since={since}&per_page=100")),
                list_digest,
            ),
        ];
        // CI of the head commit, reduced to failure / pending / success so that a running
        // job's progress doesn't count as a change. Free once CI is done (304s).
        let sha = self.head_sha.lock().unwrap().clone();
        if !sha.is_empty() {
            endpoints.push((self.repo_path(&format!("/commits/{sha}/status")), |v| {
                ci_state(Some(v), None).unwrap_or_default()
            }));
            endpoints.push((
                self.repo_path(&format!("/commits/{sha}/check-runs?per_page=100")),
                |v| ci_state(None, Some(v)).unwrap_or_default(),
            ));
        }
        let digests = std::thread::scope(|sc| {
            let handles: Vec<_> = endpoints
                .iter()
                .map(|(e, d)| sc.spawn(move || self.conditional_digest(e, *d)))
                .collect();
            handles.into_iter().map(join).collect::<Result<Vec<_>>>()
        })?;
        Ok(Some(digests.join(":")))
    }

    fn post_comment(&self, c: &NewComment) -> Result<()> {
        let n = self.target.number;
        match (&c.reply_to, &c.anchor) {
            (Some(thread_id), _) if thread_id.starts_with("issue-") => {
                self.api(
                    "POST",
                    &self.repo_path(&format!("/issues/{n}/comments")),
                    Some(&json!({ "body": c.body })),
                )?;
            }
            (Some(thread_id), _) => {
                if c.draft {
                    let (review, _) = self
                        .pending_review(true)?
                        .ok_or_else(|| anyhow!("no pending review"))?;
                    self.graphql(
                        "mutation($t: ID!, $r: ID!, $b: String!) { addPullRequestReviewThreadReply(input: {pullRequestReviewThreadId: $t, pullRequestReviewId: $r, body: $b}) { comment { id } } }",
                        json!({ "t": thread_id, "r": review, "b": c.body }),
                    )?;
                } else {
                    self.graphql(
                        "mutation($t: ID!, $b: String!) { addPullRequestReviewThreadReply(input: {pullRequestReviewThreadId: $t, body: $b}) { comment { id } } }",
                        json!({ "t": thread_id, "b": c.body }),
                    )?;
                }
            }
            (None, Some(a)) => {
                let (side, line) = Self::side(a.old_line, a.new_line);
                let mut input =
                    json!({ "path": a.new_path, "line": line, "side": side, "body": c.body });
                if let Some((so, sn)) = a.start {
                    let (ss, sl) = Self::side(so, sn);
                    if sl != line || ss != side {
                        input["startLine"] = json!(sl);
                        input["startSide"] = json!(ss);
                    }
                }
                if c.draft {
                    let (review, _) = self
                        .pending_review(true)?
                        .ok_or_else(|| anyhow!("no pending review"))?;
                    input["pullRequestReviewId"] = json!(review);
                } else {
                    input["pullRequestId"] = json!(self.pr_node_id()?);
                }
                let data = self.graphql(
                    "mutation($input: AddPullRequestReviewThreadInput!) { addPullRequestReviewThread(input: $input) { thread { id } } }",
                    json!({ "input": input }),
                )?;
                if data["addPullRequestReviewThread"]["thread"].is_null() {
                    bail!(
                        "GitHub rejected the comment position (only lines inside the diff can be commented on)"
                    );
                }
            }
            (None, None) => {
                self.api(
                    "POST",
                    &self.repo_path(&format!("/issues/{n}/comments")),
                    Some(&json!({ "body": c.body })),
                )?;
            }
        }
        Ok(())
    }

    fn edit_note(&self, d: &Discussion, n: &Note, body: &str) -> Result<()> {
        let path = if d.id.starts_with("issue-") {
            "/issues/comments/"
        } else {
            "/pulls/comments/"
        };
        self.api(
            "PATCH",
            &self.repo_path(&format!("{path}{}", n.id)),
            Some(&json!({ "body": body })),
        )?;
        Ok(())
    }

    fn delete_note(&self, d: &Discussion, n: &Note) -> Result<()> {
        let path = if d.id.starts_with("issue-") {
            "/issues/comments/"
        } else {
            "/pulls/comments/"
        };
        self.api("DELETE", &self.repo_path(&format!("{path}{}", n.id)), None)?;
        Ok(())
    }

    fn set_resolved(&self, d: &Discussion, resolved: bool) -> Result<()> {
        let m = if resolved {
            "resolveReviewThread"
        } else {
            "unresolveReviewThread"
        };
        self.graphql(
            &format!("mutation($t: ID!) {{ {m}(input: {{threadId: $t}}) {{ thread {{ id }} }} }}"),
            json!({ "t": d.id }),
        )?;
        Ok(())
    }

    fn submit_review(&self, outcome: ReviewOutcome, summary: &str, head_sha: &str) -> Result<()> {
        let event = match outcome {
            ReviewOutcome::Comment => "COMMENT",
            ReviewOutcome::Approve => "APPROVE",
            ReviewOutcome::RequestChanges => "REQUEST_CHANGES",
        };
        let n = self.target.number;
        if let Some((_, id)) = self.pending_review(false)? {
            self.api(
                "POST",
                &self.repo_path(&format!("/pulls/{n}/reviews/{id}/events")),
                Some(&json!({ "event": event, "body": summary })),
            )?;
        } else {
            if outcome == ReviewOutcome::Comment && summary.trim().is_empty() {
                return Ok(());
            }
            self.api(
                "POST",
                &self.repo_path(&format!("/pulls/{n}/reviews")),
                Some(&json!({ "event": event, "body": summary, "commit_id": head_sha })),
            )?;
        }
        Ok(())
    }

    fn set_viewed(&self, path: &str, viewed: bool) -> Result<()> {
        let m = if viewed {
            "markFileAsViewed"
        } else {
            "unmarkFileAsViewed"
        };
        self.graphql(
            &format!("mutation($pr: ID!, $path: String!) {{ {m}(input: {{pullRequestId: $pr, path: $path}}) {{ clientMutationId }} }}"),
            json!({ "pr": self.pr_node_id()?, "path": path }),
        )?;
        Ok(())
    }

    fn unapprove(&self) -> Result<()> {
        bail!("GitHub approvals can only be dismissed from the web UI")
    }

    fn apply_suggestion(&self, _id: u64) -> Result<()> {
        bail!("applying suggestions is not supported on GitHub")
    }

    fn author_profile(&self, author: &User) -> Result<Profile> {
        let u = self.api("GET", &format!("users/{}", author.username), None)?;
        Ok(profile(&u, &self.author_association.lock().unwrap()))
    }

    fn fetch_image(&self, url: &str) -> Result<Vec<u8>> {
        let url = if url.starts_with('/') {
            format!("https://{}{url}", self.target.host)
        } else {
            url.to_string()
        };
        if is_forge_url(&self.target.host, &url) {
            // Attachments on private repos need the user's login; `gh api` adds it
            // (and Go drops it on the redirect to the signed storage URL).
            run_bytes(
                "gh",
                [
                    "api",
                    "--hostname",
                    &self.target.host,
                    "-H",
                    "Accept: */*",
                    &url,
                ],
                None,
                None,
            )
        } else {
            run_bytes("curl", ["-fsSL", "--max-time", "20", &url], None, None)
        }
    }

    fn allows_comments_outside_hunks(&self) -> bool {
        false
    }

    fn clone_url(&self) -> Result<String> {
        let r = self.api("GET", &self.repo_path(""), None)?;
        Ok(s(&r, "ssh_url"))
    }

    fn mr_state(&self) -> Result<String> {
        let pr = self.api(
            "GET",
            &self.repo_path(&format!("/pulls/{}", self.target.number)),
            None,
        )?;
        Ok(if pr["merged"].as_bool() == Some(true) {
            "merged".into()
        } else {
            s(&pr, "state")
        })
    }
}

/// Whether `url` is served by the GitHub instance itself (so `gh` should add the login),
/// as opposed to an external image host.
fn is_forge_url(forge_host: &str, url: &str) -> bool {
    let Ok(u) = url::Url::parse(url) else {
        return false;
    };
    let Some(host) = u.host_str() else {
        return false;
    };
    u.scheme() == "https"
        && (host == forge_host
            || host
                .strip_suffix(forge_host)
                .is_some_and(|p| p.ends_with('.')))
}

#[cfg(test)]
mod tests {
    use super::is_forge_url;

    #[test]
    fn forge_urls() {
        assert!(is_forge_url(
            "github.com",
            "https://github.com/user-attachments/assets/abc"
        ));
        assert!(is_forge_url("github.com", "https://api.github.com/x"));
        assert!(is_forge_url(
            "ghe.example.com",
            "https://media.ghe.example.com/u/1.png"
        ));
        assert!(!is_forge_url(
            "github.com",
            "http://github.com/user-attachments/assets/abc"
        ));
        assert!(!is_forge_url("github.com", "https://notgithub.com/a.png"));
        assert!(!is_forge_url(
            "github.com",
            "https://github.com.evil.io/a.png"
        ));
        assert!(!is_forge_url(
            "github.com",
            "https://img.shields.io/badge.svg"
        ));
        assert!(!is_forge_url("github.com", "/relative"));
    }
}

#[cfg(test)]
mod marker_tests {
    use super::*;

    #[test]
    fn only_files_viewed_at_their_current_state_count_as_viewed() {
        let files = [
            json!({"path": "a.rs", "viewerViewedState": "VIEWED"}),
            json!({"path": "b.rs", "viewerViewedState": "UNVIEWED"}),
            json!({"path": "c.rs", "viewerViewedState": "DISMISSED"}),
        ];
        let m = viewed_map(&files);
        assert_eq!((m["a.rs"], m["b.rs"], m["c.rs"]), (true, false, false));
    }

    #[test]
    fn parses_a_not_modified_answer() {
        let r = HttpResponse::parse(
            b"HTTP/2.0 304 Not Modified\nAccess-Control-Allow-Origin: *\r\nEtag: \"abc\"\r\n\r\n",
        )
        .unwrap();
        assert_eq!(r.status, 304);
        assert_eq!(r.etag.as_deref(), Some("\"abc\""));
        assert_eq!(r.body, "");
    }

    #[test]
    fn parses_an_answer_with_a_body() {
        let r =
            HttpResponse::parse(b"HTTP/2.0 200 OK\r\nETag: W/\"x\"\r\n\r\n[{\"id\":1}]").unwrap();
        assert_eq!(
            (r.status, r.etag.as_deref(), r.body.as_str()),
            (200, Some("W/\"x\""), "[{\"id\":1}]")
        );
    }

    #[test]
    fn list_digest_sees_edits_and_ignores_other_fields() {
        let a = json!([{"id": 1, "updated_at": "t1", "body": "x"}]);
        let edited = json!([{"id": 1, "updated_at": "t2", "body": "y"}]);
        let reformatted =
            json!([{"id": 1, "updated_at": "t1", "body": "x", "reactions": {"+1": 3}}]);
        assert_ne!(list_digest(&a), list_digest(&edited));
        assert_eq!(list_digest(&a), list_digest(&reformatted));
    }

    #[test]
    fn pr_digest_ignores_repository_noise() {
        let pr = json!({"updated_at": "t", "head": {"sha": "abc", "repo": {"pushed_at": "p1"}}, "state": "open", "draft": false, "title": "T", "body": "B"});
        let mut other = pr.clone();
        other["head"]["repo"]["pushed_at"] = json!("p2");
        assert_eq!(pr_digest(&pr), pr_digest(&other));
        other["head"]["sha"] = json!("def");
        assert_ne!(pr_digest(&pr), pr_digest(&other));
    }
}

#[cfg(test)]
mod last_review_tests {
    use super::*;

    fn review(id: &str, login: &str, state: &str, body: &str, minute: u32, commit: &str) -> Value {
        json!({"node_id": id, "user": {"login": login}, "state": state, "body": body, "submitted_at": format!("2026-01-01T00:{minute:02}:00Z"), "commit_id": commit})
    }

    /// A thread whose comments belong to these reviews, the first one having opened it.
    fn thread(reviews: &[&str]) -> Value {
        json!({"comments": {"nodes": reviews.iter().map(|id| json!({"pullRequestReview": {"id": id}})).collect::<Vec<_>>()}})
    }

    fn commit(reviews: &[Value], threads: &[Value]) -> Option<String> {
        last_review(reviews, threads, "me").map(|(_, sha)| sha)
    }

    #[test]
    fn replies_do_not_move_the_last_review() {
        let mut reviews = vec![
            review("R1", "me", "COMMENTED", "", 1, "a"),
            review("R2", "author", "COMMENTED", "", 2, "b"),
            review("R3", "me", "COMMENTED", "", 3, "b"),
        ];
        let threads = [thread(&["R1", "R2", "R3"])];
        assert_eq!(
            commit(&reviews, &threads).as_deref(),
            Some("a"),
            "my reply on a newer commit is not a review of it"
        );
        reviews.push(review("R4", "me", "APPROVED", "", 4, "c"));
        reviews.push(review("R5", "me", "COMMENTED", "", 5, "a"));
        assert_eq!(
            commit(&reviews, &threads).as_deref(),
            Some("c"),
            "nor does a reply on an older one move it back"
        );
    }

    #[test]
    fn comments_verdicts_and_summaries_count() {
        let first = review("R1", "me", "APPROVED", "", 1, "a");
        let second = |state, body| [first.clone(), review("R2", "me", state, body, 2, "b")];
        assert_eq!(
            commit(
                &second("COMMENTED", ""),
                &[thread(&["R0", "R2"]), thread(&["R2"])]
            )
            .as_deref(),
            Some("b"),
            "it opened a thread besides replying"
        );
        assert_eq!(
            commit(&second("COMMENTED", "Looks fine"), &[]).as_deref(),
            Some("b")
        );
        assert_eq!(
            commit(&second("CHANGES_REQUESTED", ""), &[]).as_deref(),
            Some("b")
        );
        assert_eq!(commit(&second("DISMISSED", ""), &[]).as_deref(), Some("b"));
        assert_eq!(
            commit(&second("PENDING", "Draft"), &[thread(&["R2"])]).as_deref(),
            Some("a"),
            "not submitted yet"
        );
    }

    #[test]
    fn only_replies_or_others_reviews_is_no_review() {
        let reviews = [
            review("R1", "someone", "APPROVED", "", 1, "a"),
            review("R2", "me", "COMMENTED", "", 2, "b"),
        ];
        assert_eq!(commit(&reviews, &[thread(&["R1", "R2"])]), None);
    }
}

#[cfg(test)]
mod ci_tests {
    use super::*;

    #[test]
    fn ci_state_combines_statuses_and_check_runs() {
        let none = json!({"total_count": 0, "state": "pending"});
        let runs = |r: Value| json!({ "check_runs": r });
        assert_eq!(
            ci_state(Some(&none), Some(&runs(json!([])))),
            None,
            "an empty combined status is not 'pending'"
        );
        let ok = runs(
            json!([{"status": "completed", "conclusion": "success"}, {"status": "completed", "conclusion": "skipped"}]),
        );
        assert_eq!(ci_state(Some(&none), Some(&ok)).as_deref(), Some("success"));
        let running = runs(
            json!([{"status": "completed", "conclusion": "success"}, {"status": "in_progress"}]),
        );
        assert_eq!(
            ci_state(Some(&none), Some(&running)).as_deref(),
            Some("pending")
        );
        let failed = runs(
            json!([{"status": "in_progress"}, {"status": "completed", "conclusion": "failure"}]),
        );
        assert_eq!(
            ci_state(Some(&none), Some(&failed)).as_deref(),
            Some("failure")
        );
        let external = json!({"total_count": 1, "state": "error"});
        assert_eq!(
            ci_state(Some(&external), Some(&ok)).as_deref(),
            Some("failure")
        );
        assert_eq!(ci_state(None, None), None);
    }
}

#[cfg(test)]
mod profile_tests {
    use super::*;

    #[test]
    fn profile_reads_company_location_and_association() {
        let u = json!({"name": null, "company": "@acme", "location": "Prague", "bio": "Rust", "created_at": "2019-03-04T10:00:00Z"});
        let p = profile(&u, "FIRST_TIME_CONTRIBUTOR");
        assert_eq!(p.name, None);
        assert_eq!(p.role.as_deref(), Some("First-time contributor"));
        assert_eq!(p.details, ["@acme", "Prague"]);
        assert_eq!(p.bio.as_deref(), Some("Rust"));
        assert_eq!(p.joined.as_deref(), Some("2019-03-04"));
        assert_eq!(profile(&u, "NONE").role, None);
    }
}

#[cfg(test)]
mod user_tests {
    use super::*;

    #[test]
    fn user_reads_rest_and_graphql_avatar_fields() {
        let rest = user(
            &json!({"login": "a", "avatar_url": "https://x/a.png", "html_url": "https://github.com/a"}),
        );
        let gql = user(
            &json!({"login": "b", "__typename": "User", "avatarUrl": "https://x/b.png", "url": "https://github.com/b"}),
        );
        assert_eq!(
            (rest.avatar_url.as_str(), rest.web_url.as_str()),
            ("https://x/a.png", "https://github.com/a")
        );
        assert_eq!(
            (gql.avatar_url.as_str(), gql.web_url.as_str()),
            ("https://x/b.png", "https://github.com/b")
        );
    }
}
