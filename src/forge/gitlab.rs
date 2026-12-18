use super::*;
use crate::util::run_bytes;
use anyhow::{Context as _, anyhow};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

pub struct GitLab {
    target: Target,
    project_enc: String,
    me: OnceLock<User>,
    /// From the first load: generated-file flags (they need the whole diff) and whether
    /// the server supports "request changes". Refreshes reuse them.
    generated: Mutex<Vec<String>>,
    supports_request_changes: OnceLock<bool>,
    /// The head pipeline's status as last seen; the change marker watches it while it runs.
    pipeline: Mutex<Option<String>>,
    /// The draft notes API has answered at least once (see [`drafts_or_fail`]).
    drafts_read: AtomicBool,
}

impl GitLab {
    pub fn new(target: Target) -> Self {
        let project_enc = urlencoding::encode(&target.project).into_owned();
        Self {
            target,
            project_enc,
            me: OnceLock::new(),
            generated: Mutex::new(vec![]),
            supports_request_changes: OnceLock::new(),
            pipeline: Mutex::new(None),
            drafts_read: AtomicBool::new(false),
        }
    }

    fn mr_path(&self, rest: &str) -> String {
        format!(
            "projects/{}/merge_requests/{}{}",
            self.project_enc, self.target.number, rest
        )
    }

    fn api(&self, method: &str, endpoint: &str, body: Option<&Value>) -> Result<Value> {
        let mut args = vec![
            "api",
            "--hostname",
            &self.target.host,
            "--method",
            method,
            endpoint,
        ];

        let input = if let Some(body) = body {
            args.extend(["--input", "-"]);
            Some(serde_json::to_vec(body)?)
        } else {
            None
        };
        let out = run_bytes("glab", &args, None, input.as_deref())?;
        if out.iter().all(|b| b.is_ascii_whitespace()) {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&out).with_context(|| format!("unexpected response from {endpoint}"))
    }

    fn get(&self, endpoint: &str) -> Result<Value> {
        self.api("GET", endpoint, None)
    }

    /// GET all pages of a list endpoint.
    fn get_all(&self, endpoint: &str) -> Result<Vec<Value>> {
        let sep = if endpoint.contains('?') { '&' } else { '?' };
        let endpoint = format!("{endpoint}{sep}per_page=100");
        let out = run_bytes(
            "glab",
            [
                "api",
                "--hostname",
                &self.target.host,
                "--paginate",
                "--output",
                "ndjson",
                &endpoint,
            ],
            None,
            None,
        )?;
        let text = String::from_utf8_lossy(&out);
        let mut items = Vec::new();
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            match serde_json::from_str::<Value>(line)? {
                Value::Array(a) => items.extend(a),
                v => items.push(v),
            }
        }
        Ok(items)
    }

    fn fetch(&self, full: bool) -> Result<Snapshot> {
        // Every request is independent and most of their time is `glab` start-up and the
        // round trip, so they all run at once.
        let (
            me,
            mr,
            approvals_res,
            versions_res,
            discussions_res,
            drafts_res,
            diffs_res,
            version_res,
        ) = std::thread::scope(|sc| {
            let me = sc.spawn(|| self.me());
            let mr = sc.spawn(|| self.get(&self.mr_path("")));
            let approvals = sc.spawn(|| self.get(&self.mr_path("/approvals")));
            let versions = sc.spawn(|| self.get_all(&self.mr_path("/versions")));
            let discussions = sc.spawn(|| self.get_all(&self.mr_path("/discussions")));
            let drafts = sc.spawn(|| self.get_all(&self.mr_path("/draft_notes")));
            let diffs = full.then(|| sc.spawn(|| self.get_all(&self.mr_path("/diffs"))));
            let version = self
                .supports_request_changes
                .get()
                .is_none()
                .then(|| sc.spawn(|| self.get("version")));
            (
                join(me),
                join(mr),
                join(approvals),
                join(versions),
                join(discussions),
                join(drafts),
                diffs.map(join),
                version.map(join),
            )
        });
        let me = me?;
        let mr = mr?;
        let refs = mr.get("diff_refs").cloned().unwrap_or(Value::Null);
        let head_sha = s(&refs, "head_sha");
        if head_sha.is_empty() {
            return Err(anyhow!("merge request has no diff yet"));
        }

        let approvals = approvals_res.unwrap_or(Value::Null);
        let approved_by = approvals
            .get("approved_by")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .map(|x| user(x.get("user").unwrap_or(&Value::Null)))
                    .collect()
            })
            .unwrap_or_default();

        let versions = versions_res?
            .iter()
            .map(|v| Version {
                id: v.get("id").and_then(Value::as_u64).unwrap_or(0),
                head_sha: s(v, "head_commit_sha"),
                base_sha: s(v, "base_commit_sha"),
                start_sha: s(v, "start_commit_sha"),
                created_at: parse_time(v.get("created_at").and_then(Value::as_str)),
            })
            .collect::<Vec<_>>();

        let mut my_last_review = None;
        let mut discussions = Vec::new();
        for d in discussions_res? {
            let notes: Vec<Note> = d
                .get("notes")
                .and_then(Value::as_array)
                .map(|a| a.iter().map(note).collect())
                .unwrap_or_default();
            for n in &notes {
                if n.system && n.author.username == me.username && is_review_note(&n.body) {
                    my_last_review = my_last_review.max(Some(n.created_at));
                }
            }
            let first = d
                .get("notes")
                .and_then(|n| n.get(0))
                .cloned()
                .unwrap_or(Value::Null);
            let resolvable = first
                .get("resolvable")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let resolved = d
                .get("notes")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter(|n| {
                            n.get("resolvable")
                                .and_then(Value::as_bool)
                                .unwrap_or(false)
                        })
                        .all(|n| n.get("resolved").and_then(Value::as_bool).unwrap_or(false))
                })
                .unwrap_or(false);
            let anchor = first.get("position").and_then(anchor);
            let outdated = anchor.as_ref().is_some_and(|a| a.head_sha != head_sha)
                && first.get("type").and_then(Value::as_str) == Some("DiffNote");
            discussions.push(Discussion {
                id: s(&d, "id"),
                notes,
                resolvable,
                resolved: resolvable && resolved,
                anchor,
                outdated,
                draft_only: false,
            });
        }

        // The current user's unpublished drafts.
        let drafts = drafts_or_fail(drafts_res, &self.drafts_read)?;
        for dr in drafts {
            let n = Note {
                id: dr.get("id").map(|i| i.to_string()).unwrap_or_default(),
                author: me.clone(),
                body: s(&dr, "note"),
                created_at: Utc::now(),
                system: false,
                pending: true,
                suggestion_ids: vec![],
            };
            let reply_to = dr
                .get("discussion_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty());
            if let Some(d) = reply_to.and_then(|id| discussions.iter_mut().find(|d| d.id == id)) {
                d.notes.push(n);
            } else {
                discussions.push(Discussion {
                    id: format!("draft-{}", n.id),
                    notes: vec![n],
                    resolvable: false,
                    resolved: false,
                    anchor: dr.get("position").and_then(anchor),
                    outdated: false,
                    draft_only: true,
                });
            }
        }

        // Generated-file flags (GitLab 16.x+). Missing field just means "unknown".
        let generated: Vec<String> = match diffs_res {
            Some(res) => {
                let g: Vec<String> = res
                    .map(|ds| {
                        ds.iter()
                            .filter(|d| {
                                d.get("generated_file")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false)
                            })
                            .map(|d| s(d, "new_path"))
                            .collect()
                    })
                    .unwrap_or_default();
                *self.generated.lock().unwrap() = g.clone();
                g
            }
            None => self.generated.lock().unwrap().clone(),
        };

        let pipeline_status = mr
            .get("head_pipeline")
            .and_then(|p| p.get("status"))
            .and_then(Value::as_str)
            .map(str::to_string);
        *self.pipeline.lock().unwrap() = pipeline_status.clone();
        let supports_request_changes = match version_res {
            Some(res) => {
                let ok = res
                    .ok()
                    .as_ref()
                    .and_then(|v| v.get("version").and_then(Value::as_str))
                    .and_then(|v| {
                        let mut it = v.split('.').map(|x| x.parse::<u32>().unwrap_or(0));
                        Some((it.next()?, it.next()?))
                    })
                    .is_none_or(|(maj, min)| (maj, min) >= (17, 2));
                *self.supports_request_changes.get_or_init(|| ok)
            }
            None => self.supports_request_changes.get().copied().unwrap_or(true),
        };

        Ok(Snapshot {
            info: MrInfo {
                title: s(&mr, "title"),
                description: s(&mr, "description"),
                author: user(mr.get("author").unwrap_or(&Value::Null)),
                source_branch: s(&mr, "source_branch"),
                target_branch: s(&mr, "target_branch"),
                web_url: s(&mr, "web_url"),
                state: s(&mr, "state"),
                draft: mr.get("draft").and_then(Value::as_bool).unwrap_or(false),
                head_sha,
                base_sha: s(&refs, "base_sha"),
                start_sha: s(&refs, "start_sha"),
                pipeline_status,
                approved_by,
                head_ref: self.target.head_ref(),
                fork: super::is_fork(&mr["source_project_id"], &mr["target_project_id"]),
            },
            versions,
            discussions,
            me,
            generated,
            my_last_review,
            my_last_review_sha: None,
            supports_request_changes,
            viewed: None,
        })
    }

    fn me(&self) -> Result<User> {
        if let Some(u) = self.me.get() {
            return Ok(u.clone());
        }
        let u = user(&self.get("user")?);
        let _ = self.me.set(u.clone());
        Ok(u)
    }

    fn position_json(a: &Anchor) -> Value {
        let mut p = json!({
            "position_type": "text",
            "base_sha": a.base_sha,
            "start_sha": a.start_sha,
            "head_sha": a.head_sha,
            "old_path": a.old_path,
            "new_path": a.new_path,
        });
        if let Some(o) = a.old_line {
            p["old_line"] = json!(o);
        }
        if let Some(n) = a.new_line {
            p["new_line"] = json!(n);
        }
        if let Some((so, sn)) = a.start {
            let code = |o: Option<u32>, n: Option<u32>| {
                // GitLab line codes: sha1(path)_old_new
                use sha1_smol::Sha1;
                let h = Sha1::from(a.new_path.as_bytes()).digest().to_string();
                format!("{h}_{}_{}", o.unwrap_or(0), n.unwrap_or(0))
            };
            let ty = |o: Option<u32>, n: Option<u32>| match (o, n) {
                (None, Some(_)) => json!("new"),
                (Some(_), None) => json!("old"),
                _ => Value::Null,
            };
            p["line_range"] = json!({
                "start": {"line_code": code(so, sn), "type": ty(so, sn), "old_line": so, "new_line": sn},
                "end": {"line_code": code(a.old_line, a.new_line), "type": ty(a.old_line, a.new_line), "old_line": a.old_line, "new_line": a.new_line},
            });
        }
        p
    }
}

fn user(v: &Value) -> User {
    let username = s(v, "username");
    let bot = v.get("bot").and_then(Value::as_bool).unwrap_or(false)
        || username.ends_with("-bot")
        || username.ends_with("_bot")
        || username.contains("_bot_")
        || username.starts_with("project_") && username.contains("bot");
    let id = v
        .get("id")
        .and_then(Value::as_u64)
        .map(|i| i.to_string())
        .unwrap_or_default();
    User {
        name: s(v, "name"),
        username,
        bot,
        id,
        avatar_url: s(v, "avatar_url"),
        web_url: s(v, "web_url"),
    }
}

/// A profile from `users/:id`, `users/:id/status` and the project membership (absent for
/// people outside the project, such as fork contributors).
fn profile(u: &Value, status: Option<&Value>, member: Option<&Value>) -> Profile {
    let text = |v: &Value, k: &str| Some(s(v, k).trim().to_string()).filter(|t| !t.is_empty());
    let job = match (text(u, "job_title"), text(u, "organization")) {
        (Some(j), Some(o)) => Some(format!("{j} at {o}")),
        (j, o) => j.or(o),
    };
    let local_time = text(u, "local_time").map(|t| format!("{t} local time"));
    let details = [job, text(u, "pronouns"), text(u, "location"), local_time]
        .into_iter()
        .flatten()
        .collect();
    let status = status.and_then(|st| {
        let busy = s(st, "availability") == "busy";
        match (busy, text(st, "message")) {
            (true, Some(m)) => Some(format!("Busy · {m}")),
            (true, None) => Some("Busy".into()),
            (false, m) => m,
        }
    });
    let role = member
        .and_then(|m| m.get("access_level"))
        .and_then(Value::as_u64)
        .and_then(|level| {
            Some(match level {
                50.. => "Owner",
                40.. => "Maintainer",
                30.. => "Developer",
                20.. => "Reporter",
                15.. => "Planner",
                10.. => "Guest",
                _ => return None,
            })
        });
    Profile {
        name: text(u, "name"),
        role: role.map(String::from),
        status,
        details,
        bio: text(u, "bio"),
        joined: text(u, "created_at").map(|d| d.chars().take(10).collect()),
    }
}

fn anchor(p: &Value) -> Option<Anchor> {
    if p.is_null()
        || p.get("position_type")
            .and_then(Value::as_str)
            .is_some_and(|t| t != "text")
    {
        return None;
    }
    let start = p
        .get("line_range")
        .and_then(|r| r.get("start"))
        .map(|st| (line_no(st, "old_line"), line_no(st, "new_line")));
    Some(Anchor {
        old_path: s(p, "old_path"),
        new_path: s(p, "new_path"),
        old_line: line_no(p, "old_line"),
        new_line: line_no(p, "new_line"),
        start,
        head_sha: s(p, "head_sha"),
        base_sha: s(p, "base_sha"),
        start_sha: s(p, "start_sha"),
    })
}

fn note(v: &Value) -> Note {
    Note {
        id: v.get("id").map(|i| i.to_string()).unwrap_or_default(),
        author: user(v.get("author").unwrap_or(&Value::Null)),
        body: s(v, "body"),
        created_at: parse_time(v.get("created_at").and_then(Value::as_str)),
        system: v.get("system").and_then(Value::as_bool).unwrap_or(false),
        pending: false,
        suggestion_ids: v
            .get("suggestions")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter(|s| s.get("applicable").and_then(Value::as_bool).unwrap_or(true))
                    .filter_map(|s| s.get("id").and_then(Value::as_u64))
                    .collect()
            })
            .unwrap_or_default(),
    }
}

/// Whether a system note records a finished review: an approval, a request for changes, or
/// a review with comments only.
fn is_review_note(body: &str) -> bool {
    let body = body.to_ascii_lowercase();
    [
        "approved this merge request",
        "requested changes",
        "left review comments",
    ]
    .iter()
    .any(|n| body.starts_with(n))
}

impl Forge for GitLab {
    fn kind(&self) -> ForgeKind {
        ForgeKind::GitLab
    }
    fn target(&self) -> &Target {
        &self.target
    }

    fn load(&self) -> Result<Snapshot> {
        self.fetch(true)
    }

    /// Like `load`, without the whole diff (generated flags) and the server version.
    fn refresh(&self) -> Result<Snapshot> {
        self.fetch(false)
    }

    /// The MR's note with the latest `updated_at`, plus the note count. New comments,
    /// edits and resolves move that note; deletes lower the count; approvals, pushes and
    /// title or description changes add system notes. One small request.
    ///
    /// A running pipeline leaves no note when it finishes, so while the last seen status is
    /// in progress the MR is fetched too (one more request, only during CI). Its part of the
    /// marker is that status while running and "done" otherwise, so a finished pipeline
    /// changes the marker once and then rests.
    fn change_marker(&self) -> Result<Option<String>> {
        let running = self
            .pipeline
            .lock()
            .unwrap()
            .as_deref()
            .is_some_and(ci_in_progress);
        let endpoint = self.mr_path("/notes?order_by=updated_at&sort=desc&per_page=1");
        let (notes, mr) = std::thread::scope(|sc| {
            let mr = running.then(|| sc.spawn(|| self.get(&self.mr_path(""))));
            let notes = run_bytes(
                "glab",
                [
                    "api",
                    "--hostname",
                    &self.target.host,
                    "--include",
                    &endpoint,
                ],
                None,
                None,
            );
            (notes, mr.map(join))
        });
        let mut marker = note_marker(&notes?).context("unexpected response from the notes API")?;
        let ci = match mr {
            Some(mr) => {
                let status = mr?["head_pipeline"]["status"].as_str().map(str::to_string);
                *self.pipeline.lock().unwrap() = status.clone();
                status
                    .filter(|s| ci_in_progress(s))
                    .unwrap_or_else(|| "done".into())
            }
            None => "done".into(),
        };
        marker.push_str(&format!("|ci:{ci}"));
        Ok(Some(marker))
    }

    fn post_comment(&self, c: &NewComment) -> Result<()> {
        if c.draft {
            let mut body = json!({ "note": c.body });
            if let Some(id) = &c.reply_to {
                body["in_reply_to_discussion_id"] = json!(id);
            } else if let Some(a) = &c.anchor {
                body["position"] = Self::position_json(a);
            }
            self.api("POST", &self.mr_path("/draft_notes"), Some(&body))?;
            return Ok(());
        }
        if let Some(id) = &c.reply_to {
            self.api(
                "POST",
                &self.mr_path(&format!("/discussions/{id}/notes")),
                Some(&json!({ "body": c.body })),
            )?;
        } else if let Some(a) = &c.anchor {
            self.api(
                "POST",
                &self.mr_path("/discussions"),
                Some(&json!({ "body": c.body, "position": Self::position_json(a) })),
            )?;
        } else {
            self.api(
                "POST",
                &self.mr_path("/notes"),
                Some(&json!({ "body": c.body })),
            )?;
        }
        Ok(())
    }

    fn edit_note(&self, d: &Discussion, n: &Note, body: &str) -> Result<()> {
        if n.pending {
            self.api(
                "PUT",
                &self.mr_path(&format!("/draft_notes/{}", n.id)),
                Some(&json!({ "note": body })),
            )?;
        } else {
            self.api(
                "PUT",
                &self.mr_path(&format!("/discussions/{}/notes/{}", d.id, n.id)),
                Some(&json!({ "body": body })),
            )?;
        }
        Ok(())
    }

    fn delete_note(&self, d: &Discussion, n: &Note) -> Result<()> {
        if n.pending {
            self.api(
                "DELETE",
                &self.mr_path(&format!("/draft_notes/{}", n.id)),
                None,
            )?;
        } else {
            self.api(
                "DELETE",
                &self.mr_path(&format!("/discussions/{}/notes/{}", d.id, n.id)),
                None,
            )?;
        }
        Ok(())
    }

    fn set_resolved(&self, d: &Discussion, resolved: bool) -> Result<()> {
        self.api(
            "PUT",
            &self.mr_path(&format!("/discussions/{}", d.id)),
            Some(&json!({ "resolved": resolved })),
        )?;
        Ok(())
    }

    fn submit_review(&self, outcome: ReviewOutcome, summary: &str, head_sha: &str) -> Result<()> {
        if outcome == ReviewOutcome::Approve {
            self.api(
                "POST",
                &self.mr_path("/approve"),
                Some(&json!({ "sha": head_sha })),
            )?;
        }
        let mut body = json!({});
        if !summary.trim().is_empty() {
            body["note"] = json!(summary);
        }
        match outcome {
            ReviewOutcome::RequestChanges => body["reviewer_state"] = json!("requested_changes"),
            ReviewOutcome::Approve => body["reviewer_state"] = json!("approved"),
            ReviewOutcome::Comment => body["reviewer_state"] = json!("reviewed"),
        }
        match self.api(
            "POST",
            &self.mr_path("/draft_notes/bulk_publish"),
            Some(&body),
        ) {
            Ok(_) => Ok(()),
            Err(e) => {
                // Older instances reject the extra fields: publish drafts, then post the summary.
                self.api("POST", &self.mr_path("/draft_notes/bulk_publish"), None)
                    .map_err(|_| e)?;
                if !summary.trim().is_empty() {
                    self.api(
                        "POST",
                        &self.mr_path("/notes"),
                        Some(&json!({ "body": summary })),
                    )?;
                }
                Ok(())
            }
        }
    }

    fn unapprove(&self) -> Result<()> {
        self.api("POST", &self.mr_path("/unapprove"), None)
            .map(|_| ())
    }

    fn apply_suggestion(&self, id: u64) -> Result<()> {
        self.api("PUT", &format!("suggestions/{id}/apply"), Some(&json!({})))
            .map(|_| ())
    }

    fn author_profile(&self, author: &User) -> Result<Profile> {
        if author.id.is_empty() {
            return Err(anyhow!("the author has no id"));
        }
        let id = &author.id;
        let (u, status, member) = std::thread::scope(|sc| {
            let u = sc.spawn(|| self.get(&format!("users/{id}")));
            let status = sc.spawn(|| self.get(&format!("users/{id}/status")));
            let member =
                sc.spawn(|| self.get(&format!("projects/{}/members/all/{id}", self.project_enc)));
            (join(u), join(status), join(member))
        });
        Ok(profile(&u?, status.ok().as_ref(), member.ok().as_ref()))
    }

    fn fetch_image(&self, url: &str) -> Result<Vec<u8>> {
        match url.split_once("/uploads/") {
            // Attachments are served from the web host under the project path and need auth;
            // the API exposes them via projects/:id/uploads/:secret/:filename (GitLab 17.4+).
            Some((_, path)) if !path.starts_with("-/system/") => {
                let endpoint = format!("projects/{}/uploads/{}", self.project_enc, path);
                run_bytes(
                    "glab",
                    ["api", "--hostname", &self.target.host, &endpoint],
                    None,
                    None,
                )
            }
            // Avatars (`/uploads/-/system/…`, Gravatar) have no API route. A private instance
            // serves them only to a signed-in browser, and callers fall back to initials.
            _ => run_bytes("curl", ["-fsSL", "--max-time", "20", url], None, None),
        }
    }

    fn allows_comments_outside_hunks(&self) -> bool {
        true
    }

    fn clone_url(&self) -> Result<String> {
        let p = self.get(&format!("projects/{}", self.project_enc))?;
        Ok(s(&p, "ssh_url_to_repo")).map(|u| {
            if u.is_empty() {
                s(&p, "http_url_to_repo")
            } else {
                u
            }
        })
    }

    fn mr_state(&self) -> Result<String> {
        Ok(s(&self.get(&self.mr_path(""))?, "state"))
    }
}

/// `<note count>:<id>:<updated_at>` of the first note in a `glab api --include` response
/// (headers, blank line, JSON array).
fn note_marker(out: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(out);
    let split = text
        .find("\r\n\r\n")
        .map(|i| i + 4)
        .or_else(|| text.find("\n\n").map(|i| i + 2))?;
    let (head, body) = text.split_at(split);
    let total = head.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim()
            .eq_ignore_ascii_case("x-total")
            .then(|| v.trim().to_string())
    });
    let notes: Vec<Value> = serde_json::from_str(body.trim()).ok()?;
    let (id, updated) = notes
        .first()
        .map(|n| {
            (
                n.get("id").map(|i| i.to_string()).unwrap_or_default(),
                s(n, "updated_at"),
            )
        })
        .unwrap_or_default();
    Some(format!("{}:{id}:{updated}", total.unwrap_or_default()))
}

/// The draft notes as read, or none where the server has no draft notes for this user (an
/// old GitLab, a role without them). Once they have been read, a failed read fails the whole
/// fetch: going on without them would drop the user's pending comments from view until the
/// next refresh that reads them.
fn drafts_or_fail(res: Result<Vec<Value>>, read_before: &AtomicBool) -> Result<Vec<Value>> {
    match res {
        Ok(drafts) => {
            read_before.store(true, Ordering::Relaxed);
            Ok(drafts)
        }
        Err(e) if read_before.load(Ordering::Relaxed) => Err(e.context("reading pending comments")),
        Err(e) => {
            log::warn!("reading draft notes failed: {e:#}");
            Ok(vec![])
        }
    }
}

#[cfg(test)]
mod drafts_tests {
    use super::*;

    #[test]
    fn a_failed_read_of_drafts_seen_before_fails_the_refresh() {
        let read = AtomicBool::new(false);
        assert!(
            drafts_or_fail(Err(anyhow!("404")), &read)
                .unwrap()
                .is_empty(),
            "a server without draft notes still loads"
        );
        let draft = json!({"id": 1, "note": "pending"});
        assert_eq!(drafts_or_fail(Ok(vec![draft]), &read).unwrap().len(), 1);
        assert!(
            drafts_or_fail(Err(anyhow!("timed out")), &read).is_err(),
            "rather than showing the review without its pending comments"
        );
    }
}

#[cfg(test)]
mod review_note_tests {
    use super::is_review_note;

    #[test]
    fn every_outcome_of_a_review_counts() {
        assert!(is_review_note("approved this merge request"));
        assert!(is_review_note("requested changes"));
        assert!(is_review_note("left review comments"));
        assert!(!is_review_note("unapproved this merge request"));
        assert!(!is_review_note("requested review from @someone"));
        assert!(!is_review_note("resolved all threads"));
    }
}

#[cfg(test)]
mod marker_tests {
    use super::note_marker;

    #[test]
    fn marker_combines_count_and_latest_note() {
        let out = b"HTTP/1.1 200 OK\r\nX-Total: 116\r\nEtag: W/\"x\"\r\n\r\n[{\"id\":989225,\"updated_at\":\"2026-12-14T17:24:51.000Z\"}]";
        assert_eq!(
            note_marker(out).as_deref(),
            Some("116:989225:2026-12-14T17:24:51.000Z")
        );
    }

    #[test]
    fn marker_of_an_mr_without_notes() {
        assert_eq!(
            note_marker(b"HTTP/1.1 200 OK\nx-total: 0\n\n[]").as_deref(),
            Some("0::")
        );
    }

    #[test]
    fn garbage_is_no_marker() {
        assert_eq!(note_marker(b"HTTP/1.1 200 OK\n\n<html>"), None);
    }
}

#[cfg(test)]
mod profile_tests {
    use super::*;

    #[test]
    fn profile_keeps_what_the_user_filled_in() {
        let u = json!({"name": "Ada", "job_title": "Backend", "organization": "Acme", "location": "", "pronouns": null,
            "local_time": "3:40 PM", "bio": " ", "created_at": "2026-07-01T00:11:39.063+02:00"});
        let st = json!({"availability": "busy", "message": "On holiday"});
        let p = profile(&u, Some(&st), Some(&json!({"access_level": 40})));
        assert_eq!(p.name.as_deref(), Some("Ada"));
        assert_eq!(p.role.as_deref(), Some("Maintainer"));
        assert_eq!(p.status.as_deref(), Some("Busy · On holiday"));
        assert_eq!(p.details, ["Backend at Acme", "3:40 PM local time"]);
        assert_eq!(p.bio, None);
        assert_eq!(p.joined.as_deref(), Some("2026-07-01"));
    }

    #[test]
    fn outsiders_and_empty_profiles_have_no_role_or_details() {
        let p = profile(
            &json!({"name": "Bob"}),
            Some(&json!({"availability": null, "message": null})),
            None,
        );
        assert_eq!(
            p,
            Profile {
                name: Some("Bob".into()),
                ..Default::default()
            }
        );
    }
}
