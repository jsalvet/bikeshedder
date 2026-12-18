//! Offline "forge" for reviewing a local commit range (`bs --local base..head`).
//! Comments are kept in a JSON file, so the whole review flow works without a server.
//! Useful for trying the tool and for development.

use super::*;
use anyhow::bail;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Mutex;

#[derive(Default, Serialize, Deserialize)]
struct Db {
    next_id: u64,
    discussions: Vec<StoredDiscussion>,
    approved: bool,
}

#[derive(Clone, Serialize, Deserialize)]
struct StoredDiscussion {
    id: String,
    resolved: bool,
    anchor: Option<StoredAnchor>,
    notes: Vec<StoredNote>,
}

#[derive(Clone, Serialize, Deserialize)]
struct StoredAnchor {
    old_path: String,
    new_path: String,
    old_line: Option<u32>,
    new_line: Option<u32>,
    head_sha: String,
}

#[derive(Clone, Serialize, Deserialize)]
struct StoredNote {
    id: String,
    author: String,
    body: String,
    created_at: DateTime<Utc>,
    pending: bool,
}

pub struct LocalForge {
    target: Target,
    repo: PathBuf,
    base: String,
    head: String,
    db_path: PathBuf,
    lock: Mutex<()>,
}

impl LocalForge {
    pub fn new(target: Target, repo: PathBuf, base: String, head: String) -> Self {
        let db_path = std::env::var("BIKESHEDDER_LOCAL_DB")
            .map(PathBuf::from)
            .unwrap_or_else(|_| {
                crate::util::data_dir()
                    .join("local")
                    .join(format!("{}.json", crate::util::short_hash(&target.key())))
            });
        Self {
            target,
            repo,
            base,
            head,
            db_path,
            lock: Mutex::new(()),
        }
    }

    fn read(&self) -> Db {
        std::fs::read(&self.db_path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    fn write(&self, db: &Db) -> Result<()> {
        if let Some(d) = self.db_path.parent() {
            std::fs::create_dir_all(d)?;
        }
        std::fs::write(&self.db_path, serde_json::to_vec_pretty(db)?)?;
        Ok(())
    }

    fn update<R>(&self, f: impl FnOnce(&mut Db) -> Result<R>) -> Result<R> {
        let _g = self.lock.lock().unwrap();
        let mut db = self.read();
        let r = f(&mut db)?;
        self.write(&db)?;
        Ok(r)
    }

    fn user() -> String {
        std::env::var("USER")
            .or_else(|_| std::env::var("USERNAME"))
            .unwrap_or_else(|_| "me".into())
    }

    fn rev(&self, r: &str) -> Result<String> {
        Ok(crate::git::git(&self.repo, &["rev-parse", r])?
            .trim()
            .to_string())
    }
}

impl Forge for LocalForge {
    fn kind(&self) -> ForgeKind {
        ForgeKind::GitLab
    }
    fn target(&self) -> &Target {
        &self.target
    }
    fn is_local(&self) -> bool {
        true
    }

    fn load(&self) -> Result<Snapshot> {
        let head = self.rev(&self.head)?;
        let base_tip = self.rev(&self.base)?;
        let base = crate::git::merge_base(&self.repo, &base_tip, &head)?;
        let title = crate::git::git(&self.repo, &["log", "-1", "--format=%s", &head])?
            .trim()
            .to_string();
        let description = crate::git::git(
            &self.repo,
            &["log", "--format=- %s", &format!("{base}..{head}")],
        )?;
        let me = User {
            username: Self::user(),
            name: Self::user(),
            bot: false,
            ..Default::default()
        };
        let db = self.read();
        let discussions = db
            .discussions
            .iter()
            .map(|d| Discussion {
                id: d.id.clone(),
                resolvable: d.anchor.is_some(),
                resolved: d.resolved,
                outdated: d.anchor.as_ref().is_some_and(|a| a.head_sha != head),
                draft_only: d.notes.iter().all(|n| n.pending),
                anchor: d.anchor.as_ref().map(|a| Anchor {
                    old_path: a.old_path.clone(),
                    new_path: a.new_path.clone(),
                    old_line: a.old_line,
                    new_line: a.new_line,
                    start: None,
                    head_sha: a.head_sha.clone(),
                    base_sha: base.clone(),
                    start_sha: base_tip.clone(),
                }),
                notes: d
                    .notes
                    .iter()
                    .map(|n| Note {
                        id: n.id.clone(),
                        author: User {
                            username: n.author.clone(),
                            name: n.author.clone(),
                            bot: n.author.ends_with("bot"),
                            ..Default::default()
                        },
                        body: n.body.clone(),
                        created_at: n.created_at,
                        system: false,
                        pending: n.pending,
                        suggestion_ids: vec![],
                    })
                    .collect(),
            })
            .collect();
        Ok(Snapshot {
            info: MrInfo {
                title,
                description,
                author: me.clone(),
                source_branch: self.head.clone(),
                target_branch: self.base.clone(),
                web_url: String::new(),
                state: "opened".into(),
                draft: false,
                head_sha: head.clone(),
                base_sha: base,
                start_sha: base_tip,
                pipeline_status: None,
                approved_by: if db.approved {
                    vec![me.clone()]
                } else {
                    vec![]
                },
                head_ref: head,
                fork: false,
            },
            versions: vec![],
            discussions,
            me,
            generated: vec![],
            my_last_review: None,
            my_last_review_sha: None,
            supports_request_changes: true,
            viewed: None,
        })
    }

    fn post_comment(&self, c: &NewComment) -> Result<()> {
        let author = Self::user();
        self.update(|db| {
            db.next_id += 1;
            let note = StoredNote {
                id: db.next_id.to_string(),
                author,
                body: c.body.clone(),
                created_at: Utc::now(),
                pending: c.draft,
            };
            if let Some(id) = &c.reply_to {
                let d = db
                    .discussions
                    .iter_mut()
                    .find(|d| d.id == *id)
                    .ok_or_else(|| anyhow::anyhow!("no such thread"))?;
                d.notes.push(note);
            } else {
                db.discussions.push(StoredDiscussion {
                    id: format!("d{}", db.next_id),
                    resolved: false,
                    anchor: c.anchor.as_ref().map(|a| StoredAnchor {
                        old_path: a.old_path.clone(),
                        new_path: a.new_path.clone(),
                        old_line: a.old_line,
                        new_line: a.new_line,
                        head_sha: a.head_sha.clone(),
                    }),
                    notes: vec![note],
                });
            }
            Ok(())
        })
    }

    fn edit_note(&self, d: &Discussion, n: &Note, body: &str) -> Result<()> {
        self.update(|db| {
            if let Some(note) = db
                .discussions
                .iter_mut()
                .filter(|x| x.id == d.id)
                .flat_map(|x| x.notes.iter_mut())
                .find(|x| x.id == n.id)
            {
                note.body = body.to_string();
            }
            Ok(())
        })
    }

    fn delete_note(&self, d: &Discussion, n: &Note) -> Result<()> {
        self.update(|db| {
            for x in db.discussions.iter_mut().filter(|x| x.id == d.id) {
                x.notes.retain(|note| note.id != n.id);
            }
            db.discussions.retain(|x| !x.notes.is_empty());
            Ok(())
        })
    }

    fn set_resolved(&self, d: &Discussion, resolved: bool) -> Result<()> {
        self.update(|db| {
            for x in db.discussions.iter_mut().filter(|x| x.id == d.id) {
                x.resolved = resolved;
            }
            Ok(())
        })
    }

    fn submit_review(&self, outcome: ReviewOutcome, summary: &str, _head_sha: &str) -> Result<()> {
        let author = Self::user();
        self.update(|db| {
            for n in db.discussions.iter_mut().flat_map(|d| d.notes.iter_mut()) {
                n.pending = false;
            }
            if outcome == ReviewOutcome::Approve {
                db.approved = true;
            }
            if !summary.trim().is_empty() || outcome == ReviewOutcome::RequestChanges {
                db.next_id += 1;
                let prefix = if outcome == ReviewOutcome::RequestChanges {
                    "**Requested changes.** "
                } else {
                    ""
                };
                db.discussions.push(StoredDiscussion {
                    id: format!("d{}", db.next_id),
                    resolved: false,
                    anchor: None,
                    notes: vec![StoredNote {
                        id: db.next_id.to_string(),
                        author,
                        body: format!("{prefix}{summary}"),
                        created_at: Utc::now(),
                        pending: false,
                    }],
                });
            }
            Ok(())
        })
    }

    fn unapprove(&self) -> Result<()> {
        self.update(|db| {
            db.approved = false;
            Ok(())
        })
    }

    fn apply_suggestion(&self, _id: u64) -> Result<()> {
        bail!("not supported in local mode")
    }
    fn fetch_image(&self, _url: &str) -> Result<Vec<u8>> {
        bail!("not supported in local mode")
    }
    fn allows_comments_outside_hunks(&self) -> bool {
        true
    }
    fn clone_url(&self) -> Result<String> {
        Ok(self.repo.to_string_lossy().into_owned())
    }
    fn mr_state(&self) -> Result<String> {
        Ok("opened".into())
    }
}
