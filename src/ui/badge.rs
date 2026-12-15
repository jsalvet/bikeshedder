//! The MR/PR state pill in the header, like GitHub's and Claude Code's: one icon and word
//! for where the change stands, red when its checks fail.

use super::{Palette, icons};
use gpui::Hsla;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Badge {
    /// Open and its checks pass.
    Ready,
    /// Open, no checks reported.
    Open,
    ChecksRunning,
    ChecksFailing,
    Draft,
    Merged,
    Closed,
}

impl Badge {
    /// `state`: "opened"/"open", "merged", "closed" or "locked". `pipeline`: the head
    /// commit's CI status as the forge reports it (GitLab pipeline, GitHub combined checks).
    pub fn of(state: &str, draft: bool, pipeline: Option<&str>) -> Self {
        match state {
            "merged" => Self::Merged,
            "closed" | "locked" => Self::Closed,
            _ if draft => Self::Draft,
            _ => match pipeline {
                Some("failed" | "failure" | "error" | "timed_out") => Self::ChecksFailing,
                Some(s) if crate::forge::ci_in_progress(s) => Self::ChecksRunning,
                Some("success") => Self::Ready,
                _ => Self::Open,
            },
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Ready => "Ready",
            Self::Open => "Open",
            Self::ChecksRunning => "Checks running",
            Self::ChecksFailing => "Checks failing",
            Self::Draft => "Draft",
            Self::Merged => "Merged",
            Self::Closed => "Closed",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Self::Draft => icons::PR_DRAFT,
            Self::Merged => icons::PR_MERGED,
            Self::Closed => icons::PR_CLOSED,
            _ => icons::PR_OPEN,
        }
    }

    pub fn color(self, p: &Palette) -> Hsla {
        match self {
            Self::Ready | Self::Open => p.state_open,
            Self::ChecksRunning => p.pending,
            Self::ChecksFailing | Self::Closed => p.state_closed,
            Self::Draft => p.muted,
            Self::Merged => p.state_merged,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Badge::{self, *};

    #[test]
    fn state_wins_over_checks() {
        assert_eq!(Badge::of("merged", false, Some("failed")), Merged);
        assert_eq!(Badge::of("closed", false, Some("success")), Closed);
        assert_eq!(Badge::of("locked", false, None), Closed);
        assert_eq!(Badge::of("opened", true, Some("failed")), Draft);
    }

    #[test]
    fn open_changes_show_their_checks() {
        assert_eq!(Badge::of("opened", false, Some("failed")), ChecksFailing);
        assert_eq!(Badge::of("open", false, Some("failure")), ChecksFailing);
        assert_eq!(Badge::of("opened", false, Some("running")), ChecksRunning);
        assert_eq!(Badge::of("open", false, Some("pending")), ChecksRunning);
        assert_eq!(Badge::of("opened", false, Some("success")), Ready);
        assert_eq!(Badge::of("opened", false, None), Open);
        assert_eq!(Badge::of("opened", false, Some("canceled")), Open);
    }
}
