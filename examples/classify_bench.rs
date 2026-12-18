//! Times the review-noise classifier on real commits and writes what it decided.
//!
//! cargo run --release --example classify_bench -- <repo> <ranges.tsv> <out.jsonl>
//!
//! `ranges.tsv` has one change per line: `id<TAB>base..head` (or a commit, meaning
//! `commit^..commit`), then anything. Name lookups for the rename check run `git grep` on
//! the head commit, so a bare repository works; their time is reported apart.

use bikeshedder::classify::{self, Input};
use bikeshedder::session::TextFile;
use bikeshedder::{diff_model, generated, git};
use std::cell::Cell;
use std::io::Write as _;
use std::path::Path;
use std::time::{Duration, Instant};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (repo, ranges, out) = (Path::new(&args[1]), &args[2], &args[3]);
    let mut out = std::io::BufWriter::new(std::fs::File::create(out).unwrap());
    let mut times: Vec<(Duration, usize, usize, String)> = vec![];
    let (mut total_classify, mut total_lookup) = (Duration::ZERO, Duration::ZERO);
    for line in std::fs::read_to_string(ranges).unwrap().lines() {
        let mut cols = line.split('\t');
        let (id, spec) = (cols.next().unwrap().to_string(), cols.next().unwrap());
        let (base, head) = match spec.split_once("..") {
            Some((b, h)) => (b.to_string(), h.to_string()),
            None => (format!("{spec}^"), spec.to_string()),
        };
        // A root commit (short history, or the edge of a shallow clone) has no parent: skip it.
        let Ok(patch) = git::diff(repo, &base, &head) else {
            continue;
        };
        let diffs = diff_model::parse(&patch);
        let mut specs = vec![];
        for d in &diffs {
            if d.binary {
                continue;
            }
            if d.status != diff_model::FileStatus::Added {
                specs.push(format!("{base}:{}", d.old_path));
            }
            if d.status != diff_model::FileStatus::Deleted {
                specs.push(format!("{head}:{}", d.new_path));
            }
        }
        let mut blobs = git::read_blobs(repo, &specs).unwrap().into_iter();
        let mut texts = vec![];
        for d in &diffs {
            let (mut old, mut new) = (None, None);
            if !d.binary {
                if d.status != diff_model::FileStatus::Added {
                    old = blobs.next().flatten().map(|b| TextFile::new(&b));
                }
                if d.status != diff_model::FileStatus::Deleted {
                    new = blobs.next().flatten().map(|b| TextFile::new(&b));
                }
            }
            texts.push((old, new));
        }
        let attrs = git::git(
            repo,
            &[
                &[
                    "check-attr",
                    &format!("--source={head}"),
                    "linguist-generated",
                    "gitlab-generated",
                    "--",
                ][..],
                &diffs.iter().map(|d| d.path()).collect::<Vec<_>>()[..],
            ]
            .concat(),
        )
        .unwrap_or_default();
        let inputs: Vec<Input> = diffs
            .iter()
            .zip(&texts)
            .map(|(d, (old, new))| Input {
                diff: d,
                old: old.as_ref().map(|t| &*t.text),
                new: new.as_ref().map(|t| &*t.text),
                // As in session::build_diff: an explicit attribute wins, gitlab-generated first.
                generated: {
                    let attr = |name: &str| {
                        attrs
                            .lines()
                            .find_map(|l| l.strip_prefix(&format!("{}: {name}: ", d.path())))
                            .and_then(|v| match v {
                                "set" | "true" => Some(true),
                                "unset" | "false" => Some(false),
                                _ => None,
                            })
                    };
                    attr("gitlab-generated")
                        .or_else(|| attr("linguist-generated"))
                        .unwrap_or_else(|| {
                            generated::is_generated_path(d.path())
                                || new.as_ref().or(old.as_ref()).is_some_and(|t| {
                                    generated::has_generated_marker(t.text.as_bytes())
                                })
                        })
                },
            })
            .collect();
        let lookup_time = Cell::new(Duration::ZERO);
        let lookup = |names: &[String]| {
            let start = Instant::now();
            if std::env::var("BENCH_NAMES").is_ok() {
                eprintln!("{id}: git grep for {} names: {names:?}", names.len());
            }
            let found = git::grep_words(repo, Some(&head), names);
            lookup_time.set(lookup_time.get() + start.elapsed());
            found
        };
        let start = Instant::now();
        let classes = classify::classify(&inputs, &lookup);
        let elapsed = start.elapsed() - lookup_time.get();
        total_classify += elapsed;
        total_lookup += lookup_time.get();
        let lines: usize = diffs.iter().map(|d| d.line_count()).sum();
        times.push((elapsed, diffs.len(), lines, id.clone()));
        // BENCH_LINES=<file> appends every changed line that got a reason, for auditing.
        if let Ok(dump) = std::env::var("BENCH_LINES") {
            let mut f = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(dump)
                .unwrap();
            for (d, c) in diffs.iter().zip(&classes) {
                for (h, rs) in d.hunks.iter().zip(&c.reasons) {
                    for (l, r) in h
                        .lines
                        .iter()
                        .zip(rs)
                        .filter(|(l, _)| l.kind != diff_model::LineKind::Context)
                    {
                        if let Some(r) = r {
                            let rec = serde_json::json!({"mr": id, "path": d.path(), "cat": format!("{:?}", c.category), "reason": format!("{r:?}"), "kind": format!("{:?}", l.kind), "text": l.text});
                            writeln!(f, "{rec}").unwrap();
                        }
                    }
                }
            }
        }
        // BENCH_SHOW=<id>:<path> prints that file's changed lines with their reasons.
        if let Ok(show) = std::env::var("BENCH_SHOW") {
            for (d, c) in diffs
                .iter()
                .zip(&classes)
                .filter(|(d, _)| show == format!("{id}:{}", d.path()))
            {
                for (h, rs) in d.hunks.iter().zip(&c.reasons) {
                    for (l, r) in h
                        .lines
                        .iter()
                        .zip(rs)
                        .filter(|(l, _)| l.kind != diff_model::LineKind::Context)
                    {
                        eprintln!(
                            "{:>8} {:?} | {}",
                            r.map(|r| format!("{r:?}"))
                                .unwrap_or_default()
                                .split(' ')
                                .next()
                                .unwrap_or(""),
                            l.kind,
                            l.text
                        );
                    }
                }
            }
        }
        for (d, c) in diffs.iter().zip(&classes) {
            let mut counts = std::collections::BTreeMap::<String, usize>::new();
            for r in c.reasons.iter().flatten().flatten() {
                let k = format!("{r:?}");
                *counts
                    .entry(k.split_once(' ').map(|(a, _)| a.to_string()).unwrap_or(k))
                    .or_default() += 1;
            }
            // Changed lines, and how many of them a review would hide: all of a noise file,
            // or the changed lines inside fold rows of a core file.
            let changed: usize = d
                .hunks
                .iter()
                .flat_map(|h| &h.lines)
                .filter(|l| l.kind != diff_model::LineKind::Context)
                .count();
            let folded: usize = d
                .hunks
                .iter()
                .zip(&c.reasons)
                .flat_map(|(h, rs)| {
                    classify::fold_runs(&h.lines, rs, classify::MIN_FOLD, classify::Level::Tests)
                        .into_iter()
                        .map(move |r| {
                            h.lines[r.start..r.end]
                                .iter()
                                .filter(|l| l.kind != diff_model::LineKind::Context)
                                .count()
                        })
                })
                .sum();
            let hidden = if c
                .category
                .hidden_from()
                .is_none_or(|l| l > classify::Level::Tests)
            {
                folded
            } else {
                changed
            };
            let rec = serde_json::json!({"mr": id, "path": d.path(), "cat": format!("{:?}", c.category), "summary": c.summary, "reasons": counts, "changed": changed, "hidden": hidden, "binary": d.binary});
            writeln!(out, "{rec}").unwrap();
        }
    }
    times.sort();
    let pct = |p: f64| times[((times.len() - 1) as f64 * p) as usize].0;
    let files: usize = times.iter().map(|t| t.1).sum();
    let lines: usize = times.iter().map(|t| t.2).sum();
    eprintln!("{} changes, {files} files, {lines} diff lines", times.len());
    eprintln!(
        "classify (excluding git grep): total {total_classify:.2?}, per change p50 {:.2?}, p95 {:.2?}, max {:.2?}",
        pct(0.5),
        pct(0.95),
        pct(1.0)
    );
    eprintln!("git grep for renames: total {total_lookup:.2?}");
    for (t, f, l, id) in times.iter().rev().take(5) {
        eprintln!("  slowest: {id}  {t:.2?}  ({f} files, {l} diff lines)");
    }
}
