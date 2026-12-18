//! The language servers the app knows: where to find them, what to run them on.

use super::{compile_commands, dependencies};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

/// Ends what is wrong with a path from the settings, for where they aren't in view.
pub const SET_IN_SETTINGS: &str = ", set in Settings";

/// The repository under review, as far as servers care.
#[derive(Clone, Default)]
pub struct Project {
    /// The worktree.
    pub root: PathBuf,
    /// The user's own clone.
    pub main: PathBuf,
    /// The worktree's files and the changed ones, as relative paths.
    pub files: Arc<Vec<String>>,
    pub changed: Vec<String>,
    /// The programs the user wants as servers, by `Server::key`.
    pub programs: HashMap<&'static str, PathBuf>,
}

/// An executable that serves a language. Several may do for the same one.
pub struct Program {
    pub name: &'static str,
    exe: &'static str,
    pub(super) args: &'static [&'static str],
    /// Arguments that make it print its version and exit, to check that it runs. `None` if it
    /// has no such thing.
    version: Option<&'static [&'static str]>,
    /// Whether that version will do.
    accepts: fn(&str) -> bool,
    /// Where else than on PATH it may be, best first.
    places: fn() -> Vec<PathBuf>,
}

impl Program {
    const DEFAULT: Program = Program {
        name: "",
        exe: "",
        args: &[],
        version: None,
        accepts: |_| true,
        places: Vec::new,
    };
}

/// A language's server, and what sets it apart from the others.
pub struct Server {
    /// What `settings.toml` calls the language, and what the settings do.
    pub key: &'static str,
    pub language: &'static str,
    extensions: &'static [&'static str],
    /// LSP's identifier for the language of a file with some extension.
    pub(super) language_id: fn(&str) -> &'static str,
    /// Best first.
    programs: &'static [Program],
    /// Environment variable that names the executable to use.
    env: &'static str,
    /// Another program it can't work without.
    needs: Option<&'static str>,
    /// How to install the first program: a command, or an address where there is no one command.
    install: &'static str,
    /// The folders to open it on. None: the repository has no project for it.
    folders: fn(&Project, &Server) -> Vec<PathBuf>,
    /// Gets the project and the command ready, or says why it can't work there.
    pub(super) set_up: fn(&Project, &mut Command) -> Result<(), String>,
    /// Something to run in each folder first: arguments for the program, and the file that is
    /// there when it has been done.
    pub(super) prepare: Option<(&'static [&'static str], &'static str)>,
    pub(super) init_options: fn(&Project) -> Value,
    /// Says when it is done loading (rust-analyzer's `experimental/serverStatus`). Others are
    /// ready once initialized, with no progress under way.
    pub(super) reports_status: bool,
    /// Loads a project only once one of its files is open.
    primed: bool,
    /// Slow enough to load that it starts with every review of a repository that has a
    /// project for it, not only when the change touches its language.
    pub eager: bool,
}

impl Server {
    const DEFAULT: Server = Server {
        key: "",
        language: "",
        extensions: &[],
        language_id: |_| "",
        programs: &[],
        env: "",
        needs: None,
        install: "",
        folders: whole_repository,
        set_up: |_, _| Ok(()),
        prepare: None,
        init_options: |_| json!({}),
        reports_status: false,
        primed: false,
        eager: false,
    };
}

pub static SERVERS: &[Server] = &[
    Server {
        key: "rust",
        language: "Rust",
        extensions: &["rs"],
        language_id: |_| "rust",
        programs: &[Program {
            name: "rust-analyzer",
            exe: "rust-analyzer",
            version: Some(&["--version"]),
            places: rust_analyzers,
            ..Program::DEFAULT
        }],
        env: "BIKESHEDDER_RUST_ANALYZER",
        install: "rustup component add rust-analyzer",
        folders: |p, _| {
            if p.root.join("Cargo.toml").exists() {
                vec![p.root.clone()]
            } else {
                vec![]
            }
        },
        init_options: |_| {
            json!({
                "cargo": { "buildScripts": { "enable": true } },
                "procMacro": { "enable": true },
                "checkOnSave": false,
                "cachePriming": { "enable": true },
            })
        },
        reports_status: true,
        eager: true,
        ..Server::DEFAULT
    },
    Server {
        key: "go",
        language: "Go",
        extensions: &["go"],
        language_id: |_| "go",
        programs: &[Program {
            name: "gopls",
            exe: "gopls",
            version: Some(&["version"]),
            places: gopls,
            ..Program::DEFAULT
        }],
        env: "BIKESHEDDER_GOPLS",
        needs: Some("go"),
        install: "go install golang.org/x/tools/gopls@latest",
        // gopls finds the module of a file it is asked about, but symbol search covers only
        // the folders it was opened on.
        folders: |p, s| {
            if p.has("go.work") {
                vec![p.root.clone()]
            } else {
                modules(p, s, "go.mod")
            }
        },
        // Symbol search covers the repository, not the standard library and dependencies.
        init_options: |_| json!({ "symbolScope": "workspace" }),
        ..Server::DEFAULT
    },
    Server {
        key: "typescript",
        language: "TypeScript, JavaScript",
        extensions: &["ts", "mts", "cts", "tsx", "js", "mjs", "cjs", "jsx"],
        language_id: |ext| match ext {
            "tsx" => "typescriptreact",
            "jsx" => "javascriptreact",
            "js" | "mjs" | "cjs" => "javascript",
            _ => "typescript",
        },
        // TypeScript is its own server from version 7.
        programs: &[
            Program {
                name: "TypeScript",
                exe: "tsc",
                args: &["--lsp", "--stdio"],
                version: Some(&["--version"]),
                accepts: typescript_7,
                ..Program::DEFAULT
            },
            Program {
                name: "TypeScript",
                exe: "tsgo",
                args: &["--lsp", "--stdio"],
                version: Some(&["--version"]),
                accepts: typescript_7,
                ..Program::DEFAULT
            },
        ],
        env: "BIKESHEDDER_TYPESCRIPT_LSP",
        install: "npm install -g typescript@latest",
        set_up: |p, _| {
            dependencies::link(&dependencies::NPM, p);
            Ok(())
        },
        primed: true,
        ..Server::DEFAULT
    },
    Server {
        key: "python",
        language: "Python",
        extensions: &["py", "pyi"],
        language_id: |_| "python",
        programs: &[
            Program {
                name: "ty",
                exe: "ty",
                args: &["server"],
                version: Some(&["--version"]),
                places: local_bin_ty,
                ..Program::DEFAULT
            },
            Program {
                name: "Pyrefly",
                exe: "pyrefly",
                args: &["lsp"],
                version: Some(&["--version"]),
                places: local_bin_pyrefly,
                ..Program::DEFAULT
            },
            Program {
                name: "basedpyright",
                exe: "basedpyright-langserver",
                args: &["--stdio"],
                places: local_bin_basedpyright,
                ..Program::DEFAULT
            },
            Program {
                name: "Pyright",
                exe: "pyright-langserver",
                args: &["--stdio"],
                places: local_bin_pyright,
                ..Program::DEFAULT
            },
        ],
        env: "BIKESHEDDER_PYTHON_LSP",
        install: "uv tool install ty",
        set_up: |p, c| {
            dependencies::activate_virtual_env(p, c);
            Ok(())
        },
        primed: true,
        ..Server::DEFAULT
    },
    Server {
        key: "c",
        language: "C, C++, Objective-C",
        extensions: &["c", "h", "cc", "cpp", "cxx", "hpp", "hh", "hxx", "m", "mm"],
        language_id: c_family,
        programs: &[Program {
            name: "clangd",
            exe: "clangd",
            args: &["--background-index"],
            version: Some(&["--version"]),
            places: clangd,
            ..Program::DEFAULT
        }],
        env: "BIKESHEDDER_CLANGD",
        install: if cfg!(windows) {
            "winget install LLVM.LLVM"
        } else {
            "brew install llvm"
        },
        folders: |p, s| {
            if p.server_for(Path::new("x.c"))
                .is_some_and(|of| std::ptr::eq(of, s))
            {
                whole_repository(p, s)
            } else {
                vec![]
            }
        },
        set_up: |p, c| {
            c.args(compile_commands::args(p)?);
            Ok(())
        },
        primed: true,
        ..Server::DEFAULT
    },
    Server {
        key: "swift",
        language: "Swift",
        extensions: &["swift"],
        language_id: |ext| {
            if matches!(ext, "swift" | "") {
                "swift"
            } else {
                c_family(ext)
            }
        },
        programs: &[Program {
            name: "sourcekit-lsp",
            exe: "sourcekit-lsp",
            version: Some(&["--help"]),
            ..Program::DEFAULT
        }],
        env: "BIKESHEDDER_SOURCEKIT_LSP",
        install: if cfg!(target_os = "macos") {
            "xcode-select --install"
        } else if cfg!(windows) {
            "winget install Swift.Toolchain"
        } else {
            "swiftly install latest"
        },
        folders: |p, s| modules(p, s, "Package.swift"),
        ..Server::DEFAULT
    },
    Server {
        key: "csharp",
        language: "C#",
        extensions: &["cs"],
        language_id: |_| "csharp",
        programs: &[Program {
            name: "Roslyn",
            exe: "roslyn-language-server",
            args: &["--stdio", "--autoLoadProjects"],
            places: || home(".dotnet/tools/roslyn-language-server"),
            ..Program::DEFAULT
        }],
        env: "BIKESHEDDER_CSHARP_LSP",
        needs: Some("dotnet"),
        install: "dotnet tool install --global roslyn-language-server --prerelease",
        folders: |p, _| {
            p.root_if(|name| {
                name.ends_with(".sln") || name.ends_with(".slnx") || name.ends_with(".csproj")
            })
        },
        ..Server::DEFAULT
    },
    Server {
        key: "java",
        language: "Java",
        extensions: &["java"],
        language_id: |_| "java",
        // The flag keeps Eclipse's project files out of the worktree.
        programs: &[Program {
            name: "jdtls",
            exe: "jdtls",
            args: &["--jvm-arg=-Djava.import.generatesMetadataFilesAtProjectRoot=false"],
            version: Some(&["--help"]),
            ..Program::DEFAULT
        }],
        env: "BIKESHEDDER_JDTLS",
        install: if cfg!(windows) {
            "https://github.com/eclipse-jdtls/eclipse.jdt.ls"
        } else {
            "brew install jdtls"
        },
        folders: |p, _| p.root_if(is_jvm_build),
        init_options: |p| {
            json!({
                "extendedClientCapabilities": { "classFileContentsSupport": true },
                "settings": { "java": {
                    "symbols": { "includeSourceMethodDeclarations": true },
                    "autobuild": { "enabled": false },
                    // Of two builds, the one it can read without running it.
                    "import": { "gradle": { "enabled": !p.has("pom.xml") } },
                } },
            })
        },
        ..Server::DEFAULT
    },
    Server {
        key: "kotlin",
        language: "Kotlin",
        extensions: &["kt", "kts"],
        language_id: |_| "kotlin",
        programs: &[
            Program {
                name: "Kotlin LSP",
                exe: "kotlin-lsp",
                args: &["--stdio"],
                version: Some(&["--version"]),
                ..Program::DEFAULT
            },
            Program {
                name: "Kotlin LSP",
                exe: "intellij-server",
                args: &["--stdio"],
                version: Some(&["--version"]),
                ..Program::DEFAULT
            },
        ],
        env: "BIKESHEDDER_KOTLIN_LSP",
        install: if cfg!(windows) {
            "https://github.com/Kotlin/kotlin-lsp"
        } else {
            "brew install JetBrains/utils/kotlin-lsp"
        },
        folders: |p, _| {
            if p.files.iter().any(|f| f.ends_with(".kt")) {
                p.root_if(is_jvm_build)
            } else {
                vec![]
            }
        },
        ..Server::DEFAULT
    },
    Server {
        key: "ruby",
        language: "Ruby",
        extensions: &["rb", "rake", "gemspec"],
        language_id: |_| "ruby",
        programs: &[Program {
            name: "Ruby LSP",
            exe: "ruby-lsp",
            version: Some(&["--version"]),
            ..Program::DEFAULT
        }],
        env: "BIKESHEDDER_RUBY_LSP",
        install: "gem install ruby-lsp",
        set_up: |p, _| {
            dependencies::lock_gems(p);
            Ok(())
        },
        ..Server::DEFAULT
    },
    Server {
        key: "php",
        language: "PHP",
        extensions: &["php"],
        language_id: |_| "php",
        programs: &[
            Program {
                name: "Intelephense",
                exe: "intelephense",
                args: &["--stdio"],
                ..Program::DEFAULT
            },
            Program {
                name: "Phpactor",
                exe: "phpactor",
                args: &["language-server"],
                version: Some(&["--version"]),
                ..Program::DEFAULT
            },
        ],
        env: "BIKESHEDDER_PHP_LSP",
        install: "npm install -g intelephense",
        set_up: |p, _| {
            dependencies::link(&dependencies::COMPOSER, p);
            Ok(())
        },
        ..Server::DEFAULT
    },
    Server {
        key: "dart",
        language: "Dart",
        extensions: &["dart"],
        language_id: |_| "dart",
        programs: &[Program {
            name: "Dart",
            exe: "dart",
            args: &["language-server"],
            version: Some(&["--version"]),
            places: || home("flutter/bin/dart"),
            ..Program::DEFAULT
        }],
        env: "BIKESHEDDER_DART",
        install: if cfg!(windows) {
            "https://dart.dev/get-dart"
        } else {
            "brew install dart-sdk"
        },
        folders: |p, s| modules(p, s, "pubspec.yaml"),
        // Without this, it can't tell where any package is, the project's own included.
        prepare: Some((&["pub", "get"], ".dart_tool/package_config.json")),
        ..Server::DEFAULT
    },
];

fn c_family(ext: &str) -> &'static str {
    match ext {
        "c" => "c",
        "m" => "objective-c",
        "mm" => "objective-cpp",
        _ => "cpp",
    }
}

fn extension(path: &str) -> &str {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
}

impl Project {
    fn has(&self, file: &str) -> bool {
        self.files.iter().any(|f| f == file)
    }

    /// The whole worktree, if it has a file with such a name.
    fn root_if(&self, name: impl Fn(&str) -> bool) -> Vec<PathBuf> {
        let found = self
            .files
            .iter()
            .any(|f| name(f.rsplit('/').next().unwrap_or(f)));
        if found {
            vec![self.root.clone()]
        } else {
            vec![]
        }
    }
}

impl Project {
    /// The server for a file of this project. Swift's knows how a package's C and Objective-C
    /// files are compiled, so it takes them when clangd has nothing to go by.
    pub fn server_for(&self, path: &Path) -> Option<&'static Server> {
        let server = Server::for_path(path)?;
        let swift = Server::for_path(Path::new("x.swift"))?;
        let is_c = server.extensions.contains(&"c");
        if is_c && !swift.folders(self).is_empty() && !compile_commands::exist(self) {
            Some(swift)
        } else {
            Some(server)
        }
    }
}

impl Server {
    /// The server for a file, by its extension.
    pub fn for_path(path: &Path) -> Option<&'static Server> {
        let ext = path.extension()?.to_str()?;
        SERVERS.iter().find(|s| s.extensions.contains(&ext))
    }

    /// What to call it before knowing which program serves.
    pub fn name(&self) -> &'static str {
        self.programs[0].name
    }

    /// The programs that can serve, such as "ty, Pyrefly, basedpyright, Pyright".
    pub fn program_names(&self) -> String {
        let mut names: Vec<&str> = self.programs.iter().map(|p| p.name).collect();
        names.dedup();
        names.join(", ")
    }

    /// The program its environment variable names, which goes before the settings.
    pub fn env_path(&self) -> Option<PathBuf> {
        std::env::var_os(self.env)
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
    }

    /// The command that installs it, or the address that says how.
    pub fn install(&self) -> &'static str {
        self.install
    }

    pub fn install_is_address(&self) -> bool {
        self.install.starts_with("https:")
    }

    pub fn env(&self) -> &'static str {
        self.env
    }

    /// Whether any of `files` is in its language.
    pub fn serves_any(&self, files: &[String]) -> bool {
        files.iter().any(|f| self.serves(f))
    }

    fn serves(&self, path: &str) -> bool {
        self.extensions.contains(&extension(path))
    }

    /// Whether the change touches its language.
    pub fn is_touched(&self, project: &Project) -> bool {
        project.changed.iter().any(|f| {
            project
                .server_for(Path::new(f))
                .is_some_and(|s| std::ptr::eq(s, self))
        })
    }

    pub fn folders(&self, project: &Project) -> Vec<PathBuf> {
        (self.folders)(project, self)
    }

    /// Files to open so that it loads the projects they are in: some of the changed ones, then
    /// one from each folder with a project file.
    pub(super) fn primers(&self, project: &Project) -> Vec<PathBuf> {
        const CHANGED: usize = 8;
        if !self.primed {
            return vec![];
        }
        let here: HashSet<&str> = project.files.iter().map(String::as_str).collect();
        let mut open: Vec<&str> = project
            .changed
            .iter()
            .map(String::as_str)
            .filter(|f| self.serves(f) && here.contains(f))
            .take(CHANGED)
            .collect();
        let is_project = |f: &str| {
            matches!(
                f.rsplit('/').next(),
                Some(
                    "tsconfig.json"
                        | "jsconfig.json"
                        | "package.json"
                        | "pyproject.toml"
                        | "setup.py"
                        | "CMakeLists.txt"
                )
            )
        };
        let mut folders: Vec<&str> = project
            .files
            .iter()
            .filter(|f| is_project(f))
            .map(|f| f.rsplit_once('/').map_or("", |(d, _)| d))
            .filter(|d| !is_ignored(d))
            .collect();
        folders.push("");
        folders.sort_by_key(|d| (d.matches('/').count(), *d));
        folders.dedup();
        for folder in folders.into_iter().take(MAX_MODULES) {
            let own = |f: &&String| self.serves(f) && !is_ignored(f) && is_within(f, folder);
            if !open.iter().any(|f| is_within(f, folder)) {
                open.extend(project.files.iter().find(own).map(String::as_str));
            }
        }
        open.into_iter().map(|f| project.root.join(f)).collect()
    }

    /// A program that runs, or why there is none. Each candidate is run to make sure: rustup's
    /// proxy, for one, exists even when the component is not installed. In the worktree, as
    /// version managers pick the program by folder.
    pub(super) fn find(&self, project: &Project) -> Result<(PathBuf, &'static Program), String> {
        let root = &project.root;
        let runs = |path: &PathBuf, program: &Program| {
            let Some(args) = program.version else {
                return path.is_file();
            };
            path.is_file()
                && Command::new(path)
                    .args(args)
                    .current_dir(root)
                    .stdin(Stdio::null())
                    .stderr(Stdio::null())
                    .output()
                    .is_ok_and(|o| {
                        o.status.success() && (program.accepts)(&String::from_utf8_lossy(&o.stdout))
                    })
        };
        let from_env = self
            .env_path()
            .map(|path| (path, format!(", set by {}", self.env)));
        if let Some((path, source)) = from_env.or_else(|| {
            Some((
                project.programs.get(self.key)?.clone(),
                SET_IN_SETTINGS.to_string(),
            ))
        }) {
            let path = executable(&path).unwrap_or(path);
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let program = self
                .programs
                .iter()
                .find(|p| name.starts_with(p.exe))
                .unwrap_or(&self.programs[0]);
            let shown = crate::config::shorten(&path);
            return if runs(&path, program) {
                Ok((path, program))
            } else if path.is_file() {
                Err(format!(
                    "{shown} does not work as a language server for {}{source}",
                    self.language
                ))
            } else if path.is_absolute() {
                Err(format!("there is no program at {shown}{source}"))
            } else {
                Err(format!("“{shown}” is not a full path{source}"))
            };
        }
        let found = self.programs.iter().find_map(|program| {
            let path = on_path(program.exe)
                .chain((program.places)().iter().filter_map(|p| executable(p)))
                .find(|path| runs(path, program))?;
            Some((path, program))
        });
        let found = found.ok_or_else(|| {
            format!(
                "not installed — {} `{}`",
                if self.install_is_address() {
                    "see"
                } else {
                    "run"
                },
                self.install
            )
        })?;
        match self.needs {
            Some(program) if on_path(program).next().is_none() => {
                Err(format!("needs `{program}`, which is not on PATH"))
            }
            _ => Ok(found),
        }
    }

    /// The program that would serve, with what to call it, or why there is none. Looks from the
    /// user's own clone: the worktree's version manager files may be a stranger's.
    pub fn look(
        &self,
        clone: &Path,
        path: Option<PathBuf>,
    ) -> Result<(PathBuf, &'static str), String> {
        let programs = path.map(|p| (self.key, p)).into_iter().collect();
        let (path, program) = self.find(&Project {
            root: clone.into(),
            main: clone.into(),
            programs,
            ..Default::default()
        })?;
        Ok((path, program.name))
    }

    /// What to call a symbol of LSP kind `k`.
    pub(super) fn symbol_kind(&self, k: u64) -> &'static str {
        let language = (self.language_id)("");
        match k {
            2 => "mod",
            3 => "namespace",
            4 => "package",
            5 => "class",
            6 => "method",
            7 => "property",
            8 => "field",
            9 => "constructor",
            10 => "enum",
            11 if language == "rust" => "trait",
            11 if language == "swift" => "protocol",
            11 => "interface",
            12 => match language {
                "rust" => "fn",
                "go" | "swift" => "func",
                "kotlin" => "fun",
                _ => "function",
            },
            13 => "var",
            14 => "const",
            22 => "variant",
            23 => "struct",
            26 => "type",
            _ => "",
        }
    }
}

// ------------------------------------------------------------------ where programs are

/// Every `name` on PATH, in order.
pub(super) fn on_path(name: &str) -> impl Iterator<Item = PathBuf> + use<> {
    let paths: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| {
            std::env::split_paths(&p)
                .filter_map(|d| executable(&d.join(name)))
                .collect()
        })
        .unwrap_or_default();
    paths.into_iter()
}

/// The file that runs as `path`. On Windows its name has an extension; npm, for one, puts a shell
/// script without one next to the `.cmd` that works.
fn executable(path: &Path) -> Option<PathBuf> {
    const EXTENSIONS: [&str; 3] = ["exe", "cmd", "bat"];
    if !cfg!(windows)
        || path
            .extension()
            .is_some_and(|e| EXTENSIONS.iter().any(|x| e.eq_ignore_ascii_case(x)))
    {
        return path.is_file().then(|| path.to_path_buf());
    }
    let with = |extension: &str| {
        let mut path = path.as_os_str().to_owned();
        path.push(".");
        path.push(extension);
        PathBuf::from(path)
    };
    EXTENSIONS.into_iter().map(with).find(|p| p.is_file())
}

fn home(path: &str) -> Vec<PathBuf> {
    dirs::home_dir().map(|h| h.join(path)).into_iter().collect()
}

/// Homebrew and LLVM's installer for Windows keep it off PATH.
fn clangd() -> Vec<PathBuf> {
    if cfg!(windows) {
        return std::env::var_os("ProgramFiles")
            .map(|p| Path::new(&p).join("LLVM/bin/clangd"))
            .into_iter()
            .collect();
    }
    ["/opt/homebrew/opt", "/usr/local/opt"]
        .iter()
        .map(|d| Path::new(d).join("llvm/bin/clangd"))
        .collect()
}

// `uv tool` and `pipx` install here.
fn local_bin_ty() -> Vec<PathBuf> {
    home(".local/bin/ty")
}
fn local_bin_pyrefly() -> Vec<PathBuf> {
    home(".local/bin/pyrefly")
}
fn local_bin_basedpyright() -> Vec<PathBuf> {
    home(".local/bin/basedpyright-langserver")
}
fn local_bin_pyright() -> Vec<PathBuf> {
    home(".local/bin/pyright-langserver")
}

/// Files in `dir`, newest name first.
fn files_in(dir: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();
    found.sort();
    found.reverse();
    found
}

/// The copies of a server that Zed downloaded.
fn zed(name: &str) -> Vec<PathBuf> {
    let languages = if cfg!(windows) {
        dirs::data_local_dir()
            .map(|d| d.join("Zed/languages"))
            .into_iter()
            .collect()
    } else {
        home("Library/Application Support/Zed/languages")
    };
    languages
        .iter()
        .flat_map(|z| files_in(&z.join(name)))
        .collect()
}

/// The rustup component, then the copies bundled with VS Code / Cursor / Zed.
fn rust_analyzers() -> Vec<PathBuf> {
    let mut candidates: Vec<PathBuf> = vec![];
    if let Ok(out) = Command::new("rustup")
        .args(["which", "rust-analyzer"])
        .output()
    {
        if out.status.success() {
            candidates.push(PathBuf::from(String::from_utf8_lossy(&out.stdout).trim()));
        }
    }
    if let Some(home) = dirs::home_dir() {
        for ext_dir in [
            ".vscode/extensions",
            ".cursor/extensions",
            ".vscode-insiders/extensions",
        ] {
            if let Ok(rd) = std::fs::read_dir(home.join(ext_dir)) {
                let mut found: Vec<PathBuf> = rd
                    .flatten()
                    .filter(|e| {
                        e.file_name()
                            .to_string_lossy()
                            .starts_with("rust-lang.rust-analyzer-")
                    })
                    .map(|e| e.path().join("server").join("rust-analyzer"))
                    .collect();
                found.sort();
                candidates.extend(found.into_iter().rev());
            }
        }
    }
    candidates.extend(zed("rust-analyzer"));
    candidates
}

/// Where `go install` puts programs (VS Code uses that copy too), then Zed's copy.
fn gopls() -> Vec<PathBuf> {
    let mut candidates: Vec<PathBuf> = vec![];
    if let Some(bin) = std::env::var_os("GOBIN").filter(|b| !b.is_empty()) {
        candidates.push(PathBuf::from(bin).join("gopls"));
    }
    if let Some(paths) = std::env::var_os("GOPATH") {
        candidates.extend(
            std::env::split_paths(&paths)
                .filter(|p| p.is_absolute())
                .map(|p| p.join("bin/gopls")),
        );
    }
    candidates.extend(home("go/bin/gopls"));
    candidates.extend(zed("gopls"));
    candidates
}

/// `tsc --version` prints "Version 7.0.2".
fn typescript_7(version: &str) -> bool {
    let major = version
        .trim()
        .strip_prefix("Version ")
        .and_then(|v| v.split('.').next()?.parse::<u32>().ok());
    major.is_some_and(|m| m >= 7)
}

// ------------------------------------------------------------------ which folders to open

/// Servers load every folder they are given, so only so many are opened up front.
const MAX_MODULES: usize = 16;

fn whole_repository(p: &Project, s: &Server) -> Vec<PathBuf> {
    p.root_if(|name| s.serves(name))
}

fn is_jvm_build(name: &str) -> bool {
    matches!(
        name,
        "pom.xml" | "build.gradle" | "build.gradle.kts" | "settings.gradle" | "settings.gradle.kts"
    )
}

/// Dependencies and test data: projects there are not the repository's own.
pub(super) fn is_ignored(dir: &str) -> bool {
    dir.split('/').any(|s| {
        matches!(s, "vendor" | "testdata" | "node_modules")
            || s.starts_with('_') && !s.starts_with("__")
            || s.starts_with('.')
    })
}

/// Whether `file` is somewhere in `dir` (relative; empty for the root).
fn is_within(file: &str, dir: &str) -> bool {
    dir.is_empty() || file.strip_prefix(dir).is_some_and(|r| r.starts_with('/'))
}

/// Every folder with a `marker` file: first those the change touches, then the outermost.
fn modules(p: &Project, s: &Server, marker: &str) -> Vec<PathBuf> {
    let mut found: Vec<&str> = p
        .files
        .iter()
        .filter_map(|f| {
            if f == marker {
                Some("")
            } else {
                f.strip_suffix(marker)?.strip_suffix('/')
            }
        })
        .filter(|d| !is_ignored(d))
        .collect();
    // The innermost module around each changed file.
    let touched: HashSet<&str> = p
        .changed
        .iter()
        .filter(|f| s.serves(f))
        .filter_map(|f| {
            found
                .iter()
                .filter(|m| is_within(f, m))
                .max_by_key(|m| m.len())
                .copied()
        })
        .collect();
    found.sort_by_key(|m| {
        (
            !touched.contains(m),
            if m.is_empty() {
                0
            } else {
                m.split('/').count()
            },
            *m,
        )
    });
    found.truncate(MAX_MODULES);
    found
        .into_iter()
        .map(|m| {
            if m.is_empty() {
                p.root.clone()
            } else {
                p.root.join(m)
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wrong_path_says_what_is_wrong_with_it() {
        let server = SERVERS.iter().find(|s| s.key == "kotlin").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let text = dir.path().join("notes.txt");
        std::fs::write(&text, "not a program").unwrap();
        let error = |path: &str| server.look(dir.path(), Some(path.into())).unwrap_err();
        assert_eq!(error("asd"), "“asd” is not a full path, set in Settings");
        let nowhere = if cfg!(windows) {
            r"C:\nonexistent\kotlin-lsp"
        } else {
            "/nonexistent/kotlin-lsp"
        };
        assert_eq!(
            error(nowhere),
            format!("there is no program at {nowhere}, set in Settings")
        );
        assert_eq!(
            error(text.to_str().unwrap()),
            format!(
                "{} does not work as a language server for Kotlin, set in Settings",
                crate::config::shorten(&text)
            )
        );
    }

    fn project(files: &[&str], changed: &[&str]) -> Project {
        let own = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        Project {
            root: "/r".into(),
            main: "/main".into(),
            files: Arc::new(own(files)),
            changed: own(changed),
            ..Default::default()
        }
    }

    fn server(file: &str) -> &'static Server {
        Server::for_path(Path::new(file)).unwrap()
    }

    fn folders(file: &str, files: &[&str], changed: &[&str]) -> Vec<String> {
        server(file)
            .folders(&project(files, changed))
            .into_iter()
            .map(|p| crate::util::slashes(&p))
            .collect()
    }

    #[test]
    fn servers_by_extension() {
        let name = |p: &str| Server::for_path(Path::new(p)).map(|s| s.name());
        assert_eq!(name("/r/a.rs"), Some("rust-analyzer"));
        assert_eq!(name("/r/a.go"), Some("gopls"));
        assert_eq!(name("/r/a.tsx"), Some("TypeScript"));
        assert_eq!(name("/r/a.mm"), Some("clangd"));
        assert_eq!(name("/r/go.mod"), None);
        assert_eq!(name("/r/Makefile"), None);
        // No extension has two servers, and each server can be pointed at a program of choice.
        let mut seen = HashSet::new();
        for s in SERVERS {
            assert!(s.extensions.iter().all(|e| seen.insert(*e)), "{}", s.name());
            assert!(
                !s.env.is_empty()
                    && !s.install.is_empty()
                    && !(s.language_id)(s.extensions[0]).is_empty(),
                "{}",
                s.name()
            );
        }
    }

    #[test]
    fn go_folders() {
        assert!(folders("a.go", &["main.go"], &[]).is_empty());
        assert_eq!(folders("a.go", &["go.mod", "main.go"], &[]), ["/r"]);
        assert_eq!(
            folders("a.go", &["go.work", "a/go.mod", "b/go.mod"], &[]),
            ["/r"]
        );
        // Each module of a repository without a `go.work`, but not those the go command skips.
        assert_eq!(
            folders(
                "a.go",
                &[
                    "go.mod",
                    "tools/go.mod",
                    "vendor/x/go.mod",
                    "a/testdata/m/go.mod"
                ],
                &[]
            ),
            ["/r", "/r/tools"]
        );
    }

    #[test]
    fn changed_modules_come_first() {
        assert_eq!(
            folders(
                "a.go",
                &["a/go.mod", "b/go.mod", "b/c/go.mod"],
                &["b/c/x.go", "a.txt"]
            ),
            ["/r/b/c", "/r/a", "/r/b"]
        );
        // `ab/` is not inside `a/`.
        assert_eq!(
            folders(
                "a.dart",
                &["a/pubspec.yaml", "ab/pubspec.yaml"],
                &["ab/x.dart"]
            ),
            ["/r/ab", "/r/a"]
        );
        let many: Vec<String> = (0..40).map(|i| format!("m{i:02}/go.mod")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        let found = folders("a.go", &many, &["m39/x.go"]);
        assert_eq!((found.len(), found[0].as_str()), (MAX_MODULES, "/r/m39"));
    }

    #[test]
    fn other_folders() {
        assert_eq!(folders("a.py", &["svc/app/main.py"], &[]), ["/r"]);
        assert!(folders("a.py", &["README.md"], &[]).is_empty());
        assert_eq!(
            folders("a.java", &["app/pom.xml", "app/A.java"], &[]),
            ["/r"]
        );
        assert!(
            folders("a.java", &["A.java"], &[]).is_empty(),
            "no build to tell what is on the class path"
        );
        assert!(
            folders("a.kt", &["build.gradle.kts", "A.java"], &[]).is_empty(),
            "a Java project"
        );
        assert_eq!(folders("a.cs", &["src/X.csproj"], &[]), ["/r"]);
        assert_eq!(
            folders("a.swift", &["kit/Package.swift", "App/App.swift"], &[]),
            ["/r/kit"]
        );
    }

    #[test]
    fn objective_c_in_a_swift_package() {
        let name = |files: &[&str]| {
            project(files, &[])
                .server_for(Path::new("Sources/a.m"))
                .map(|s| s.name())
        };
        assert_eq!(
            name(&["Package.swift", "Sources/a.m"]),
            Some("sourcekit-lsp")
        );
        assert_eq!(
            name(&["Package.swift", "Sources/a.m", "compile_commands.json"]),
            Some("clangd")
        );
        assert_eq!(name(&["Sources/a.m"]), Some("clangd"));
    }

    #[test]
    fn files_that_load_projects() {
        let files = [
            "package.json",
            "packages/a/tsconfig.json",
            "packages/a/one.ts",
            "packages/a/two.ts",
            "packages/b/tsconfig.json",
            "packages/b/b.ts",
            "node_modules/x/package.json",
            "node_modules/x/x.js",
        ];
        let primers = |changed: &[&str]| {
            server("a.ts")
                .primers(&project(&files, changed))
                .into_iter()
                .map(|p| crate::util::slashes(&p))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            primers(&["packages/a/two.ts", "gone.ts"]),
            ["/r/packages/a/two.ts", "/r/packages/b/b.ts"]
        );
        assert_eq!(primers(&[]), ["/r/packages/a/one.ts", "/r/packages/b/b.ts"]);
        assert!(
            server("a.go")
                .primers(&project(&["go.mod", "a.go"], &["a.go"]))
                .is_empty()
        );
    }

    #[test]
    fn typescript_versions() {
        assert!(typescript_7("Version 7.0.2\n"));
        assert!(typescript_7("Version 10.1.0"));
        assert!(!typescript_7("Version 5.9.3\n"));
        assert!(!typescript_7("error"));
    }
}
