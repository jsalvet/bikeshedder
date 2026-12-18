//! GitLab/GitHub-flavoured markdown preprocessing on top of the GFM renderer:
//! suggestion blocks, `!123` / `#45` / `@user` references, emoji shortcodes, relative uploads.

use crate::cli::{ForgeKind, Target};

#[derive(Clone, Debug, PartialEq)]
pub enum Segment {
    Markdown(String),
    /// A ```suggestion block: replacement text for the commented lines.
    /// `above`/`below` extend the range (GitLab `suggestion:-1+2`).
    Suggestion {
        above: u32,
        below: u32,
        text: String,
    },
}

/// Split a comment body into markdown and suggestion segments.
pub fn split_suggestions(body: &str) -> Vec<Segment> {
    let mut out = Vec::new();
    let mut md = String::new();
    let mut lines = body.lines().peekable();
    while let Some(line) = lines.next() {
        let trimmed = line.trim_start();
        let fence = trimmed
            .chars()
            .take_while(|&c| c == '`' || c == '~')
            .count();
        if fence >= 3 && trimmed[fence..].trim_start().starts_with("suggestion") {
            let info = trimmed[fence..].trim();
            let (above, below) = parse_suggestion_range(info);
            let fence_str = &trimmed[..fence];
            let mut text = Vec::new();
            for l in lines.by_ref() {
                if l.trim_start().starts_with(fence_str)
                    && l.trim().chars().all(|c| c == '`' || c == '~')
                {
                    break;
                }
                text.push(l);
            }
            if !md.trim().is_empty() {
                out.push(Segment::Markdown(std::mem::take(&mut md)));
            }
            md.clear();
            out.push(Segment::Suggestion {
                above,
                below,
                text: text.join("\n"),
            });
            continue;
        }
        md.push_str(line);
        md.push('\n');
    }
    if !md.trim().is_empty() {
        out.push(Segment::Markdown(md));
    }
    out
}

fn parse_suggestion_range(info: &str) -> (u32, u32) {
    // "suggestion:-1+2"
    let Some(spec) = info.strip_prefix("suggestion:") else {
        return (0, 0);
    };
    let mut above = 0;
    let mut below = 0;
    if let Some(rest) = spec.strip_prefix('-') {
        let (a, b) = rest.split_once('+').unwrap_or((rest, "0"));
        above = a.parse().unwrap_or(0);
        below = b.parse().unwrap_or(0);
    }
    (above, below)
}

const EMOJI: &[(&str, &str)] = &[
    ("thumbsup", "👍"),
    ("+1", "👍"),
    ("thumbsdown", "👎"),
    ("-1", "👎"),
    ("smile", "😄"),
    ("smiley", "😃"),
    ("grin", "😁"),
    ("joy", "😂"),
    ("laughing", "😆"),
    ("wink", "😉"),
    ("blush", "😊"),
    ("heart", "❤️"),
    ("tada", "🎉"),
    ("rocket", "🚀"),
    ("eyes", "👀"),
    ("fire", "🔥"),
    ("warning", "⚠️"),
    ("bug", "🐛"),
    ("white_check_mark", "✅"),
    ("heavy_check_mark", "✔️"),
    ("x", "❌"),
    ("question", "❓"),
    ("exclamation", "❗"),
    ("thinking", "🤔"),
    ("thinking_face", "🤔"),
    ("ok_hand", "👌"),
    ("clap", "👏"),
    ("pray", "🙏"),
    ("100", "💯"),
    ("bulb", "💡"),
    ("memo", "📝"),
    ("construction", "🚧"),
    ("lock", "🔒"),
    ("sparkles", "✨"),
    ("zap", "⚡"),
    ("boom", "💥"),
    ("sweat_smile", "😅"),
    ("confused", "😕"),
    ("slight_smile", "🙂"),
    ("raised_hands", "🙌"),
    ("muscle", "💪"),
    ("point_right", "👉"),
    ("star", "⭐"),
    ("recycle", "♻️"),
    ("hourglass", "⌛"),
    ("nerd", "🤓"),
];

fn emoji(code: &str) -> Option<&'static str> {
    EMOJI.iter().find(|(k, _)| *k == code).map(|(_, v)| *v)
}

/// Rewrite references, emoji and relative upload links in markdown text (outside code).
pub fn preprocess(md: &str, target: &Target) -> String {
    let base = format!("https://{}/{}", target.host, target.project);
    let host_base = format!("https://{}", target.host);
    let mut out = String::with_capacity(md.len() + 64);
    let mut in_fence: Option<String> = None;
    for line in md.split_inclusive('\n') {
        let trimmed = line.trim_start();
        let fence: String = trimmed
            .chars()
            .take_while(|&c| c == '`' || c == '~')
            .collect();
        if fence.len() >= 3 {
            match &in_fence {
                Some(f) if trimmed.starts_with(f.as_str()) => in_fence = None,
                None => in_fence = Some(fence),
                _ => {}
            }
            out.push_str(line);
            continue;
        }
        if in_fence.is_some() || line.starts_with("    ") {
            out.push_str(line);
            continue;
        }
        // Process segments outside inline code spans. A code span holding just a commit hash,
        // the usual way to quote one, becomes a link around the code.
        let parts: Vec<&str> = line.split('`').collect();
        for (i, part) in parts.iter().enumerate() {
            if i % 2 == 0 {
                out.push_str(&absolute_links(
                    &rewrite_inline(part, target, &base, &host_base),
                    &host_base,
                ));
            } else if i + 1 < parts.len() {
                if is_sha(part) {
                    out.push_str(&format!("[`{part}`]({})", commit_url(target, &base, part)));
                } else {
                    out.push('`');
                    out.push_str(part);
                    out.push('`');
                }
            } else {
                // A backtick with no partner is plain text.
                out.push('`');
                out.push_str(part);
            }
        }
    }
    out
}

/// Host-relative link targets (`](/group/project/-/…)`, as GitLab writes them in system notes)
/// get the host, so they open. Uploads are left to the project-relative rewrite before this.
fn absolute_links(s: &str, host_base: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find("](/") {
        out.push_str(&rest[..i + 2]);
        rest = &rest[i + 2..];
        if !rest.starts_with("//") && !rest.starts_with("/uploads/") {
            out.push_str(host_base);
        }
    }
    out.push_str(rest);
    out
}

fn rewrite_inline(s: &str, target: &Target, base: &str, host_base: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    let boundary = |i: usize| {
        i == 0
            || !(chars[i - 1].is_alphanumeric()
                || chars[i - 1] == '/'
                || chars[i - 1] == '['
                || chars[i - 1] == '('
                || chars[i - 1] == '&')
    };
    while i < chars.len() {
        let c = chars[i];
        // Relative uploads: (/uploads/...)
        if c == '(' && s[char_byte(&chars, i)..].starts_with("(/uploads/") {
            out.push('(');
            out.push_str(base);
            i += 1;
            continue;
        }
        // Hashes and project paths only at the start of a word, so a URL's host or path
        // (`x.io/a/b#3`, `…/commit/57f93dc`) is never taken for one.
        let word_start = i == 0
            || chars[i - 1].is_whitespace()
            || matches!(chars[i - 1], '(' | '"' | '\'' | '*' | '_');
        if word_start && c.is_ascii_alphanumeric() {
            if let Some((md, end)) = word_reference(&chars, i, target, base, host_base) {
                out.push_str(&md);
                i = end;
                continue;
            }
        }
        if (c == '!' || c == '#')
            && boundary(i)
            && chars.get(i + 1).is_some_and(|d| d.is_ascii_digit())
        {
            // Avoid image syntax `![`
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_ascii_digit() {
                j += 1;
            }
            let num: String = chars[i + 1..j].iter().collect();
            let url = match (target.kind, c) {
                (ForgeKind::GitLab, '!') => Some(format!("{base}/-/merge_requests/{num}")),
                (ForgeKind::GitLab, '#') => Some(format!("{base}/-/issues/{num}")),
                (ForgeKind::GitHub, '#') => Some(format!("{base}/issues/{num}")),
                _ => None,
            };
            if let Some(url) = url {
                out.push_str(&format!("[{c}{num}]({url})"));
                i = j;
                continue;
            }
        }
        if c == '@'
            && boundary(i)
            && chars
                .get(i + 1)
                .is_some_and(|d| d.is_alphanumeric() || *d == '_')
        {
            let mut j = i + 1;
            while j < chars.len()
                && (chars[j].is_alphanumeric() || matches!(chars[j], '_' | '-' | '.'))
            {
                j += 1;
            }
            while j > i + 1 && chars[j - 1] == '.' {
                j -= 1;
            }
            let user: String = chars[i + 1..j].iter().collect();
            out.push_str(&format!("[@{user}]({host_base}/{user})"));
            i = j;
            continue;
        }
        if c == ':' {
            if let Some(end) = chars[i + 1..].iter().take(32).position(|&x| x == ':') {
                let code: String = chars[i + 1..i + 1 + end].iter().collect();
                if !code.is_empty()
                    && code
                        .chars()
                        .all(|x| x.is_ascii_alphanumeric() || x == '_' || x == '+' || x == '-')
                {
                    if let Some(e) = emoji(&code) {
                        out.push_str(e);
                        i += end + 2;
                        continue;
                    }
                }
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

/// The end of the run of characters from `i` that satisfy `f`.
fn run(chars: &[char], i: usize, f: impl Fn(char) -> bool) -> usize {
    let mut j = i;
    while j < chars.len() && f(chars[j]) {
        j += 1;
    }
    j
}

/// Whether nothing word-like follows position `j`.
fn ends_word(chars: &[char], j: usize) -> bool {
    j == chars.len() || !(chars[j].is_alphanumeric() || chars[j] == '_')
}

/// A reference that starts a word at `i`, as a markdown link, and where it ends: a pasted
/// forge URL, `GH-12`, another project's MR, issue or commit, a commit range, or a hash.
fn word_reference(
    chars: &[char],
    i: usize,
    target: &Target,
    base: &str,
    host_base: &str,
) -> Option<(String, usize)> {
    let at = |j: usize, s: &str| {
        s.chars()
            .enumerate()
            .all(|(k, c)| chars.get(j + k) == Some(&c))
    };

    if at(i, "https://") || at(i, "http://") {
        let end = url_end(chars, i);
        let url: String = chars[i..end].iter().collect();
        // A markdown link's target stays as written; so does a URL that isn't the forge's.
        let in_link = i >= 2 && chars[i - 1] == '(' && chars[i - 2] == ']';
        let md = match (in_link, short_label(&url, target)) {
            (false, Some(label)) => format!("[{label}]({url})"),
            _ => url,
        };
        return Some((md, end));
    }

    if target.kind == ForgeKind::GitHub && at(i, "GH-") {
        let k = run(chars, i + 3, |c| c.is_ascii_digit());
        if k > i + 3 && ends_word(chars, k) {
            let num: String = chars[i + 3..k].iter().collect();
            return Some((format!("[GH-{num}]({base}/issues/{num})"), k));
        }
    }

    // `group/project!12`, `owner/repo#12`, `group/project@57f93dc`, or (GitLab) a project in
    // this project's group, `project!12`.
    let j = run(chars, i, |c| {
        c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/')
    });
    let path: String = chars[i..j].iter().collect();
    let tidy = !path.starts_with('/') && !path.ends_with('/') && !path.ends_with('.');
    match chars.get(j) {
        Some(&sigil @ ('!' | '#')) if tidy => {
            let k = run(chars, j + 1, |c| c.is_ascii_digit());
            if k > j + 1 && ends_word(chars, k) {
                let num: String = chars[j + 1..k].iter().collect();
                let project = if path.contains('/') {
                    Some(path.clone())
                } else if target.kind == ForgeKind::GitLab
                    && path.chars().any(|c| c.is_ascii_alphabetic())
                {
                    target
                        .project
                        .rsplit_once('/')
                        .map(|(group, _)| format!("{group}/{path}"))
                } else {
                    None
                };
                let url = project.and_then(|project| {
                    let project = format!("{host_base}/{project}");
                    match (target.kind, sigil) {
                        (ForgeKind::GitLab, '!') => {
                            Some(format!("{project}/-/merge_requests/{num}"))
                        }
                        (ForgeKind::GitLab, _) => Some(format!("{project}/-/issues/{num}")),
                        (ForgeKind::GitHub, '#') => Some(format!("{project}/issues/{num}")),
                        _ => None,
                    }
                });
                if let Some(url) = url {
                    return Some((format!("[{path}{sigil}{num}]({url})"), k));
                }
            }
        }
        Some('@') if tidy && path.contains('/') => {
            let k = run(chars, j + 1, |c| c.is_ascii_hexdigit());
            let sha: String = chars[j + 1..k].iter().collect();
            if ends_word(chars, k) && is_sha(&sha) {
                let url = commit_url_in(target.kind, &format!("{host_base}/{path}"), &sha);
                return Some((format!("[{path}@{sha}]({url})"), k));
            }
        }
        _ => {}
    }

    // A commit hash, or a range of two: `57f93dc...4c15e21` (or `..`).
    let j = run(chars, i, |c| c.is_ascii_hexdigit());
    let from: String = chars[i..j].iter().collect();
    if !is_sha(&from) {
        return None;
    }
    let dots = run(chars, j, |c| c == '.') - j;
    if dots == 2 || dots == 3 {
        let k = run(chars, j + dots, |c| c.is_ascii_hexdigit());
        let to: String = chars[j + dots..k].iter().collect();
        if ends_word(chars, k) && is_sha(&to) {
            let range: String = chars[i..k].iter().collect();
            let url = match target.kind {
                ForgeKind::GitLab => format!("{base}/-/compare/{range}"),
                ForgeKind::GitHub => format!("{base}/compare/{range}"),
            };
            return Some((format!("[{range}]({url})"), k));
        }
    }
    ends_word(chars, j).then(|| (format!("[{from}]({})", commit_url(target, base, &from)), j))
}

/// Where a bare URL starting at `i` ends: at whitespace, leaving off trailing punctuation and
/// a closing parenthesis it didn't open, as GitHub does.
fn url_end(chars: &[char], i: usize) -> usize {
    let mut end = run(chars, i, |c| !c.is_whitespace() && !matches!(c, '<' | '>'));
    loop {
        let Some(&last) = chars[i..end].last() else {
            break;
        };
        let opens = chars[i..end].iter().filter(|&&c| c == '(').count();
        let closes = chars[i..end].iter().filter(|&&c| c == ')').count();
        if matches!(
            last,
            '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '"' | '*' | '_'
        ) || (last == ')' && closes > opens)
        {
            end -= 1;
        } else {
            break;
        }
    }
    end
}

/// How GitLab and GitHub show a pasted link to one of their MRs, PRs, issues or commits:
/// `!12`, `#12`, `57f93dc`, or `group/project!12` for another project, plus "(comment)" for a
/// link to a comment. `None` for any other URL.
fn short_label(url: &str, target: &Target) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let (host, path) = rest.split_once('/')?;
    if !host.eq_ignore_ascii_case(&target.host) {
        return None;
    }
    let (path, fragment) = path.split_once('#').unwrap_or((path, ""));
    let path = path.split('?').next().unwrap_or(path);
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let (project, kind, id) = match target.kind {
        ForgeKind::GitLab => {
            let dash = segs.iter().position(|s| *s == "-")?;
            (
                segs[..dash].join("/"),
                *segs.get(dash + 1)?,
                *segs.get(dash + 2)?,
            )
        }
        ForgeKind::GitHub => {
            let (kind, id) = match segs.get(2..)? {
                ["pull", _, "commits", sha, ..] => ("commit", *sha),
                [kind, id, ..] => (*kind, *id),
                _ => return None,
            };
            (segs.get(..2)?.join("/"), kind, id)
        }
    };
    let prefix = if project == target.project {
        String::new()
    } else {
        project
    };
    let label = match kind {
        "merge_requests" if id.chars().all(|c| c.is_ascii_digit()) => format!("{prefix}!{id}"),
        "issues" | "pull" | "work_items" if id.chars().all(|c| c.is_ascii_digit()) => {
            format!("{prefix}#{id}")
        }
        "commit" | "commits" if is_sha(id) => {
            let short = &id[..7];
            if prefix.is_empty() {
                short.to_string()
            } else {
                format!("{prefix}@{short}")
            }
        }
        _ => return None,
    };
    let numbered = |p: &str| {
        fragment
            .strip_prefix(p)
            .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
    };
    let comment = [
        "note_",
        "issuecomment-",
        "discussion_r",
        "pullrequestreview-",
        "r",
    ]
    .into_iter()
    .any(numbered);
    Some(if comment {
        format!("{label} (comment)")
    } else {
        label
    })
}

fn commit_url_in(kind: ForgeKind, project_url: &str, sha: &str) -> String {
    match kind {
        ForgeKind::GitLab => format!("{project_url}/-/commit/{sha}"),
        ForgeKind::GitHub => format!("{project_url}/commit/{sha}"),
    }
}

/// Whether `s` looks like a commit hash: 7 to 40 hex digits, with both a digit and a letter
/// (so plain numbers and words like "decade" don't count).
fn is_sha(s: &str) -> bool {
    (7..=40).contains(&s.len())
        && s.chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        && s.chars().any(|c| c.is_ascii_digit())
        && s.chars().any(|c| c.is_ascii_alphabetic())
}

fn commit_url(target: &Target, base: &str, sha: &str) -> String {
    match target.kind {
        ForgeKind::GitLab => format!("{base}/-/commit/{sha}"),
        ForgeKind::GitHub => format!("{base}/commit/{sha}"),
    }
}

fn char_byte(chars: &[char], i: usize) -> usize {
    chars[..i].iter().map(|c| c.len_utf8()).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t() -> Target {
        Target {
            kind: ForgeKind::GitLab,
            host: "gl.example".into(),
            project: "g/p".into(),
            number: 1,
        }
    }

    #[test]
    fn host_relative_links_get_the_host() {
        let md = preprocess(
            "changed this line in [version 24 of the diff](/g/p/-/merge_requests/1/diffs?diff_id=7)",
            &t(),
        );
        assert_eq!(
            md,
            "changed this line in [version 24 of the diff](https://gl.example/g/p/-/merge_requests/1/diffs?diff_id=7)"
        );
        assert_eq!(
            preprocess("![shot](/uploads/abc/a.png)", &t()),
            "![shot](https://gl.example/g/p/uploads/abc/a.png)",
            "uploads belong to the project"
        );
        assert_eq!(
            preprocess("[x](//cdn.example/a)", &t()),
            "[x](//cdn.example/a)"
        );
    }

    #[test]
    fn suggestions() {
        let segs = split_suggestions("Try this:\n```suggestion:-1+2\nlet x = 1;\n```\nthanks");
        assert_eq!(segs.len(), 3);
        assert_eq!(
            segs[1],
            Segment::Suggestion {
                above: 1,
                below: 2,
                text: "let x = 1;".into()
            }
        );
        let segs = split_suggestions("```suggestion\nfoo\nbar\n```");
        assert_eq!(
            segs,
            vec![Segment::Suggestion {
                above: 0,
                below: 0,
                text: "foo\nbar".into()
            }]
        );
    }

    #[test]
    fn references() {
        let out = preprocess(
            "see !12 and #3, ping @alice. :tada: `!99 @x` ![img](/uploads/abc/a.png)",
            &t(),
        );
        assert!(out.contains("[!12](https://gl.example/g/p/-/merge_requests/12)"));
        assert!(out.contains("[#3](https://gl.example/g/p/-/issues/3)"));
        assert!(out.contains("[@alice](https://gl.example/alice)."));
        assert!(out.contains("🎉"));
        assert!(out.contains("`!99 @x`"));
        assert!(out.contains("![img](https://gl.example/g/p/uploads/abc/a.png)"));
    }

    #[test]
    fn commit_hashes_link_to_the_commit() {
        let out = preprocess(
            "fixed in 57f93dc and `4c15e21`, not 1234567, decade, `deadbeefx` or abc1234def!",
            &t(),
        );
        assert!(
            out.contains("[57f93dc](https://gl.example/g/p/-/commit/57f93dc)"),
            "{out}"
        );
        assert!(
            out.contains("[`4c15e21`](https://gl.example/g/p/-/commit/4c15e21)"),
            "{out}"
        );
        assert!(
            out.contains(" 1234567,") && out.contains(" decade,") && out.contains("`deadbeefx`"),
            "{out}"
        );
        assert!(
            out.contains("[abc1234def](https://gl.example/g/p/-/commit/abc1234def)!"),
            "{out}"
        );
        assert!(
            preprocess("(57f93dc)", &t())
                .contains("([57f93dc](https://gl.example/g/p/-/commit/57f93dc))")
        );
        let gh = Target {
            kind: ForgeKind::GitHub,
            host: "github.com".into(),
            project: "o/r".into(),
            number: 1,
        };
        assert!(
            preprocess("see 57f93dc", &gh)
                .contains("[57f93dc](https://github.com/o/r/commit/57f93dc)")
        );
    }

    #[test]
    fn references_to_other_projects() {
        let out = preprocess(
            "see other/proj!12 and grp/sub/lib#4; not a/b or https://x.io/a/b#3",
            &t(),
        );
        assert!(
            out.contains("[other/proj!12](https://gl.example/other/proj/-/merge_requests/12)"),
            "{out}"
        );
        assert!(
            out.contains("[grp/sub/lib#4](https://gl.example/grp/sub/lib/-/issues/4)"),
            "{out}"
        );
        assert!(
            out.contains("https://x.io/a/b#3") && !out.contains("[x.io"),
            "{out}"
        );
        let gh = Target {
            kind: ForgeKind::GitHub,
            host: "github.com".into(),
            project: "o/r".into(),
            number: 1,
        };
        assert!(
            preprocess("fixes other/repo#9", &gh)
                .contains("[other/repo#9](https://github.com/other/repo/issues/9)")
        );
    }

    #[test]
    fn pasted_links_are_shortened() {
        let out = preprocess(
            "see https://gl.example/g/p/-/merge_requests/12, https://gl.example/g/p/-/issues/3#note_99 \
             and (https://gl.example/other/x/-/merge_requests/5/diffs) or https://gl.example/g/p/-/commit/57f93dcabc1234.",
            &t(),
        );
        assert!(
            out.contains("[!12](https://gl.example/g/p/-/merge_requests/12),"),
            "{out}"
        );
        assert!(
            out.contains("[#3 (comment)](https://gl.example/g/p/-/issues/3#note_99)"),
            "{out}"
        );
        assert!(
            out.contains("([other/x!5](https://gl.example/other/x/-/merge_requests/5/diffs))"),
            "{out}"
        );
        assert!(
            out.contains("[57f93dc](https://gl.example/g/p/-/commit/57f93dcabc1234)."),
            "{out}"
        );

        let gh = Target {
            kind: ForgeKind::GitHub,
            host: "github.com".into(),
            project: "o/r".into(),
            number: 1,
        };
        let out = preprocess(
            "https://github.com/o/r/pull/7#issuecomment-1 https://github.com/x/y/issues/2 https://github.com/o/r/pull/7/commits/57f93dcabc",
            &gh,
        );
        assert!(
            out.contains("[#7 (comment)](https://github.com/o/r/pull/7#issuecomment-1)"),
            "{out}"
        );
        assert!(
            out.contains("[x/y#2](https://github.com/x/y/issues/2)"),
            "{out}"
        );
        assert!(
            out.contains("[57f93dc](https://github.com/o/r/pull/7/commits/57f93dcabc)"),
            "{out}"
        );
    }

    #[test]
    fn other_urls_and_link_targets_are_left_alone() {
        let input = "[the MR](https://gl.example/g/p/-/merge_requests/12) and https://example.com/a/-/issues/1 and https://gl.example/g/p/-/tree/main";
        assert_eq!(preprocess(input, &t()), input);
    }

    #[test]
    fn ranges_project_hashes_and_short_forms() {
        let out = preprocess(
            "diff 57f93dc...4c15e21 or 57f93dc..4c15e21, fixed in other/lib@4c15e21, see lib!3 and lib#4",
            &t(),
        );
        assert!(
            out.contains("[57f93dc...4c15e21](https://gl.example/g/p/-/compare/57f93dc...4c15e21)"),
            "{out}"
        );
        assert!(
            out.contains("[57f93dc..4c15e21](https://gl.example/g/p/-/compare/57f93dc..4c15e21)"),
            "{out}"
        );
        assert!(
            out.contains("[other/lib@4c15e21](https://gl.example/other/lib/-/commit/4c15e21)"),
            "{out}"
        );
        assert!(
            out.contains("[lib!3](https://gl.example/g/lib/-/merge_requests/3)"),
            "lib is in this project's group: {out}"
        );
        assert!(
            out.contains("[lib#4](https://gl.example/g/lib/-/issues/4)"),
            "{out}"
        );
        assert!(!preprocess("mail me@example.com", &t()).contains('['));

        let gh = Target {
            kind: ForgeKind::GitHub,
            host: "github.com".into(),
            project: "o/r".into(),
            number: 1,
        };
        let out = preprocess(
            "fixes GH-12, not GH-12a; see x/y@57f93dc and 57f93dc...4c15e21",
            &gh,
        );
        assert!(
            out.contains("[GH-12](https://github.com/o/r/issues/12)"),
            "{out}"
        );
        assert!(out.contains("GH-12a"), "{out}");
        assert!(
            out.contains("[x/y@57f93dc](https://github.com/x/y/commit/57f93dc)"),
            "{out}"
        );
        assert!(
            out.contains("[57f93dc...4c15e21](https://github.com/o/r/compare/57f93dc...4c15e21)"),
            "{out}"
        );
        assert!(
            !preprocess("lib#4", &gh).contains('['),
            "no same-owner shorthand on GitHub"
        );
    }

    #[test]
    fn unclosed_backticks_and_plain_code_are_kept() {
        assert_eq!(preprocess("a `b` c `d", &t()), "a `b` c `d");
    }

    #[test]
    fn fenced_code_untouched() {
        let out = preprocess("```\n@user #1\n```\n", &t());
        assert_eq!(out, "```\n@user #1\n```\n");
    }
}
