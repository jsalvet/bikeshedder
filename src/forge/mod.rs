//! Platform-neutral model of an MR/PR, its discussions and review actions.
//! Implementations talk to GitLab via `glab api` and GitHub via `gh api`.

pub mod github;
pub mod gitlab;
pub mod listing;
pub mod local;

use crate::cli::{ForgeKind, Target};
use anyhow::Result;
use chrono::{DateTime, Utc};
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct User {
    pub username: String,
    pub name: String,
    pub bot: bool,
    /// The forge's id for the user (GitLab's number, GitHub's login); empty when unknown.
    pub id: String,
    pub avatar_url: String,
    pub web_url: String,
}

/// More about a user than comes with an MR, for the author's hover card. Every field is
/// optional: people fill in little of their profile.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Profile {
    pub name: Option<String>,
    /// Their role in this project: "Maintainer", "Developer", "Member", "First-time contributor"…
    pub role: Option<String>,
    /// Status message, starting with "Busy" when they marked themselves busy.
    pub status: Option<String>,
    /// Job and organisation, pronouns, location, local time: whatever they filled in.
    pub details: Vec<String>,
    pub bio: Option<String>,
    /// Account creation date, `YYYY-MM-DD`.
    pub joined: Option<String>,
}

#[derive(Clone, Debug)]
pub struct MrInfo {
    pub title: String,
    pub description: String,
    pub author: User,
    pub source_branch: String,
    pub target_branch: String,
    pub web_url: String,
    pub state: String,
    pub draft: bool,
    pub head_sha: String,
    /// Merge base the diff is computed from.
    pub base_sha: String,
    /// Tip of the target branch when the diff was computed (GitLab `start_sha`).
    pub start_sha: String,
    pub pipeline_status: Option<String>,
    pub approved_by: Vec<User>,
    /// Ref to fetch for the head commit (works for forks too).
    pub head_ref: String,
    /// Whether the change comes from another repository.
    pub fork: bool,
}

#[derive(Clone, Debug)]
pub struct Version {
    pub id: u64,
    pub head_sha: String,
    pub base_sha: String,
    pub start_sha: String,
    pub created_at: DateTime<Utc>,
}

/// Where a diff comment sits.
#[derive(Clone, Debug, PartialEq)]
pub struct Anchor {
    pub old_path: String,
    pub new_path: String,
    pub old_line: Option<u32>,
    pub new_line: Option<u32>,
    /// First line of a multi-line comment, as (old, new).
    pub start: Option<(Option<u32>, Option<u32>)>,
    pub head_sha: String,
    pub base_sha: String,
    pub start_sha: String,
}

#[derive(Clone, Debug)]
pub struct Note {
    pub id: String,
    pub author: User,
    pub body: String,
    pub created_at: DateTime<Utc>,
    pub system: bool,
    /// Unpublished draft belonging to the current user.
    pub pending: bool,
    /// Server-side suggestion ids (GitLab) usable with `apply_suggestion`.
    pub suggestion_ids: Vec<u64>,
}

#[derive(Clone, Debug)]
pub struct Discussion {
    pub id: String,
    pub notes: Vec<Note>,
    pub resolvable: bool,
    pub resolved: bool,
    pub anchor: Option<Anchor>,
    /// The platform marks this thread as outdated (lines no longer in the diff).
    pub outdated: bool,
    /// A thread made only of the current user's drafts (not yet on the server as a discussion).
    pub draft_only: bool,
}

impl Discussion {
    pub fn is_system(&self) -> bool {
        self.notes.iter().all(|n| n.system)
    }
    pub fn path(&self) -> Option<&str> {
        self.anchor.as_ref().map(|a| a.new_path.as_str())
    }
    pub fn last_activity(&self) -> Option<DateTime<Utc>> {
        self.notes.iter().map(|n| n.created_at).max()
    }
}

#[derive(Clone, Debug)]
pub struct Snapshot {
    pub info: MrInfo,
    pub versions: Vec<Version>,
    pub discussions: Vec<Discussion>,
    pub me: User,
    /// Paths the platform flags as generated.
    pub generated: Vec<String>,
    /// When the current user last approved / reviewed, if known.
    pub my_last_review: Option<DateTime<Utc>>,
    /// Head SHA of the user's last review, when the platform records it (GitHub).
    pub my_last_review_sha: Option<String>,
    pub supports_request_changes: bool,
    /// The current user's "Viewed" marks as the platform stores them: path -> viewed.
    /// A file that changed since it was marked counts as not viewed. `None` when the
    /// platform keeps no such state (GitLab keeps it in the browser) or it couldn't be read.
    pub viewed: Option<HashMap<String, bool>>,
}

impl Snapshot {
    /// Whether the code comes from a repository the user may not trust: a fork that isn't theirs.
    pub fn from_anothers_fork(&self) -> bool {
        self.info.fork && self.info.author.username != self.me.username
    }
}

#[derive(Clone, Debug)]
pub struct NewComment {
    pub body: String,
    /// New thread on a diff line. `None` with `reply_to: None` means a general MR comment.
    pub anchor: Option<Anchor>,
    pub reply_to: Option<String>,
    pub draft: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewOutcome {
    Comment,
    Approve,
    RequestChanges,
}

pub trait Forge: Send + Sync {
    fn kind(&self) -> ForgeKind;
    /// Offline review of a local commit range: nothing is fetched.
    fn is_local(&self) -> bool {
        false
    }
    fn target(&self) -> &Target;
    /// Fetch everything needed to show the MR.
    fn load(&self) -> Result<Snapshot>;
    /// Cheaper refresh: discussions + MR info.
    fn refresh(&self) -> Result<Snapshot> {
        self.load()
    }
    /// A cheap fingerprint of the MR's discussions and state: when it is unchanged, a
    /// refresh would find nothing new. `None`: no cheap check, refresh on a timer instead
    /// (local reviews, whose refresh is cheap anyway).
    fn change_marker(&self) -> Result<Option<String>> {
        Ok(None)
    }
    fn post_comment(&self, comment: &NewComment) -> Result<()>;
    fn edit_note(&self, discussion: &Discussion, note: &Note, body: &str) -> Result<()>;
    fn delete_note(&self, discussion: &Discussion, note: &Note) -> Result<()>;
    fn set_resolved(&self, discussion: &Discussion, resolved: bool) -> Result<()>;
    fn submit_review(&self, outcome: ReviewOutcome, summary: &str, head_sha: &str) -> Result<()>;
    fn unapprove(&self) -> Result<()>;
    fn apply_suggestion(&self, id: u64) -> Result<()>;
    /// Mark a file viewed or not viewed on the platform, for platforms whose snapshot
    /// reports `viewed`; the others ignore it.
    fn set_viewed(&self, _path: &str, _viewed: bool) -> Result<()> {
        Ok(())
    }
    /// More about the MR author than the MR itself carries.
    fn author_profile(&self, _author: &User) -> Result<Profile> {
        Ok(Profile::default())
    }
    /// Download an attachment/image referenced from markdown (relative or absolute URL).
    fn fetch_image(&self, url: &str) -> Result<Vec<u8>>;
    /// Whether comments may target unchanged lines outside diff hunks.
    fn allows_comments_outside_hunks(&self) -> bool;
    /// URL used to clone the project when no local clone exists.
    fn clone_url(&self) -> Result<String>;
    /// "opened", "merged" or "closed".
    fn mr_state(&self) -> Result<String>;
}

pub fn connect(target: &Target) -> Arc<dyn Forge> {
    match target.kind {
        ForgeKind::GitLab => Arc::new(gitlab::GitLab::new(target.clone())),
        ForgeKind::GitHub => Arc::new(github::GitHub::new(target.clone())),
    }
}

/// Whether a change goes from one repository to another, by their IDs. One that is gone, as a
/// deleted fork is, was another.
pub(crate) fn is_fork(source: &serde_json::Value, target: &serde_json::Value) -> bool {
    source.is_null() || source != target
}

/// Whether a CI status (GitLab pipeline, or the GitHub state from `github::ci_state`) can
/// still change on its own, without a push.
pub fn ci_in_progress(status: &str) -> bool {
    matches!(
        status,
        "running" | "pending" | "created" | "preparing" | "waiting_for_resource" | "scheduled"
    )
}

/// Result of a scoped thread, re-raising its panic.
pub(crate) fn join<T>(h: std::thread::ScopedJoinHandle<'_, T>) -> T {
    h.join().unwrap_or_else(|p| std::panic::resume_unwind(p))
}

pub(crate) fn parse_time(s: Option<&str>) -> DateTime<Utc> {
    s.and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|t| t.with_timezone(&Utc))
        .unwrap_or_else(Utc::now)
}

pub(crate) fn s(v: &serde_json::Value, key: &str) -> String {
    v.get(key)
        .and_then(|x| x.as_str())
        .unwrap_or_default()
        .to_string()
}

pub(crate) fn line_no(v: &serde_json::Value, key: &str) -> Option<u32> {
    v.get(key).and_then(|x| x.as_u64()).map(|n| n as u32)
}

#[cfg(test)]
mod tests {
    use super::is_fork;
    use serde_json::{Value, json};

    #[test]
    fn a_change_from_another_repository_is_a_fork() {
        assert!(!is_fork(&json!(7), &json!(7)));
        assert!(is_fork(&json!(8), &json!(7)));
        assert!(is_fork(&Value::Null, &json!(7)), "a deleted fork");
    }
}
