//! Parsed unified diffs and the line-number mapping needed to anchor comments.

use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
    Context,
    Added,
    Removed,
}

#[derive(Clone, Debug)]
pub struct DiffLine {
    pub kind: LineKind,
    pub old_no: Option<u32>,
    pub new_no: Option<u32>,
    pub text: Arc<str>,
}

#[derive(Clone, Debug)]
pub struct Hunk {
    pub old_start: u32,
    pub old_count: u32,
    pub new_start: u32,
    pub new_count: u32,
    /// Text after the second `@@` (usually the enclosing function).
    pub section: String,
    pub lines: Vec<DiffLine>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileStatus {
    Added,
    Deleted,
    Modified,
    Renamed,
}

#[derive(Clone, Debug)]
pub struct FileDiff {
    pub old_path: String,
    pub new_path: String,
    pub status: FileStatus,
    pub binary: bool,
    pub old_blob: Option<String>,
    pub new_blob: Option<String>,
    pub hunks: Vec<Hunk>,
}

impl FileDiff {
    /// The path shown to the user (new path unless the file was deleted).
    pub fn path(&self) -> &str {
        if self.status == FileStatus::Deleted {
            &self.old_path
        } else {
            &self.new_path
        }
    }
    pub fn additions(&self) -> usize {
        self.hunks
            .iter()
            .flat_map(|h| &h.lines)
            .filter(|l| l.kind == LineKind::Added)
            .count()
    }
    pub fn deletions(&self) -> usize {
        self.hunks
            .iter()
            .flat_map(|h| &h.lines)
            .filter(|l| l.kind == LineKind::Removed)
            .count()
    }
    pub fn line_count(&self) -> usize {
        self.hunks.iter().map(|h| h.lines.len()).sum()
    }

    /// Map a new-file line number to (old_line, new_line) as a comment position.
    /// Lines inside hunks map exactly; lines between hunks are unchanged and map by offset
    /// (only when `allow_outside_hunks`, which GitLab supports and GitHub does not).
    pub fn position_for_new_line(
        &self,
        new_no: u32,
        allow_outside_hunks: bool,
    ) -> Option<(Option<u32>, Option<u32>)> {
        let mut offset: i64 = 0; // old = new + offset for unchanged regions
        for h in &self.hunks {
            if new_no < h.new_start || (h.new_count == 0 && new_no <= h.new_start) {
                break;
            }
            if new_no < h.new_start + h.new_count.max(1) {
                for l in &h.lines {
                    if l.new_no == Some(new_no) {
                        return Some(match l.kind {
                            LineKind::Added => (None, Some(new_no)),
                            _ => (l.old_no, Some(new_no)),
                        });
                    }
                }
                return None;
            }
            offset = (h.old_start as i64 + h.old_count as i64)
                - (h.new_start as i64 + h.new_count as i64);
        }
        if !allow_outside_hunks || self.status == FileStatus::Added {
            return None;
        }
        let old = new_no as i64 + offset;
        (old >= 1).then_some((Some(old as u32), Some(new_no)))
    }

    /// Is this exact (old,new) pair a line inside one of the hunks?
    pub fn contains_position(&self, old: Option<u32>, new: Option<u32>) -> bool {
        self.hunks
            .iter()
            .flat_map(|h| &h.lines)
            .any(|l| match (old, new) {
                (_, Some(n)) if l.kind != LineKind::Removed => l.new_no == Some(n),
                (Some(o), None) => l.kind == LineKind::Removed && l.old_no == Some(o),
                _ => false,
            })
    }
}

fn parse_range(s: &str) -> (u32, u32) {
    let s = s.trim_start_matches(['-', '+']);
    match s.split_once(',') {
        Some((a, b)) => (a.parse().unwrap_or(0), b.parse().unwrap_or(0)),
        None => (s.parse().unwrap_or(0), 1),
    }
}

fn unquote_path(p: &str) -> String {
    let p = p.trim();
    if p.starts_with('"') && p.ends_with('"') && p.len() >= 2 {
        // Minimal C-style unquoting (git quotes paths with special chars).
        let inner = &p[1..p.len() - 1];
        let mut out = Vec::new();
        let bytes = inner.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                let c = bytes[i + 1];
                if c.is_ascii_digit() && i + 3 < bytes.len() {
                    if let Ok(v) = u8::from_str_radix(&inner[i + 1..i + 4], 8) {
                        out.push(v);
                        i += 4;
                        continue;
                    }
                }
                out.push(match c {
                    b'n' => b'\n',
                    b't' => b'\t',
                    other => other,
                });
                i += 2;
            } else {
                out.push(bytes[i]);
                i += 1;
            }
        }
        String::from_utf8_lossy(&out).into_owned()
    } else {
        p.to_string()
    }
}

fn strip_prefix(p: &str) -> String {
    let p = unquote_path(p);
    p.strip_prefix("a/")
        .or_else(|| p.strip_prefix("b/"))
        .unwrap_or(&p)
        .to_string()
}

/// Parse `git diff` output (with `a/` and `b/` prefixes).
pub fn parse(patch: &str) -> Vec<FileDiff> {
    let mut files: Vec<FileDiff> = Vec::new();
    let mut cur: Option<FileDiff> = None;
    let (mut old_no, mut new_no) = (0u32, 0u32);
    let (mut old_left, mut new_left) = (0u32, 0u32);

    let finish = |cur: &mut Option<FileDiff>, files: &mut Vec<FileDiff>| {
        if let Some(f) = cur.take() {
            files.push(f);
        }
    };

    for line in patch.split('\n') {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            finish(&mut cur, &mut files);
            // Best-effort split for paths; refined by ---/+++ and rename headers below.
            let (a, b) = split_diff_git(rest);
            cur = Some(FileDiff {
                old_path: a,
                new_path: b,
                status: FileStatus::Modified,
                binary: false,
                old_blob: None,
                new_blob: None,
                hunks: vec![],
            });
            continue;
        }
        let Some(f) = cur.as_mut() else { continue };
        if let Some(h) = f.hunks.last_mut().filter(|_| !line.starts_with("@@")) {
            // Inside a hunk body.
            if old_left > 0 || new_left > 0 {
                let (kind, text) = match line.as_bytes().first() {
                    Some(b'+') => (LineKind::Added, &line[1..]),
                    Some(b'-') => (LineKind::Removed, &line[1..]),
                    Some(b' ') => (LineKind::Context, &line[1..]),
                    None => (LineKind::Context, ""),
                    _ => continue,
                };
                let (o, n) = match kind {
                    LineKind::Added => {
                        new_left = new_left.saturating_sub(1);
                        new_no += 1;
                        (None, Some(new_no - 1))
                    }
                    LineKind::Removed => {
                        old_left = old_left.saturating_sub(1);
                        old_no += 1;
                        (Some(old_no - 1), None)
                    }
                    LineKind::Context => {
                        old_left = old_left.saturating_sub(1);
                        new_left = new_left.saturating_sub(1);
                        old_no += 1;
                        new_no += 1;
                        (Some(old_no - 1), Some(new_no - 1))
                    }
                };
                let text = text.strip_suffix('\r').unwrap_or(text);
                h.lines.push(DiffLine {
                    kind,
                    old_no: o,
                    new_no: n,
                    text: text.into(),
                });
                continue;
            }
            if line.starts_with('\\') {
                continue; // "\ No newline at end of file"
            }
        }
        if let Some(rest) = line.strip_prefix("@@ ") {
            let mut parts = rest.splitn(3, ' ');
            let old = parse_range(parts.next().unwrap_or("-0,0"));
            let new = parse_range(parts.next().unwrap_or("+0,0"));
            let section = parts
                .next()
                .unwrap_or("")
                .trim_start_matches("@@")
                .trim()
                .to_string();
            old_no = old.0;
            new_no = new.0;
            old_left = old.1;
            new_left = new.1;
            f.hunks.push(Hunk {
                old_start: old.0,
                old_count: old.1,
                new_start: new.0,
                new_count: new.1,
                section,
                lines: vec![],
            });
        } else if line.starts_with("new file mode") {
            f.status = FileStatus::Added;
        } else if line.starts_with("deleted file mode") {
            f.status = FileStatus::Deleted;
        } else if let Some(p) = line.strip_prefix("rename from ") {
            f.old_path = unquote_path(p);
            f.status = FileStatus::Renamed;
        } else if let Some(p) = line.strip_prefix("rename to ") {
            f.new_path = unquote_path(p);
            f.status = FileStatus::Renamed;
        } else if let Some(p) = line.strip_prefix("--- ") {
            if p != "/dev/null" {
                f.old_path = strip_prefix(p);
            }
        } else if let Some(p) = line.strip_prefix("+++ ") {
            if p != "/dev/null" {
                f.new_path = strip_prefix(p);
            }
        } else if let Some(rest) = line.strip_prefix("index ") {
            let ids = rest.split(' ').next().unwrap_or("");
            if let Some((a, b)) = ids.split_once("..") {
                let zero = |s: &str| s.chars().all(|c| c == '0');
                f.old_blob = (!zero(a)).then(|| a.to_string());
                f.new_blob = (!zero(b)).then(|| b.to_string());
            }
        } else if line.starts_with("Binary files ") || line.starts_with("GIT binary patch") {
            f.binary = true;
        }
    }
    finish(&mut cur, &mut files);
    files
}

fn split_diff_git(rest: &str) -> (String, String) {
    // "a/x b/x" — paths without spaces are the common case; quoted paths also appear.
    if rest.starts_with('"') {
        if let Some(end) = rest[1..].find("\" ") {
            let a = &rest[..end + 2];
            let b = &rest[end + 3..];
            return (strip_prefix(a), strip_prefix(b));
        }
    }
    if let Some(ix) = rest.find(" b/") {
        return (strip_prefix(&rest[..ix]), strip_prefix(&rest[ix + 1..]));
    }
    let mut it = rest.splitn(2, ' ');
    (
        strip_prefix(it.next().unwrap_or("")),
        strip_prefix(it.next().unwrap_or("")),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: &str = "diff --git a/src/a.rs b/src/a.rs\nindex 1111111..2222222 100644\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,4 +1,5 @@ fn main\n one\n-two\n+TWO\n+two and a half\n three\n four\n@@ -20,2 +21,2 @@\n twenty\n-x\n+y\ndiff --git a/new.txt b/new.txt\nnew file mode 100644\nindex 0000000..3333333\n--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1,2 @@\n+hello\n+world\ndiff --git a/old.rs b/renamed.rs\nsimilarity index 100%\nrename from old.rs\nrename to renamed.rs\n";

    #[test]
    fn parses_files_and_lines() {
        let files = parse(P);
        assert_eq!(files.len(), 3);
        let a = &files[0];
        assert_eq!(a.path(), "src/a.rs");
        assert_eq!(a.hunks.len(), 2);
        assert_eq!(a.hunks[0].section, "fn main");
        assert_eq!(a.additions(), 3);
        assert_eq!(a.deletions(), 2);
        let l = &a.hunks[0].lines[2];
        assert_eq!(
            (l.kind, l.old_no, l.new_no),
            (LineKind::Added, None, Some(2))
        );
        let l = &a.hunks[0].lines[4];
        assert_eq!(
            (l.kind, l.old_no, l.new_no),
            (LineKind::Context, Some(3), Some(4))
        );
        assert_eq!(files[1].status, FileStatus::Added);
        assert_eq!(files[1].new_blob.as_deref(), Some("3333333"));
        assert_eq!(files[1].old_blob, None);
        assert_eq!(files[2].status, FileStatus::Renamed);
        assert_eq!(files[2].old_path, "old.rs");
        assert_eq!(files[2].new_path, "renamed.rs");
    }

    #[test]
    fn maps_positions() {
        let files = parse(P);
        let a = &files[0];
        assert_eq!(a.position_for_new_line(2, false), Some((None, Some(2))));
        assert_eq!(a.position_for_new_line(4, false), Some((Some(3), Some(4))));
        // Between hunks: hunk 1 shifts new by +1.
        assert_eq!(a.position_for_new_line(10, true), Some((Some(9), Some(10))));
        assert_eq!(a.position_for_new_line(10, false), None);
        // After the last hunk (old 20..22 -> new 21..23, equal sizes, offset still -1).
        assert_eq!(
            a.position_for_new_line(30, true),
            Some((Some(29), Some(30)))
        );
    }
}
