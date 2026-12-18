//! Text search over a worktree using ripgrep's libraries.

use grep_regex::RegexMatcherBuilder;
use grep_searcher::{BinaryDetection, SearcherBuilder, sinks::UTF8};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

#[derive(Clone, Debug, Default)]
pub struct SearchOptions {
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub regex: bool,
}

#[derive(Clone, Debug)]
pub struct LineMatch {
    pub line: u32,
    pub text: String,
    pub ranges: Vec<Range<usize>>,
}

#[derive(Clone, Debug)]
pub struct FileMatches {
    pub path: String,
    pub matches: Vec<LineMatch>,
}

pub const MAX_MATCHES: usize = 5000;

pub fn build_matcher(
    query: &str,
    opts: &SearchOptions,
) -> anyhow::Result<grep_regex::RegexMatcher> {
    let pattern = if opts.regex {
        query.to_string()
    } else {
        regex_syntax_escape(query)
    };
    Ok(RegexMatcherBuilder::new()
        .case_insensitive(!opts.case_sensitive)
        .word(opts.whole_word)
        // `$` matches before `\r\n`, which Git for Windows checks files out with.
        .crlf(true)
        .line_terminator(None)
        .build(&pattern)?)
}

fn regex_syntax_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if "\\.+*?()|[]{}^$#&-~".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Search `root`. If `only` is given, just those relative paths are searched.
/// `on_file` is called from worker threads for each file with matches.
pub fn search(
    root: &Path,
    query: &str,
    opts: &SearchOptions,
    only: Option<Vec<String>>,
    cancel: Arc<AtomicBool>,
    on_file: Arc<dyn Fn(FileMatches) + Send + Sync>,
) -> anyhow::Result<()> {
    if query.is_empty() {
        return Ok(());
    }
    let matcher = build_matcher(query, opts)?;
    let count = Arc::new(AtomicUsize::new(0));

    let search_one = {
        let matcher = matcher.clone();
        let count = count.clone();
        let cancel = cancel.clone();
        let on_file = on_file.clone();
        let root = root.to_path_buf();
        move |path: &Path| {
            if cancel.load(Ordering::Relaxed) || count.load(Ordering::Relaxed) >= MAX_MATCHES {
                return;
            }
            let mut searcher = SearcherBuilder::new()
                .binary_detection(BinaryDetection::quit(0))
                .line_number(true)
                .build();
            let mut matches = Vec::new();
            let _ = searcher.search_path(
                &matcher,
                path,
                UTF8(|line_no, line| {
                    use grep_matcher::Matcher;
                    let text = line.trim_end_matches(['\n', '\r']).to_string();
                    let mut ranges = Vec::new();
                    let _ = matcher.find_iter(text.as_bytes(), |m| {
                        ranges.push(m.start()..m.end());
                        ranges.len() < 50
                    });
                    matches.push(LineMatch {
                        line: line_no as u32,
                        text,
                        ranges,
                    });
                    Ok(matches.len() < 500)
                }),
            );
            if !matches.is_empty() {
                count.fetch_add(matches.len(), Ordering::Relaxed);
                let rel = crate::util::slashes(path.strip_prefix(&root).unwrap_or(path));
                on_file(FileMatches { path: rel, matches });
            }
        }
    };

    if let Some(paths) = only {
        for p in paths {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            let full: PathBuf = root.join(&p);
            if full.is_file() {
                search_one(&full);
            }
        }
        return Ok(());
    }

    let walker = ignore::WalkBuilder::new(root)
        .hidden(false)
        .filter_entry(|e| e.file_name() != ".git")
        .build_parallel();
    walker.run(|| {
        let search_one = search_one.clone();
        let cancel = cancel.clone();
        Box::new(move |entry| {
            if cancel.load(Ordering::Relaxed) {
                return ignore::WalkState::Quit;
            }
            if let Ok(e) = entry
                && e.file_type().is_some_and(|t| t.is_file())
            {
                search_one(e.path());
            }
            ignore::WalkState::Continue
        })
    });
    Ok(())
}

/// Finds a query in in-memory strings (for find-in-view). Build it once per query and use it
/// for every line: compiling the matcher costs more the longer the query is.
pub struct TextFinder(Option<grep_regex::RegexMatcher>);

impl TextFinder {
    pub fn new(query: &str, opts: &SearchOptions) -> Self {
        Self(build_matcher(query, opts).ok())
    }

    pub fn find(&self, text: &str) -> Vec<Range<usize>> {
        use grep_matcher::Matcher;
        let Some(m) = &self.0 else { return vec![] };
        let mut out = Vec::new();
        let _ = m.find_iter(text.as_bytes(), |mm| {
            out.push(mm.start()..mm.end());
            true
        });
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn searches_files() {
        let dir = std::env::temp_dir().join(format!("bikeshedder-search-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.rs"), "fn payout() {}\nlet x = Payout::new();\n").unwrap();
        std::fs::write(dir.join("b.txt"), "nothing here\n").unwrap();
        let found = Arc::new(Mutex::new(Vec::new()));
        let f2 = found.clone();
        search(
            &dir,
            "payout",
            &SearchOptions::default(),
            None,
            Arc::new(AtomicBool::new(false)),
            Arc::new(move |m| f2.lock().unwrap().push(m)),
        )
        .unwrap();
        let found = found.lock().unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].matches.len(), 2);
        assert_eq!(found[0].matches[1].line, 2);
        assert_eq!(found[0].matches[1].ranges, vec![8..14]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn whole_word_and_case() {
        let opts = SearchOptions {
            case_sensitive: true,
            whole_word: true,
            regex: false,
        };
        assert_eq!(
            TextFinder::new("Payout", &opts).find("Payout payouts Payout_x Payout"),
            vec![0..6, 24..30]
        );
    }
}
