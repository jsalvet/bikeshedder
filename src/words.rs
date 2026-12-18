//! Which words changed within changed lines, so an edit stands out from the rest of its line.
//!
//! The removed and added lines of a block are paired by the words they share, in order. Each
//! pair is then compared word by word. Lines that have too little in common were rewritten
//! rather than edited: marking nearly all of one would only add noise, so they stay plain.

use crate::diff_model::{DiffLine, LineKind};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

/// The changed byte ranges of a line, in order and apart from each other. `None`: nothing to
/// mark, as in an unchanged line, or one added, removed or rewritten as a whole.
pub type Changed = Option<Arc<[Range<usize>]>>;

/// The changed words of one file's diff.
#[derive(Debug, Default)]
pub struct FileWords {
    /// Per hunk, per line.
    pub hunks: Vec<Vec<Changed>>,
    /// Per [`MovedEdit`](crate::classify::MovedEdit) of the file: its old lines, then its new ones.
    pub moved: Vec<(Vec<Changed>, Vec<Changed>)>,
}

/// How much of their words two lines must share to count as an edit of each other, in
/// thousandths: 1000 when they have the same words, 0 when they have none in common.
const MIN_SHARED: usize = 400;

/// The most word comparisons to spend on pairing the lines of one block. A larger block is
/// paired line by line if both sides are as long, and not at all otherwise.
const PAIRING_BUDGET: usize = 4_000_000;

/// The largest table for comparing two lines word by word. Between longer ones, everything
/// from the first difference to the last counts as changed.
const MAX_CELLS: usize = 250_000;

/// The changed words of each line of a hunk.
pub fn in_hunk(lines: &[DiffLine]) -> Vec<Changed> {
    let mut out = vec![None; lines.len()];
    let run = |from: usize, kind: LineKind| {
        from + lines[from..].iter().take_while(|l| l.kind == kind).count()
    };
    let mut at = 0;
    while at < lines.len() {
        let mid = run(at, LineKind::Removed);
        let end = run(mid, LineKind::Added);
        if mid > at && end > mid {
            let (old, new) = between(&lines[at..mid], &lines[mid..end]);
            for (slot, changed) in out[at..end].iter_mut().zip(old.into_iter().chain(new)) {
                *slot = changed;
            }
        }
        at = end.max(at + 1);
    }
    out
}

/// The changed words of lines that became other lines.
pub fn between(old: &[DiffLine], new: &[DiffLine]) -> (Vec<Changed>, Vec<Changed>) {
    let (mut old_out, mut new_out) = (vec![None; old.len()], vec![None; new.len()]);
    let old: Vec<Vec<Token>> = old.iter().map(|l| tokens(&l.text)).collect();
    let new: Vec<Vec<Token>> = new.iter().map(|l| tokens(&l.text)).collect();
    for (i, j) in pair_lines(&old, &new) {
        (old_out[i], new_out[j]) = compare(&old[i], &new[j]);
    }
    (old_out, new_out)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TokenKind {
    Word,
    Space,
    Symbol,
}

#[derive(Clone, Copy, Debug)]
struct Token<'a> {
    kind: TokenKind,
    start: usize,
    text: &'a str,
}

impl Token<'_> {
    fn end(&self) -> usize {
        self.start + self.text.len()
    }
    /// What keeping this token is worth: words matter most, and spaces only break ties.
    fn weight(&self) -> u32 {
        match self.kind {
            TokenKind::Word => 10,
            TokenKind::Symbol => 3,
            TokenKind::Space => 1,
        }
    }
}

/// Split a line into words, runs of spaces and single symbols. Its indentation is left out:
/// code that moved a level in or out would otherwise be marked on every line.
fn tokens(line: &str) -> Vec<Token<'_>> {
    #[derive(Clone, Copy, PartialEq)]
    enum Class {
        Word,
        Space,
        /// Emoji and other symbols made of several characters stay whole.
        Wide,
        /// A token of its own.
        Single,
    }
    let class = |c: char| match c {
        '_' | '\u{300}'..='\u{36f}' => Class::Word,
        c if c.is_whitespace() => Class::Space,
        c if c.is_ascii() && !c.is_ascii_alphanumeric() => Class::Single,
        // Chinese and Japanese don't put spaces between words.
        '\u{3040}'..='\u{30ff}'
        | '\u{3400}'..='\u{9fff}'
        | '\u{f900}'..='\u{faff}'
        | '\u{20000}'..='\u{3ffff}' => Class::Single,
        c if c.is_alphanumeric() => Class::Word,
        _ => Class::Wide,
    };
    let mut out: Vec<Token> = vec![];
    let mut last = Class::Single;
    let indent = line.len() - line.trim_start().len();
    for (i, c) in line[indent..].char_indices() {
        let (start, class) = (indent + i, class(c));
        let end = start + c.len_utf8();
        match out.last_mut() {
            Some(t) if class == last && class != Class::Single => t.text = &line[t.start..end],
            _ => {
                let kind = match class {
                    Class::Word => TokenKind::Word,
                    Class::Space => TokenKind::Space,
                    Class::Single if c.is_alphanumeric() => TokenKind::Word,
                    Class::Single | Class::Wide => TokenKind::Symbol,
                };
                out.push(Token {
                    kind,
                    start,
                    text: &line[start..end],
                });
            }
        }
        last = class;
    }
    out
}

/// How alike two lines are in thousandths, from how many words each has and how many they share.
fn shared(common: usize, old: usize, new: usize) -> usize {
    (2000 * common).checked_div(old + new).unwrap_or(0)
}

/// A line as its words, numbered and sorted to compare quickly, and whether it has any: lines of
/// symbols alone go by those.
struct Bag {
    words: bool,
    ids: Vec<u32>,
}

fn bags<'a>(lines: &[Vec<Token<'a>>], ids: &mut HashMap<&'a str, u32>) -> Vec<Bag> {
    let mut id = |t: &Token<'a>| {
        let next = ids.len() as u32;
        *ids.entry(t.text).or_insert(next)
    };
    lines
        .iter()
        .map(|line| {
            let words = line.iter().any(|t| t.kind == TokenKind::Word);
            let kind = if words {
                TokenKind::Word
            } else {
                TokenKind::Symbol
            };
            let mut ids: Vec<u32> = line
                .iter()
                .filter(|t| t.kind == kind)
                .map(&mut id)
                .collect();
            ids.sort_unstable();
            Bag { words, ids }
        })
        .collect()
}

/// How alike two lines are, by the words they share in any order.
fn alike(a: &Bag, b: &Bag) -> usize {
    if a.words != b.words {
        return 0;
    }
    let (mut i, mut j, mut common) = (0, 0, 0);
    while i < a.ids.len() && j < b.ids.len() {
        match a.ids[i].cmp(&b.ids[j]) {
            Ordering::Less => i += 1,
            Ordering::Greater => j += 1,
            Ordering::Equal => (i, j, common) = (i + 1, j + 1, common + 1),
        }
    }
    shared(common, a.ids.len(), b.ids.len())
}

/// Match up the lines that became each other, as (old, new) indexes. Pairs don't cross, and
/// together are as alike as possible.
fn pair_lines<'a>(old: &[Vec<Token<'a>>], new: &[Vec<Token<'a>>]) -> Vec<(usize, usize)> {
    let mut ids = HashMap::new();
    let (a, b) = (bags(old, &mut ids), bags(new, &mut ids));
    let (n, m) = (a.len(), b.len());
    let size = |lines: &[Bag]| lines.iter().map(|l| l.ids.len() + 1).sum::<usize>();
    if size(&a) * m + size(&b) * n > PAIRING_BUDGET {
        return if n == m {
            (0..n).map(|i| (i, i)).collect()
        } else {
            vec![]
        };
    }

    // best[i][j]: the most that lines from old `i` and new `j` on can have in common.
    let width = m + 1;
    let mut best = vec![0usize; (n + 1) * width];
    let mut paired = vec![false; n * m];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            let skip = best[(i + 1) * width + j].max(best[i * width + j + 1]);
            let score = alike(&a[i], &b[j]);
            let pair = score + best[(i + 1) * width + j + 1];
            paired[i * m + j] = score >= MIN_SHARED && pair >= skip;
            best[i * width + j] = if paired[i * m + j] { pair } else { skip };
        }
    }
    let (mut i, mut j, mut out) = (0, 0, vec![]);
    while i < n && j < m {
        if paired[i * m + j] {
            out.push((i, j));
            (i, j) = (i + 1, j + 1);
        } else if best[(i + 1) * width + j] >= best[i * width + j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    out
}

/// The changed ranges of two lines, or nothing if they share too little.
fn compare(old: &[Token], new: &[Token]) -> (Changed, Changed) {
    let same = |a: &Token, b: &Token| a.text == b.text;
    let prefix = old.iter().zip(new).take_while(|(a, b)| same(a, b)).count();
    let suffix = old[prefix..]
        .iter()
        .rev()
        .zip(new[prefix..].iter().rev())
        .take_while(|(a, b)| same(a, b))
        .count();
    let (mut old_kept, mut new_kept) = (vec![true; old.len()], vec![true; new.len()]);
    let (a, b) = (
        &old[prefix..old.len() - suffix],
        &new[prefix..new.len() - suffix],
    );
    let (n, m) = (a.len(), b.len());
    old_kept[prefix..prefix + n].fill(false);
    new_kept[prefix..prefix + m].fill(false);
    if n * m <= MAX_CELLS {
        // best[i][j]: the most weight that tokens from `i` and `j` on can keep.
        let width = m + 1;
        let mut best = vec![0u32; (n + 1) * width];
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                let skip = best[(i + 1) * width + j].max(best[i * width + j + 1]);
                best[i * width + j] = if same(&a[i], &b[j]) {
                    skip.max(a[i].weight() + best[(i + 1) * width + j + 1])
                } else {
                    skip
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < n && j < m {
            let here = best[i * width + j];
            if same(&a[i], &b[j]) && here == a[i].weight() + best[(i + 1) * width + j + 1] {
                (old_kept[prefix + i], new_kept[prefix + j]) = (true, true);
                (i, j) = (i + 1, j + 1);
            } else if here == best[(i + 1) * width + j] {
                i += 1;
            } else {
                j += 1;
            }
        }
    }

    let count = |line: &[Token], kind: TokenKind| line.iter().filter(|t| t.kind == kind).count();
    let kind = if count(old, TokenKind::Word) + count(new, TokenKind::Word) > 0 {
        TokenKind::Word
    } else {
        TokenKind::Symbol
    };
    let common = old
        .iter()
        .zip(&old_kept)
        .filter(|(t, kept)| **kept && t.kind == kind)
        .count();
    if shared(common, count(old, kind), count(new, kind)) < MIN_SHARED {
        return (None, None);
    }
    (ranges(old, &old_kept), ranges(new, &new_kept))
}

/// The stretches of tokens that weren't kept. Those with only spaces between them are one.
fn ranges(line: &[Token], kept: &[bool]) -> Changed {
    let mut out: Vec<Range<usize>> = vec![];
    // Whether nothing but spaces came since the last changed token.
    let mut joined = false;
    for (t, kept) in line.iter().zip(kept) {
        if *kept {
            joined &= t.kind == TokenKind::Space;
            continue;
        }
        match out.last_mut() {
            Some(r) if joined => r.end = t.end(),
            _ => out.push(t.start..t.end()),
        }
        joined = true;
    }
    (!out.is_empty()).then(|| out.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(kind: LineKind, texts: &[&str]) -> Vec<DiffLine> {
        texts
            .iter()
            .map(|t| DiffLine {
                kind,
                old_no: None,
                new_no: None,
                text: (*t).into(),
            })
            .collect()
    }

    /// `text` with its changed words in brackets.
    fn mark(text: &str, changed: &Changed) -> String {
        let mut out = text.to_string();
        for r in changed.iter().flat_map(|c| c.iter()).rev() {
            out.insert(r.end, ']');
            out.insert(r.start, '[');
        }
        out
    }

    fn block(old: &[&str], new: &[&str]) -> (Vec<String>, Vec<String>) {
        let (a, b) = between(&lines(LineKind::Removed, old), &lines(LineKind::Added, new));
        let marked = |texts: &[&str], changed: &[Changed]| {
            texts.iter().zip(changed).map(|(t, c)| mark(t, c)).collect()
        };
        (marked(old, &a), marked(new, &b))
    }

    #[track_caller]
    fn check(old: &str, new: &str) {
        let plain = |s: &str| s.replace(['[', ']'], "");
        let (a, b) = block(&[&plain(old)], &[&plain(new)]);
        assert_eq!((a[0].as_str(), b[0].as_str()), (old, new));
    }

    #[test]
    fn marks_the_words_that_changed() {
        check(
            "let client = Client::new(url, Duration::from_secs([30]), retries);",
            "let client = Client::new(url, Duration::from_secs([60]), retries);",
        );
        check("pub fn [two]() -> u32 {", "pub fn [three]() -> u32 {");
        check(
            "let name = user.[getUserName]();",
            "let name = user.[getUserId]();",
        );
        check("if a [&&] b {", "if a [||] b {");
    }

    #[test]
    fn marks_what_was_only_added_or_removed_on_its_own_side() {
        check("call(first, second);", "call(first, second[, third(x)]);");
        check("call([first, ]second, third);", "call(second, third);");
        check("});", "})[)];");
    }

    #[test]
    fn neighbouring_changes_are_one_stretch() {
        check(
            "// keep the [old value] here for now",
            "// keep the [new one] here for now",
        );
    }

    #[test]
    fn rewritten_lines_stay_plain() {
        check(
            "let total = price * count;",
            "return self.cache.get(&key).cloned();",
        );
        check("foo(a);", "bar(b);");
        check("", "added");
    }

    #[test]
    fn indentation_is_not_marked_but_other_spaces_are() {
        check("    return value;", "\t\treturn value;");
        check("    return [old];", "        return [new];");
        check("return value;[  ]", "return value;");
    }

    #[test]
    fn ranges_fall_between_whole_characters() {
        check(
            "let s = \"žluťoučký [kůň]\";",
            "let s = \"žluťoučký [pes]\";",
        );
        check("title: \"保存[中]\"", "title: \"保存[完]\"");
        check("say(\"hi [👩‍💻]\", now)", "say(\"hi [👩‍🚀]\", now)");
        check("a [cafe\u{301}] is open", "a [cafe] is open");
    }

    #[test]
    fn lines_pair_with_the_ones_they_became() {
        let (old, new) = block(
            &["let width = size.width;", "let height = size.height;"],
            &[
                "// Leave room for the scrollbar.",
                "let width = size.width - BAR;",
                "let height = size.height;",
                "log(width);",
            ],
        );
        assert_eq!(
            old,
            ["let width = size.width;", "let height = size.height;"]
        );
        assert_eq!(
            new,
            [
                "// Leave room for the scrollbar.",
                "let width = size.width[ - BAR];",
                "let height = size.height;",
                "log(width);"
            ]
        );
    }

    #[test]
    fn the_first_of_equally_similar_lines_is_the_edit() {
        let (old, new) = block(&["retries = 1"], &["retries = 2", "retries = 3"]);
        assert_eq!(old, ["retries = [1]"]);
        assert_eq!(new, ["retries = [2]", "retries = 3"]);
    }

    #[test]
    fn each_block_of_a_hunk_is_compared_on_its_own() {
        let mut hunk = lines(LineKind::Removed, &["a = 1"]);
        hunk.extend(lines(LineKind::Added, &["a = 2"]));
        hunk.extend(lines(LineKind::Context, &["b = 1"]));
        hunk.extend(lines(LineKind::Added, &["a = 3"]));
        hunk.extend(lines(LineKind::Context, &["c = 1"]));
        hunk.extend(lines(LineKind::Removed, &["a = 4"]));
        let marked: Vec<String> = hunk
            .iter()
            .zip(in_hunk(&hunk))
            .map(|(l, c)| mark(&l.text, &c))
            .collect();
        assert_eq!(
            marked,
            ["a = [1]", "a = [2]", "b = 1", "a = 3", "c = 1", "a = 4"]
        );
        assert!(in_hunk(&[]).is_empty());
    }

    #[test]
    fn huge_blocks_and_lines_stay_quick() {
        let start = std::time::Instant::now();
        let many = |v: u32, n: u32| {
            (0..n)
                .map(|i| format!("\"key_{i}\": \"value {v}\","))
                .collect::<Vec<_>>()
        };
        let strs = |v: &[String]| {
            v.iter()
                .map(|s| DiffLine {
                    kind: LineKind::Added,
                    old_no: None,
                    new_no: None,
                    text: s.as_str().into(),
                })
                .collect::<Vec<_>>()
        };
        let (old, _) = between(&strs(&many(1, 5000)), &strs(&many(2, 5000)));
        assert!(
            old.iter().all(Option::is_some),
            "as many lines on both sides: paired in order"
        );
        let (old, _) = between(&strs(&many(1, 5000)), &strs(&many(2, 5001)));
        assert!(old.iter().all(Option::is_none));
        // One long line with an edit at each end.
        let long = |v: u32| format!("x{v} {}y{v}", "word, ".repeat(20_000));
        let (old, _) = between(&strs(&[long(1)]), &strs(&[long(2)]));
        assert!(old[0].is_none(), "too long to tell what changed in between");
        assert!(start.elapsed().as_secs() < 5, "{:?}", start.elapsed());
    }
}
