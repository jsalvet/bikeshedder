//! Tries code navigation on a real project: picks calls from its code, asks the language's
//! server about them the way the app does, and reports what it found and how long it took.
//!
//! cargo run --release --example lsp_check -- <clone> <extension> [calls]
//!
//! The last few commits that touch the language stand in for the change under review. Set
//! `BIKESHEDDER_DATA_DIR` to keep the worktree away from the app's own.

use bikeshedder::git;
use bikeshedder::lsp::{Location, LspClient, Project, Server, Status};
use futures::executor::block_on;
use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct Call {
    file: String,
    line: u32,
    col: usize,
    word: String,
}

fn main() {
    env_logger::init();
    let args: Vec<String> = std::env::args().collect();
    let main = Path::new(&args[1]).canonicalize().unwrap();
    let ext = args[2].as_str();
    let wanted: usize = args.get(3).map_or(30, |n| n.parse().unwrap());
    let name = main.file_name().unwrap().to_string_lossy().into_owned();

    let root = bikeshedder::util::data_dir().join("worktrees").join(&name);
    let head = git::git(&main, &["rev-parse", "HEAD"])
        .unwrap()
        .trim()
        .to_string();
    git::ensure_worktree(&main, &root, &head).unwrap();
    let files = Arc::new(git::ls_files(&root).unwrap());
    let of = |f: &str| {
        Project {
            root: root.clone(),
            main: main.clone(),
            files: files.clone(),
            changed: vec![],
            ..Default::default()
        }
        .server_for(Path::new(f))
    };
    let server: &'static Server = of(&format!("x.{ext}")).expect("a language with a server");
    let same_language = |f: &str| {
        Server::for_path(Path::new(f)).map(|s| s as *const _)
            == Server::for_path(Path::new(&format!("x.{ext}"))).map(|s| s as *const _)
    };
    let served: &dyn Fn(&str) -> bool = &same_language;
    let log = git::git(
        &main,
        &["log", "-n", "3", "--format=%H", "--", &format!("*.{ext}")],
    )
    .unwrap();
    let base = log
        .lines()
        .last()
        .map(|c| format!("{c}^"))
        .filter(|c| git::git(&main, &["rev-parse", "-q", "--verify", c]).is_ok());
    let changed: Vec<String> = base
        .map(|b| {
            git::git(&main, &["diff", "--name-only", &b, "HEAD"])
                .unwrap()
                .lines()
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let project = Project {
        root: root.clone(),
        main: main.clone(),
        files: files.clone(),
        changed: changed.clone(),
        ..Default::default()
    };
    let folders = server.folders(&project);
    let count = files.iter().filter(|f| served(f)).count();
    println!(
        "## {name} .{ext}: {count} files, {} changed, {} folders",
        changed.iter().filter(|f| served(f)).count(),
        folders.len()
    );
    if folders.is_empty() {
        println!("   no project for {}", server.name());
        return;
    }

    let calls = pick(&root, &files, &changed, served, wanted);
    let start = Instant::now();
    let status = Arc::new(Mutex::new((Status::Starting, Duration::ZERO)));
    let (s2, verbose) = (status.clone(), std::env::var_os("VERBOSE").is_some());
    let client = LspClient::start(
        server,
        &project,
        &folders,
        std::env::var_os("NO_PRIME").is_none(),
        Arc::new(move |s| {
            if verbose {
                eprintln!("   {:6.1} {s:?}", start.elapsed().as_secs_f32());
            }
            *s2.lock().unwrap() = (s, start.elapsed());
        }),
    );
    let client = match client {
        Ok(c) => c,
        Err(e) => return println!("   could not start: {e:#}"),
    };
    let up = start.elapsed();

    // Right away, as an impatient user would, until something is found.
    let limit = Duration::from_secs(std::env::var("LIMIT").map_or(300, |l| l.parse().unwrap()));
    let mut first = None;
    'ask: while start.elapsed() < limit {
        for c in calls.iter().take(6) {
            if matches!(block_on(client.definition(&root.join(&c.file), c.line, c.col)), Ok(l) if !l.is_empty())
            {
                first = Some(start.elapsed());
                break 'ask;
            }
            if let (Status::Failed(e), _) = &*status.lock().unwrap() {
                return println!("   failed: {e}");
            }
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    // Ready for a while: progress comes in bursts.
    let ready = loop {
        let (s, at) = status.lock().unwrap().clone();
        match s {
            Status::Ready | Status::Limited(_) if start.elapsed() - at > Duration::from_secs(4) => {
                break Some(at);
            }
            Status::Failed(e) => return println!("   failed: {e}"),
            _ if start.elapsed() > limit => break None,
            _ => std::thread::sleep(Duration::from_millis(100)),
        }
    };

    if let Status::Limited(problem) = &status.lock().unwrap().0 {
        println!("   problem: {problem}");
    }
    let (mut here, mut outside, mut none, mut odd) = (0, 0, vec![], vec![]);
    let mut times = vec![];
    let mut defs: Vec<(&Call, Location)> = vec![];
    for c in &calls {
        let t = Instant::now();
        let ask = || block_on(client.definition(&root.join(&c.file), c.line, c.col));
        let found = ask().or_else(|_| ask());
        times.push(t.elapsed());
        match found {
            Ok(l) if l.is_empty() => none.push(format!("{}:{} {}", c.file, c.line, c.word)),
            Err(e) => none.push(format!("{}:{} {}: {e}", c.file, c.line, c.word)),
            Ok(l) => {
                let l = &l[0];
                let text = std::fs::read_to_string(&l.path).unwrap_or_default();
                let line = text
                    .lines()
                    .nth(l.line as usize - 1)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if !line.contains(&c.word) {
                    odd.push(format!(
                        "{}:{} {} -> {}:{} {}",
                        c.file,
                        c.line,
                        c.word,
                        l.path.display(),
                        l.line,
                        line.chars().take(80).collect::<String>()
                    ));
                }
                let installed = l
                    .path
                    .components()
                    .any(|c| matches!(c.as_os_str().to_str(), Some("node_modules" | "vendor")));
                if l.path.starts_with(&root) && !installed {
                    here += 1;
                    if line.contains(&c.word) {
                        defs.push((c, l.clone()));
                    }
                } else {
                    outside += 1;
                }
            }
        }
    }
    let ms = |t: &mut Vec<Duration>| {
        t.sort();
        let at = |p: f64| {
            t.get(((t.len().max(1) - 1) as f64 * p) as usize)
                .map_or(0, |d| d.as_millis())
        };
        format!("{} ms, worst {}", at(0.5), at(1.0))
    };
    let secs =
        |d: Option<Duration>| d.map_or("never".into(), |d| format!("{:.1} s", d.as_secs_f32()));
    println!(
        "   {}: up {:.1} s, first answer {}, ready {}, memory {} MB",
        client.name(),
        up.as_secs_f32(),
        secs(first),
        secs(ready),
        memory()
    );
    println!(
        "   definitions: {here} here, {outside} outside, {} none, {} odd of {} ({})",
        none.len(),
        odd.len(),
        calls.len(),
        ms(&mut times)
    );

    // Usages of what was found must include the call it was found from; text search gives an
    // idea of how many to expect.
    let mut seen = HashSet::new();
    defs.retain(|(c, _)| seen.insert(c.word.clone()));
    let (mut times, mut missing) = (vec![], vec![]);
    let defs: Vec<_> = defs.into_iter().take(8).collect();
    for (c, l) in &defs {
        let t = Instant::now();
        let found =
            block_on(client.references(&root.join(&c.file), c.line, c.col)).unwrap_or_default();
        times.push(t.elapsed());
        let at =
            |file: &Path, line: u32| found.iter().any(|f| same(&f.path, file) && f.line == line);
        let in_text = git::git(&root, &["grep", "-w", "-F", "--count", &c.word])
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.rsplit(':').next()?.parse::<usize>().ok())
            .sum::<usize>();
        let complete = at(&root.join(&c.file), c.line) && at(&l.path, l.line);
        if !complete {
            missing.push(format!(
                "{}:{} {} found {} of ~{in_text}",
                c.file,
                c.line,
                c.word,
                found.len()
            ));
        } else if verbose {
            eprintln!("   usages {} {} of ~{in_text}", c.word, found.len());
        }
    }
    println!(
        "   usages: {} of {} complete ({})",
        defs.len() - missing.len(),
        defs.len(),
        ms(&mut times)
    );
    let (mut times, mut unknown) = (vec![], vec![]);
    for (c, _) in &defs {
        let t = Instant::now();
        let found = block_on(client.workspace_symbols(&c.word)).unwrap_or_default();
        times.push(t.elapsed());
        if !found.iter().any(|s| s.name.contains(&c.word)) {
            unknown.push(c.word.clone());
        }
    }
    println!(
        "   symbols: {} of {} ({}); memory {} MB",
        defs.len() - unknown.len(),
        defs.len(),
        ms(&mut times),
        memory()
    );
    for (what, list) in [
        ("none", none),
        ("odd", odd),
        ("usages", missing),
        ("symbol", unknown),
    ] {
        for item in list.iter().take(8) {
            println!("     {what}: {item}");
        }
    }
    let litter = git::git(&root, &["status", "--short"]).unwrap_or_default();
    if !litter.is_empty() {
        println!(
            "   left in the worktree: {}",
            litter.lines().take(6).collect::<Vec<_>>().join(", ")
        );
    }
}

fn same(a: &Path, b: &Path) -> bool {
    a == b
        || a.canonicalize()
            .ok()
            .is_some_and(|a| Some(a) == b.canonicalize().ok())
}

/// Calls in the changed files, then in files from all over the project.
fn pick(
    root: &Path,
    files: &[String],
    changed: &[String],
    served: &dyn Fn(&str) -> bool,
    wanted: usize,
) -> Vec<Call> {
    let skip = |f: &str| {
        f.split('/').any(|s| {
            matches!(
                s,
                "vendor" | "node_modules" | "testdata" | "fixtures" | "third_party" | "dist"
            )
        }) || f.contains(".min.")
    };
    let all: Vec<&String> = files.iter().filter(|f| served(f) && !skip(f)).collect();
    let step = (all.len() / wanted.max(1)).max(1);
    let spread = (0..step)
        .flat_map(|o| all.iter().skip(o).step_by(step))
        .copied();
    let mut seen = HashSet::new();
    let order = changed
        .iter()
        .filter(|f| served(f) && !skip(f))
        .take(wanted / 6)
        .chain(spread)
        .filter(|f| seen.insert(f.to_string()));
    let (mut out, mut words) = (vec![], HashSet::new());
    for f in order {
        let Ok(text) = std::fs::read_to_string(root.join(f)) else {
            continue;
        };
        let calls = calls_in(f, &text);
        // Two from each file, away from its start.
        for at in [calls.len() / 3, calls.len() * 2 / 3] {
            if let Some(c) = calls.get(at).filter(|c| words.insert(c.word.clone())) {
                out.push(Call {
                    file: c.file.clone(),
                    word: c.word.clone(),
                    ..*c
                });
            }
        }
        if out.len() >= wanted {
            break;
        }
    }
    out
}

/// `name(` where it looks like a call: not a declaration, keyword, comment or string.
fn calls_in(file: &str, text: &str) -> Vec<Call> {
    const KEYWORDS: &[&str] = &[
        "function",
        "return",
        "while",
        "switch",
        "catch",
        "sizeof",
        "typeof",
        "super",
        "this",
        "self",
        "assert",
        "defined",
        "elseif",
        "isset",
        "empty",
        "array",
        "print",
        "echo",
        "foreach",
        "constructor",
        "init",
        "unless",
        "await",
        "throw",
        "yield",
        "Some",
        "None",
        "nameof",
        "lock",
        "using",
        "fixed",
        "require",
        "import",
        "func",
    ];
    const DECLARE: &[&str] = &[
        "fn",
        "func",
        "function",
        "def",
        "fun",
        "class",
        "struct",
        "new",
        "interface",
        "enum",
        "macro_rules",
        "define",
        "record",
        "override",
        "void",
        "static",
        "get",
        "set",
        "async",
    ];
    let mut out = vec![];
    for (n, line) in text.lines().enumerate() {
        let trimmed = line.trim_start();
        if ["//", "#", "*", "/*", "--", "@", "'", "\"", "\"\"\""]
            .iter()
            .any(|p| trimmed.starts_with(p))
            || line.len() > 300
        {
            continue;
        }
        for (at, _) in line.match_indices('(') {
            let before = &line[..at];
            let start = before
                .rfind(|c: char| !(c.is_alphanumeric() || c == '_'))
                .map_or(0, |i| i + before[i..].chars().next().unwrap().len_utf8());
            let (word, lead) = (&before[start..], before[..start].trim_end());
            let previous = lead
                .rsplit(|c: char| !(c.is_alphanumeric() || c == '_'))
                .next()
                .unwrap_or("");
            let in_string = lead.matches('"').count() % 2 == 1
                || lead.matches('\'').count() % 2 == 1
                || lead.matches('`').count() % 2 == 1
                || lead.contains("//")
                || lead.contains(" # ");
            // `int name(`: a type before the name declares it.
            let declared = !previous.is_empty()
                && lead.ends_with(previous)
                && !matches!(
                    previous,
                    "return"
                        | "await"
                        | "else"
                        | "in"
                        | "and"
                        | "or"
                        | "not"
                        | "if"
                        | "throw"
                        | "try"
                        | "yield"
                        | "do"
                        | "case"
                        | "unless"
                );
            if word.len() < 4
                || word.starts_with(|c: char| c.is_numeric())
                || KEYWORDS.contains(&word)
                || DECLARE.contains(&previous)
                || declared
                || in_string
                || lead.ends_with(['>', '*', '&']) && !lead.ends_with("->") && !lead.ends_with("=>")
            {
                continue;
            }
            // A method declared without a keyword: `name(…) {`.
            if lead.is_empty() && line.trim_end().ends_with('{') {
                continue;
            }
            out.push(Call {
                file: file.to_string(),
                line: n as u32 + 1,
                col: start,
                word: word.to_string(),
            });
        }
    }
    out
}

/// Resident memory of everything this process started, in MB.
fn memory() -> u64 {
    let out = std::process::Command::new("ps")
        .args(["-axo", "pid=,ppid=,rss="])
        .output()
        .unwrap();
    let rows: Vec<[u64; 3]> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            l.split_whitespace()
                .map(|x| x.parse().ok())
                .collect::<Option<Vec<u64>>>()?
                .try_into()
                .ok()
        })
        .collect();
    let mut tree = HashSet::from([std::process::id() as u64]);
    while rows
        .iter()
        .any(|r| tree.contains(&r[1]) && tree.insert(r[0]))
    {}
    rows.iter()
        .filter(|r| tree.contains(&r[0]) && r[0] != std::process::id() as u64)
        .map(|r| r[2])
        .sum::<u64>()
        / 1024
}
