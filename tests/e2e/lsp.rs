//! Navigation with a language server. Runs against a fake gopls; set `BIKESHEDDER_E2E_GOPLS` to a
//! real one (with `go` on PATH) to run the same tests on it.

use crate::harness::{Review, TestRepo};
use bikeshedder::lsp::Status;
use bikeshedder::ui::app::LocKind;
use bikeshedder::ui::code_view::ViewKind;
use std::path::PathBuf;

pub fn gopls() -> PathBuf {
    std::env::var_os("BIKESHEDDER_E2E_GOPLS")
        .map(PathBuf::from)
        .unwrap_or_else(fake_gopls)
}

fn fake_gopls() -> PathBuf {
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/e2e/fake_gopls.py");
    if !cfg!(windows) {
        return script;
    }
    // Windows doesn't run scripts by their first line.
    let command = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("gopls.cmd");
    std::fs::write(&command, format!("@python \"{}\" %*\r\n", script.display())).unwrap();
    command
}

/// `target` is relative to the folder of `link`.
fn symlink(target: &str, link: &std::path::Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_dir(target.replace('/', "\\"), link).unwrap();
}

/// Two Go modules, neither at the root. The `feature` branch changes one of them.
pub fn go_repo() -> TestRepo {
    let mut repo = TestRepo::new();
    repo.gopls = Some(gopls());
    repo.write("README.md", "# Demo\n")
        .write("api/go.mod", "module example.com/api\n\ngo 1.21\n")
        .write(
            "api/store/store.go",
            "package store\n\n// Pays n people.\nfunc PayAll(n int) int { return n }\n",
        )
        .write("api/main.go", "package main\n\nfunc main() {}\n")
        .write("worker/go.mod", "module example.com/worker\n\ngo 1.21\n")
        .write(
            "worker/main.go",
            "package main\n\nfunc WorkerRun() {}\n\nfunc main() { WorkerRun() }\n",
        );
    repo.commit("base");
    repo.branch("feature").write("api/main.go", "package main\n\nimport \"example.com/api/store\"\n\nfunc main() { _ = \"é\"; store.PayAll(3) }\n");
    repo.commit("pay");
    repo
}

pub fn status(review: &Review, name: &str) -> Option<Status> {
    review.read(|app| {
        app.servers
            .iter()
            .find(|s| s.name() == name)
            .map(|s| s.status.clone())
    })
}

/// The row and byte offset of `word` on a new-side line of `path` in the changes.
fn word(review: &Review, path: &str, line: u32, word: &str) -> (usize, usize) {
    let row = review.line_row(path, line);
    let at = review.read_view(|v| match &v.rows[row] {
        bikeshedder::ui::code_view::Row::Line(l) => l.text.as_str().find(word).unwrap(),
        _ => unreachable!(),
    });
    (row, at)
}

fn symbols(review: &mut Review, query: &str) -> Vec<String> {
    review.keys("secondary-t");
    review.type_text(query);
    let picker = review.read(|app| app.picker().cloned()).unwrap();
    review.wait_until("symbols", |r| {
        r.cx.read(|cx| !picker.read(cx).entries().is_empty())
    });
    let found = review.cx.read(|cx| picker.read(cx).entries());
    review.keys("escape");
    found
}

#[test]
fn go_to_definition_and_usages_in_a_go_module() {
    let repo = go_repo();
    let mut review = Review::open(&repo, "main", "feature");
    // Asked while the server starts: the answer comes once it is up.
    let (row, at) = word(&review, "api/main.go", 5, "PayAll");
    let view = review.view();
    review
        .cx
        .update(|window, cx| view.update(cx, |v, cx| v.definition_at(row, at, false, window, cx)));
    review.wait_until("the definition", |r| {
        r.read_view(|v| matches!(v.kind, ViewKind::File(_)))
    });
    assert!(
        review.read_view(
            |v| matches!(&v.kind, ViewKind::File(p) if p.ends_with("api/store/store.go"))
        )
    );
    assert_eq!(review.read(|app| app.current_loc().line), Some(4));
    review.wait_until("gopls to be ready", |r| {
        status(r, "gopls") == Some(Status::Ready)
    });
    assert!(
        review.bounds("server:gopls").is_some(),
        "the status bar shows the server"
    );

    review.keys("secondary-[");
    let view = review.view();
    review
        .cx
        .update(|window, cx| view.update(cx, |v, cx| v.usages_at(row, at, window, cx)));
    let panel = review.read(|app| app.panel.clone());
    review.wait_until("usages", |r| {
        r.cx.read(|cx| !panel.read(cx).result_lines().is_empty())
    });
    let usages = review.cx.read(|cx| panel.read(cx).result_lines());
    assert_eq!(
        usages,
        [
            ("api/main.go".to_string(), 5),
            ("api/store/store.go".to_string(), 4)
        ]
    );
}

#[test]
fn symbol_search_covers_every_go_module() {
    let repo = go_repo();
    let mut review = Review::open(&repo, "main", "feature");
    assert_eq!(symbols(&mut review, "PayAll"), ["PayAll"]);
    assert_eq!(symbols(&mut review, "WorkerRun"), ["WorkerRun"]);
}

#[test]
fn a_server_nothing_under_review_needs_starts_when_asked() {
    let repo = go_repo();
    repo.write("README.md", "# Changed\n");
    repo.commit("docs");
    let mut review = Review::open(&repo, "feature~1", "feature");
    assert_eq!(status(&review, "gopls"), Some(Status::Idle));
    assert!(
        review.bounds("server:gopls").is_none(),
        "nothing to say about it yet"
    );
    assert_eq!(status(&review, "rust-analyzer"), None, "no Cargo.toml");

    assert_eq!(symbols(&mut review, "WorkerRun"), ["WorkerRun"]);
    review.wait_until("gopls to be ready", |r| {
        status(r, "gopls") == Some(Status::Ready)
    });
}

#[test]
fn without_the_server_navigation_searches_for_text() {
    let mut repo = go_repo();
    repo.gopls = Some("/nonexistent/gopls".into());
    let mut review = Review::open(&repo, "main", "feature");
    assert!(matches!(status(&review, "gopls"), Some(Status::Failed(_))));

    let (row, at) = word(&review, "api/main.go", 5, "PayAll");
    let view = review.view();
    review
        .cx
        .update(|window, cx| view.update(cx, |v, cx| v.definition_at(row, at, false, window, cx)));
    let panel = review.read(|app| app.panel.clone());
    review.wait_until("search results", |r| {
        r.cx.read(|cx| !panel.read(cx).is_searching() && !panel.read(cx).search_hits().is_empty())
    });
    let files: Vec<String> = review
        .cx
        .read(|cx| panel.read(cx).search_hits())
        .into_iter()
        .map(|(f, _)| f)
        .collect();
    assert!(
        files.contains(&"api/store/store.go".to_string()),
        "{files:?}"
    );
}

#[test]
fn a_crashed_server_starts_again() {
    if std::env::var_os("BIKESHEDDER_E2E_GOPLS").is_some() {
        return; // a real one doesn't crash on demand
    }
    let repo = go_repo();
    repo.write("api/main.go", "package main\n\nimport \"example.com/api/store\"\n\nfunc main() { store.PayAll(3); Crash() }\n");
    repo.commit("crash");
    let mut review = Review::open(&repo, "main", "feature");
    review.wait_until("gopls to be ready", |r| {
        status(r, "gopls") == Some(Status::Ready)
    });
    let ask = |review: &mut Review, symbol: &str| {
        let (row, at) = word(review, "api/main.go", 5, symbol);
        let view = review.view();
        review.cx.update(|window, cx| {
            view.update(cx, |v, cx| v.definition_at(row, at, false, window, cx))
        });
    };
    ask(&mut review, "Crash");
    review.wait_until("the crash", |r| {
        status(r, "gopls") == Some(Status::Failed("crashed".into()))
    });
    ask(&mut review, "PayAll");
    review.wait_until("the definition", |r| {
        r.read_view(|v| matches!(v.kind, ViewKind::File(_)))
    });
}

#[test]
fn a_server_that_complains_still_answers() {
    if std::env::var_os("BIKESHEDDER_E2E_GOPLS").is_some() {
        return;
    }
    let repo = go_repo();
    repo.write("api/broken", "");
    repo.commit("break it");
    let mut review = Review::open(&repo, "main", "feature");
    review.wait_until("the complaint", |r| {
        status(r, "gopls") == Some(Status::Limited("go.mod is broken".into()))
    });
    assert_eq!(symbols(&mut review, "PayAll"), ["PayAll"]);
}

#[test]
fn what_the_server_does_not_know_is_searched_as_text() {
    let repo = go_repo();
    repo.write(
        "api/main.go",
        "package main\n\nfunc main() { println(\"Demo\") }\n",
    );
    repo.commit("a string");
    let mut review = Review::open(&repo, "main", "feature");
    review.wait_until("gopls to be ready", |r| {
        status(r, "gopls") == Some(Status::Ready)
    });
    let (row, at) = word(&review, "api/main.go", 3, "Demo");
    let view = review.view();
    review
        .cx
        .update(|window, cx| view.update(cx, |v, cx| v.definition_at(row, at, false, window, cx)));
    let panel = review.read(|app| app.panel.clone());
    // It asks again for a few seconds first, as the server has only just started. That runs on
    // the wall clock, so the app's must not run ahead.
    for _ in 0..1000 {
        if review
            .cx
            .read(|cx| !panel.read(cx).is_searching() && !panel.read(cx).search_hits().is_empty())
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        review.advance(10);
    }
    let files: Vec<String> = review
        .cx
        .read(|cx| panel.read(cx).search_hits())
        .into_iter()
        .map(|(f, _)| f)
        .collect();
    assert!(files.contains(&"README.md".to_string()), "{files:?}");
}

// ------------------------------------------------------------------ real servers

/// A project in some language: `main` uses what `store` declares.
struct Sample {
    files: &'static [(&'static str, &'static str)],
    /// Ignored by git, in the clone only.
    untracked: &'static [(&'static str, &'static str)],
    /// The file that uses the symbol, and the line it does so on.
    usage: (&'static str, u32),
    definition: (&'static str, u32),
    symbol: &'static str,
    /// A symbol of an installed package, used in the same file, and the file that declares it.
    dependency: Option<(&'static str, u32, &'static str)>,
}

const SAMPLES: &[Sample] = &[
    Sample {
        files: &[
            (
                "Cargo.toml",
                "[package]\nname = \"x\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
            ),
            (
                "src/lib.rs",
                "pub mod store;\n\npub fn run() -> u32 {\n    store::pay_all(3)\n}\n",
            ),
            (
                "src/store.rs",
                "pub fn pay_all(n: u32) -> u32 {\n    n\n}\n",
            ),
        ],
        untracked: &[],
        usage: ("src/lib.rs", 4),
        definition: ("src/store.rs", 1),
        symbol: "pay_all",
        dependency: None,
    },
    Sample {
        files: &[
            ("go.mod", "module example.com/x\n\ngo 1.21\n"),
            (
                "main.go",
                "package main\n\nimport \"example.com/x/store\"\n\nfunc main() { store.PayAll(3) }\n",
            ),
            (
                "store/store.go",
                "package store\n\nfunc PayAll(n int) int { return n }\n",
            ),
        ],
        untracked: &[],
        usage: ("main.go", 5),
        definition: ("store/store.go", 3),
        symbol: "PayAll",
        dependency: None,
    },
    Sample {
        files: &[
            (".gitignore", "node_modules/\n"),
            ("package.json", "{\"workspaces\":[\"packages/*\"]}\n"),
            (
                "packages/a/package.json",
                "{\"name\":\"a\",\"types\":\"store.ts\"}\n",
            ),
            (
                "packages/a/store.ts",
                "export function payAll(n: number) {\n  return n;\n}\n",
            ),
            ("packages/b/package.json", "{\"name\":\"b\"}\n"),
            ("packages/b/tsconfig.json", "{}\n"),
            (
                "packages/b/main.tsx",
                "import { payAll } from \"a\";\nimport { depFn } from \"dep\";\nexport const r = payAll(3);\ndepFn();\n",
            ),
        ],
        untracked: &[
            (
                "node_modules/dep/package.json",
                "{\"name\":\"dep\",\"types\":\"index.d.ts\"}",
            ),
            (
                "node_modules/dep/index.d.ts",
                "export declare function depFn(): void;\n",
            ),
            ("node_modules/a", "-> ../packages/a"),
        ],
        usage: ("packages/b/main.tsx", 3),
        definition: ("packages/a/store.ts", 1),
        symbol: "payAll",
        dependency: Some(("depFn", 4, "node_modules/dep/index.d.ts")),
    },
    Sample {
        files: &[
            (".gitignore", ".venv/\n"),
            (
                "svc/pyproject.toml",
                "[project]\nname = \"x\"\nversion = \"0\"\n",
            ),
            ("svc/app/__init__.py", ""),
            (
                "svc/app/main.py",
                "from app.store import pay_all\nimport dep\nprint(pay_all(3))\ndep.dep_fn()\n",
            ),
            (
                "svc/app/store.py",
                "def pay_all(n: int) -> int:\n    return n\n",
            ),
        ],
        untracked: &[(
            "svc/.venv/lib/python3/site-packages/dep.py",
            "def dep_fn() -> None: ...\n",
        )],
        usage: ("svc/app/main.py", 3),
        definition: ("svc/app/store.py", 1),
        symbol: "pay_all",
        dependency: Some(("dep_fn", 4, "site-packages/dep.py")),
    },
    Sample {
        files: &[
            (".gitignore", "build/\n"),
            ("src/store.h", "#pragma once\nint payAll(int n);\n"),
            (
                "src/store.cpp",
                "#include \"store.h\"\nint payAll(int n) { return n; }\n",
            ),
            (
                "src/main.cpp",
                "#include \"store.h\"\n\nint main() { return payAll(3); }\n",
            ),
        ],
        untracked: &[(
            "build/compile_commands.json",
            "[{\"directory\":\"$CLONE/build\",\"file\":\"$CLONE/src/main.cpp\",\"command\":\"c++ -c $CLONE/src/main.cpp\"},{\"directory\":\"$CLONE/build\",\"file\":\"../src/store.cpp\",\"arguments\":[\"c++\",\"-c\",\"../src/store.cpp\"]}]",
        )],
        usage: ("src/main.cpp", 3),
        definition: ("src/store.cpp", 2),
        symbol: "payAll",
        dependency: None,
    },
    Sample {
        files: &[
            (".gitignore", ".build/\n"),
            (
                "Package.swift",
                "// swift-tools-version:5.9\nimport PackageDescription\nlet package = Package(name: \"X\", targets: [.target(name: \"Lib\"), .executableTarget(name: \"App\", dependencies: [\"Lib\"])])\n",
            ),
            ("Sources/App/main.swift", "import Lib\n\nprint(payAll(3))\n"),
            (
                "Sources/Lib/Store.swift",
                "public func payAll(_ n: Int) -> Int { n }\n",
            ),
        ],
        untracked: &[],
        usage: ("Sources/App/main.swift", 3),
        definition: ("Sources/Lib/Store.swift", 1),
        symbol: "payAll",
        dependency: None,
    },
    Sample {
        files: &[
            (".gitignore", "bin/\nobj/\n"),
            (
                "X.csproj",
                "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><OutputType>Exe</OutputType><TargetFramework>net10.0</TargetFramework></PropertyGroup></Project>\n",
            ),
            (
                "Main.cs",
                "public static class P {\n  public static void Main() { Store.PayAll(3); }\n}\n",
            ),
            (
                "Store.cs",
                "public static class Store {\n  public static int PayAll(int n) => n;\n}\n",
            ),
        ],
        untracked: &[],
        usage: ("Main.cs", 2),
        definition: ("Store.cs", 2),
        symbol: "PayAll",
        dependency: None,
    },
    Sample {
        files: &[
            (
                "pom.xml",
                "<project xmlns=\"http://maven.apache.org/POM/4.0.0\"><modelVersion>4.0.0</modelVersion><groupId>x</groupId><artifactId>x</artifactId><version>1</version><properties><maven.compiler.release>21</maven.compiler.release></properties></project>\n",
            ),
            (
                "src/main/java/x/Main.java",
                "package x;\n\npublic class Main { public static void main(String[] a) { Store.payAll(3); } }\n",
            ),
            (
                "src/main/java/x/Store.java",
                "package x;\n\npublic class Store {\n  public static int payAll(int n) { return n; }\n}\n",
            ),
        ],
        untracked: &[],
        usage: ("src/main/java/x/Main.java", 3),
        definition: ("src/main/java/x/Store.java", 4),
        symbol: "payAll",
        dependency: None,
    },
    Sample {
        files: &[
            (".gitignore", ".gradle/\nbuild/\n"),
            ("settings.gradle.kts", "rootProject.name = \"x\"\n"),
            (
                "build.gradle.kts",
                "plugins { kotlin(\"jvm\") version \"2.2.0\" }\nrepositories { mavenCentral() }\n",
            ),
            (
                "src/main/kotlin/Main.kt",
                "fun main() {\n    println(payAll(3))\n}\n",
            ),
            ("src/main/kotlin/Store.kt", "fun payAll(n: Int): Int = n\n"),
        ],
        untracked: &[],
        usage: ("src/main/kotlin/Main.kt", 2),
        definition: ("src/main/kotlin/Store.kt", 1),
        symbol: "payAll",
        dependency: None,
    },
    Sample {
        files: &[
            (
                "lib/main.rb",
                "require_relative \"store\"\n\nStore.pay_all(3)\n",
            ),
            (
                "lib/store.rb",
                "class Store\n  def self.pay_all(n)\n    n\n  end\nend\n",
            ),
        ],
        untracked: &[],
        usage: ("lib/main.rb", 3),
        definition: ("lib/store.rb", 2),
        symbol: "pay_all",
        dependency: None,
    },
    Sample {
        files: &[
            (".gitignore", "vendor/\n"),
            ("composer.json", "{\"name\":\"x/x\"}\n"),
            (
                "src/main.php",
                "<?php\nuse X\\Store;\nStore::payAll(3);\n\\Acme\\Dep::depFn();\n",
            ),
            (
                "src/Store.php",
                "<?php\nnamespace X;\nclass Store {\n    public static function payAll(int $n): int { return $n; }\n}\n",
            ),
        ],
        untracked: &[(
            "vendor/acme/dep/src/Dep.php",
            "<?php\nnamespace Acme;\nclass Dep {\n    public static function depFn(): void {}\n}\n",
        )],
        usage: ("src/main.php", 3),
        definition: ("src/Store.php", 4),
        symbol: "payAll",
        dependency: Some(("depFn", 4, "acme/dep/src/Dep.php")),
    },
    Sample {
        files: &[
            (".gitignore", ".dart_tool/\n"),
            ("app/pubspec.yaml", "name: x\nenvironment:\n  sdk: ^3.0.0\n"),
            (
                "app/bin/main.dart",
                "import 'package:x/store.dart';\n\nvoid main() { print(payAll(3)); }\n",
            ),
            ("app/lib/store.dart", "int payAll(int n) => n;\n"),
        ],
        untracked: &[],
        usage: ("app/bin/main.dart", 3),
        definition: ("app/lib/store.dart", 1),
        symbol: "payAll",
        dependency: None,
    },
];

/// Follows a symbol with each language's real server, as found on this machine. Slow, and some
/// servers download what they need to build the samples, so it runs only when asked to:
/// `BIKESHEDDER_E2E_SERVERS=1 cargo nextest run --test e2e real_servers --no-capture`, or a list of
/// file extensions such as `BIKESHEDDER_E2E_SERVERS=ts,py`.
#[test]
fn real_servers_follow_a_symbol() {
    let Ok(wanted) = std::env::var("BIKESHEDDER_E2E_SERVERS") else {
        return;
    };
    let mut failed = vec![];
    for sample in SAMPLES {
        let ext = sample.definition.0.rsplit_once('.').unwrap().1;
        if wanted != "1" && !wanted.split(',').any(|w| w == ext) {
            continue;
        }
        let start = std::time::Instant::now();
        match follow(sample) {
            Ok(name) => println!("{ext}: {name} ok in {:.1} s", start.elapsed().as_secs_f32()),
            Err(e) => {
                println!("{ext}: {e} after {:.1} s", start.elapsed().as_secs_f32());
                failed.push(ext);
            }
        }
    }
    assert!(failed.is_empty(), "failed: {failed:?}");
}

fn follow(sample: &Sample) -> Result<String, String> {
    let repo = TestRepo::new();
    // The change adds the file that uses the symbol.
    for (path, text) in sample.files.iter().filter(|(p, _)| *p != sample.usage.0) {
        repo.write(path, text);
    }
    repo.commit("base");
    let main = sample
        .files
        .iter()
        .find(|(p, _)| *p == sample.usage.0)
        .unwrap();
    repo.branch("feature").write(main.0, main.1);
    repo.commit("use it");
    let has_env = sample
        .untracked
        .iter()
        .any(|(p, _)| p.starts_with("svc/.venv/"));
    if has_env {
        let made = std::process::Command::new("python3")
            .args(["-m", "venv", "--without-pip", "svc/.venv"])
            .current_dir(repo.path())
            .status();
        assert!(made.unwrap().success());
    }
    for (path, text) in sample.untracked {
        if let Some(target) = text.strip_prefix("-> ") {
            symlink(target, &repo.path().join(path));
            continue;
        }
        // The folder is named after the Python version.
        let lib = repo.path().join("svc/.venv/lib");
        let python = if has_env {
            {
                std::fs::read_dir(lib)
                    .unwrap()
                    .next()
                    .unwrap()
                    .unwrap()
                    .file_name()
                    .into_string()
                    .unwrap()
            }
        } else {
            Default::default()
        };
        repo.write(
            &path.replace("/python3/", &format!("/{python}/")),
            &text.replace("$CLONE", &repo.path().to_string_lossy()),
        );
    }

    let mut review = Review::open(&repo, "main", "feature");
    let ext = std::path::Path::new(sample.usage.0);
    let server = bikeshedder::lsp::Server::for_path(ext).unwrap();
    let state = |r: &Review| {
        r.read(|app| {
            app.servers
                .iter()
                .find(|s| std::ptr::eq(s.server, server))
                .map(|s| (s.name(), s.status.clone()))
        })
    };
    let wait = |review: &mut Review,
                what: &str,
                done: &mut dyn FnMut(&mut Review) -> bool|
     -> Result<(), String> {
        for _ in 0..1800 {
            if done(review) {
                return Ok(());
            }
            if let Some((name, Status::Failed(e))) = state(review) {
                return Err(format!("{name}: {e}"));
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
            review.advance(50);
        }
        Err(format!("no {what}; {:?}", state(review)))
    };
    let (row, at) = word(&review, sample.usage.0, sample.usage.1, sample.symbol);
    // Straight away, while it loads, then until the answer is right: clangd, for one, knows only
    // the declaration until it has read the other files.
    let (mut asks, mut seen) = (0, String::new());
    let right = wait(&mut review, "definition", &mut |r| {
        if !r.read_view(|v| matches!(v.kind, ViewKind::Changes)) {
            let place = r.read(|app| (app.current_loc().kind.clone(), app.current_loc().line));
            if matches!(&place, (LocKind::File(p), Some(l)) if p.ends_with(sample.definition.0) && *l == sample.definition.1)
            {
                return true;
            }
            seen = format!(", only {place:?}");
            r.keys("secondary-[");
        }
        if asks % 100 == 0 {
            let view = r.view();
            r.cx.update(|window, cx| {
                view.update(cx, |v, cx| v.definition_at(row, at, false, window, cx))
            });
        }
        asks += 1;
        false
    });
    right.map_err(|e| e + &seen)?;

    review.keys("secondary-[");
    wait(&mut review, "ready server", &mut |r| {
        matches!(state(r), Some((_, Status::Ready | Status::Limited(_))))
    })?;
    let view = review.view();
    review
        .cx
        .update(|window, cx| view.update(cx, |v, cx| v.usages_at(row, at, window, cx)));
    let panel = review.read(|app| app.panel.clone());
    wait(&mut review, "usages", &mut |r| {
        r.cx.read(|cx| !panel.read(cx).result_lines().is_empty())
    })?;
    let usages = review.cx.read(|cx| panel.read(cx).result_lines());
    for (path, line) in [sample.usage, sample.definition] {
        if !usages.iter().any(|(p, l)| p.ends_with(path) && *l == line) {
            return Err(format!("usages are {usages:?}"));
        }
    }

    review.keys("secondary-t");
    review.type_text(sample.symbol);
    let picker = review.read(|app| app.picker().cloned()).unwrap();
    wait(&mut review, "symbols", &mut |r| {
        r.cx.read(|cx| !picker.read(cx).entries().is_empty())
    })?;
    let found = review.cx.read(|cx| picker.read(cx).entries());
    if !found.iter().any(|n| n.starts_with(sample.symbol)) {
        return Err(format!("symbols are {found:?}"));
    }
    review.keys("escape");

    if let Some((symbol, line, file)) = sample.dependency {
        let (row, at) = word(&review, sample.usage.0, line, symbol);
        let view = review.view();
        review.cx.update(|window, cx| {
            view.update(cx, |v, cx| v.definition_at(row, at, false, window, cx))
        });
        wait(&mut review, "definition in a dependency", &mut |r| {
            r.read_view(|v| matches!(v.kind, ViewKind::File(_)))
        })?;
        let place = review.read(|app| app.current_loc().kind.clone());
        if !matches!(&place, LocKind::File(p) if p.ends_with(file)) {
            return Err(format!("{symbol} is at {place:?}"));
        }
    }
    Ok(state(&review)
        .map(|(name, _)| name.to_string())
        .unwrap_or_default())
}
