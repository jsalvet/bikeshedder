//! Links to lines of a change on its forge's website, written the way its pages write them.

use crate::cli::ForgeKind;
use crate::diff_model::{FileDiff, LineKind};
use sha2::{Digest, Sha256};

/// A line of a file's diff, by its numbers before and after the change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineRef {
    pub old: Option<u32>,
    pub new: Option<u32>,
}

impl LineRef {
    pub fn new(old: Option<u32>, new: Option<u32>) -> Self {
        Self { old, new }
    }
}

/// Link to the lines from `first` to `last` of `diff`, a file of the change at `mr_url`.
/// GitHub highlights the range. A GitLab merge request's diff can point at one line only, so
/// the link goes to `first` there.
pub fn diff_lines(
    kind: ForgeKind,
    mr_url: &str,
    diff: &FileDiff,
    first: LineRef,
    last: LineRef,
) -> Option<String> {
    let url = mr_url.trim_end_matches('/');
    let path = diff.path();
    match kind {
        ForgeKind::GitHub => {
            let side = |l: LineRef| match (l.old, l.new) {
                (_, Some(n)) => Some(format!("R{n}")),
                (Some(o), None) => Some(format!("L{o}")),
                (None, None) => None,
            };
            let mut anchor = format!("diff-{}{}", sha256_hex(path), side(first)?);
            if last != first {
                anchor.push('-');
                anchor.push_str(&side(last)?);
            }
            Some(format!("{url}/files#{anchor}"))
        }
        ForgeKind::GitLab => {
            let (old, new) = gitlab_position(diff, first)?;
            let hash = sha1_smol::Sha1::from(path.as_bytes()).digest().to_string();
            Some(format!("{url}/diffs#{hash}_{old}_{new}"))
        }
    }
}

/// Permalink to lines `first..=last` of `path` at commit `sha`, in the repository the change
/// at `mr_url` goes into.
pub fn file_lines(
    kind: ForgeKind,
    mr_url: &str,
    sha: &str,
    path: &str,
    first: u32,
    last: u32,
) -> Option<String> {
    let url = mr_url.trim_end_matches('/');
    let path = path
        .split('/')
        .map(|s| urlencoding::encode(s).into_owned())
        .collect::<Vec<_>>()
        .join("/");
    let (first, last) = (first.min(last), first.max(last));
    match kind {
        ForgeKind::GitHub => {
            let repo = &url[..url.rfind("/pull/")?];
            let range = if first == last {
                format!("L{first}")
            } else {
                format!("L{first}-L{last}")
            };
            Some(format!("{repo}/blob/{sha}/{path}#{range}"))
        }
        ForgeKind::GitLab => {
            let repo = &url[..url.rfind("/-/merge_requests/")?];
            let range = if first == last {
                format!("L{first}")
            } else {
                format!("L{first}-{last}")
            };
            Some(format!("{repo}/-/blob/{sha}/{path}#{range}"))
        }
    }
}

/// The (old, new) pair GitLab names a diff line by. A line on one side only gets, for the
/// other side, the number of the next line there, as GitLab counts while it reads the hunk.
/// A line found by its new number if it has one, else by its old.
fn gitlab_position(diff: &FileDiff, line: LineRef) -> Option<(u32, u32)> {
    for h in &diff.hunks {
        let (mut old, mut new) = (h.old_start, h.new_start);
        for l in &h.lines {
            let found = match (line.old, line.new) {
                (_, Some(n)) => l.new_no == Some(n),
                (Some(o), None) => l.old_no == Some(o),
                (None, None) => return None,
            };
            if found {
                return Some((old, new));
            }
            match l.kind {
                LineKind::Added => new += 1,
                LineKind::Removed => old += 1,
                LineKind::Context => {
                    old += 1;
                    new += 1;
                }
            }
        }
    }
    // An unchanged line outside the hunks, opened from a gap.
    match line {
        LineRef {
            old: Some(o),
            new: Some(n),
        } => Some((o, n)),
        _ => None,
    }
}

/// Where removed line `old` of `diff` was taken out of the new version: the number of the line
/// that follows there.
pub fn new_side(diff: &FileDiff, old: u32) -> Option<u32> {
    gitlab_position(diff, LineRef::new(Some(old), None)).map(|(_, new)| new)
}

fn sha256_hex(s: &str) -> String {
    Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff_model::parse;

    const PATCH: &str = "\
diff --git a/src/main.rs b/src/main.rs
--- a/src/main.rs
+++ b/src/main.rs
@@ -10,4 +10,5 @@ fn main() {
 a
-b
+c
+d
 e
 f
";

    fn file() -> FileDiff {
        parse(PATCH).remove(0)
    }

    const GH: &str = "https://github.com/o/r/pull/7";
    const GL: &str = "https://gitlab.example.com/g/p/-/merge_requests/7";

    #[test]
    fn github_links_a_line_by_its_side() {
        let f = file();
        let hash = sha256_hex("src/main.rs");
        let added = LineRef::new(None, Some(11));
        assert_eq!(
            diff_lines(ForgeKind::GitHub, GH, &f, added, added).unwrap(),
            format!("{GH}/files#diff-{hash}R11")
        );
        let removed = LineRef::new(Some(11), None);
        assert_eq!(
            diff_lines(ForgeKind::GitHub, GH, &f, removed, removed).unwrap(),
            format!("{GH}/files#diff-{hash}L11")
        );
    }

    #[test]
    fn github_links_a_range_across_sides() {
        let f = file();
        let hash = sha256_hex("src/main.rs");
        let from = LineRef::new(Some(11), None);
        let to = LineRef::new(Some(12), Some(13));
        assert_eq!(
            diff_lines(ForgeKind::GitHub, GH, &f, from, to).unwrap(),
            format!("{GH}/files#diff-{hash}L11-R13")
        );
    }

    #[test]
    fn github_hashes_the_path_with_sha256() {
        assert_eq!(
            sha256_hex("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn gitlab_names_lines_by_both_counters() {
        let f = file();
        let hash = sha1_smol::Sha1::from("src/main.rs").digest().to_string();
        let link = |old, new| {
            let l = LineRef::new(old, new);
            diff_lines(ForgeKind::GitLab, GL, &f, l, l).unwrap()
        };
        assert_eq!(link(Some(10), Some(10)), format!("{GL}/diffs#{hash}_10_10"));
        // Removed: the new side is the line that comes next there.
        assert_eq!(link(Some(11), None), format!("{GL}/diffs#{hash}_11_11"));
        // Added: the old side is the line that comes next there.
        assert_eq!(link(None, Some(11)), format!("{GL}/diffs#{hash}_12_11"));
        assert_eq!(link(None, Some(12)), format!("{GL}/diffs#{hash}_12_12"));
        assert_eq!(link(Some(12), Some(13)), format!("{GL}/diffs#{hash}_12_13"));
        // Opened from a gap, outside the hunks.
        assert_eq!(link(Some(40), Some(41)), format!("{GL}/diffs#{hash}_40_41"));
    }

    #[test]
    fn gitlab_links_a_range_by_its_first_line() {
        let f = file();
        let hash = sha1_smol::Sha1::from("src/main.rs").digest().to_string();
        let link = diff_lines(
            ForgeKind::GitLab,
            GL,
            &f,
            LineRef::new(Some(11), None),
            LineRef::new(Some(12), Some(13)),
        );
        assert_eq!(link.unwrap(), format!("{GL}/diffs#{hash}_11_11"));
    }

    #[test]
    fn a_new_file_counts_its_old_side_from_zero() {
        let f = parse(
            "\
diff --git a/new.txt b/new.txt
new file mode 100644
--- /dev/null
+++ b/new.txt
@@ -0,0 +1,2 @@
+x
+y
",
        )
        .remove(0);
        let hash = sha1_smol::Sha1::from("new.txt").digest().to_string();
        let l = LineRef::new(None, Some(2));
        assert_eq!(
            diff_lines(ForgeKind::GitLab, GL, &f, l, l).unwrap(),
            format!("{GL}/diffs#{hash}_0_2")
        );
    }

    #[test]
    fn file_permalinks() {
        assert_eq!(
            file_lines(ForgeKind::GitHub, GH, "abc", "src/a b.rs", 5, 3).unwrap(),
            "https://github.com/o/r/blob/abc/src/a%20b.rs#L3-L5"
        );
        assert_eq!(
            file_lines(ForgeKind::GitHub, GH, "abc", "x.rs", 4, 4).unwrap(),
            "https://github.com/o/r/blob/abc/x.rs#L4"
        );
        assert_eq!(
            file_lines(ForgeKind::GitLab, GL, "abc", "src/x.rs", 3, 5).unwrap(),
            "https://gitlab.example.com/g/p/-/blob/abc/src/x.rs#L3-5"
        );
    }
}
