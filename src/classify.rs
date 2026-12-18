//! Separates what a reviewer must read from what they can skip.
//!
//! Every changed file gets a [`Category`], and every changed line of a file that is still
//! shown gets an optional [`Reason`] it can be skipped: imports, moved code, renames,
//! formatting, inline test modules. The rules are deliberately conservative: a file is only
//! called mechanical when *every* changed line has a reason, string literals and keywords
//! never count as renames, and config files and migrations keep moved or renamed values.

use crate::diff_model::{DiffLine, FileDiff, LineKind};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Category {
    /// Must be read.
    #[default]
    Core,
    Generated,
    Tests,
    /// Every change has a reason it can be skipped (imports, moves, renames, formatting).
    Mechanical,
    /// Read last, if at all: docs, changelogs, translations, CI config, version bumps.
    /// `FileClass::summary` says which.
    Peripheral,
}

impl Category {
    pub fn label(self) -> &'static str {
        match self {
            Category::Core => "",
            Category::Generated => "generated",
            Category::Tests => "tests",
            Category::Mechanical => "mechanical",
            Category::Peripheral => "peripheral",
        }
    }

    /// The lowest noise level that hides files of this category; core files are never hidden.
    pub fn hidden_from(self) -> Option<Level> {
        match self {
            Category::Core => None,
            Category::Generated => Some(Level::Generated),
            Category::Mechanical => Some(Level::Mechanical),
            Category::Tests => Some(Level::Tests),
            Category::Peripheral => Some(Level::Focus),
        }
    }
}

/// How much the review hides, from nothing to all but the core changes. Each level hides
/// what the one before it does, and more.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    Off,
    Generated,
    Mechanical,
    #[default]
    Tests,
    Focus,
}

impl Level {
    pub const ALL: [Level; 5] = [
        Level::Off,
        Level::Generated,
        Level::Mechanical,
        Level::Tests,
        Level::Focus,
    ];

    /// The step's name: how much is hidden, not what (that is [`Level::about`]).
    pub fn name(self) -> &'static str {
        match self {
            Level::Off => "Off",
            Level::Generated => "Low",
            Level::Mechanical => "Medium",
            Level::Tests => "High",
            Level::Focus => "Max",
        }
    }

    /// Everything this level hides, in a line.
    pub fn about(self) -> &'static str {
        match self {
            Level::Off => "Nothing is hidden; generated files start collapsed.",
            Level::Generated => "Hides generated files.",
            Level::Mechanical => {
                "Hides generated files and mechanical changes: formatting, imports, moved code and renames."
            }
            Level::Tests => "Hides generated files, mechanical changes and tests.",
            Level::Focus => {
                "Hides generated files, mechanical changes, tests, comments, docs, changelogs, translations, CI config and version bumps."
            }
        }
    }

    pub fn index(self) -> usize {
        self as usize
    }

    pub fn from_index(i: usize) -> Level {
        Level::ALL[i.min(Level::ALL.len() - 1)]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Reason {
    /// Inside an inline test module (`#[cfg(test)]`).
    Test,
    /// An import or module declaration.
    Import,
    /// A re-export (`pub use`, `pub mod x;`, `export … from`): skipped like an import, but named.
    Reexport,
    /// An import that only runs a module (`import './styles.css'`).
    SideEffectImport,
    /// Part of a block of at least three lines removed or added elsewhere in the change;
    /// `file` is the index of the file on the other side.
    Moved {
        file: u32,
    },
    /// A removed line between moved blocks that was edited (or dropped) on the way to `file`;
    /// the edit is shown there instead (see [`MovedEdit`]).
    MovedEdited {
        file: u32,
    },
    /// Only identifiers changed, consistently, and the old name is gone from the tree.
    Rename,
    /// The hunk is identical once whitespace is ignored.
    Format,
    Comment,
    Blank,
}

impl Reason {
    /// The lowest noise level that folds these lines away. Comments are prose a reviewer
    /// reads, and side-effect imports run code: only Focus, for a pass over the logic alone,
    /// folds them.
    pub fn hidden_from(self) -> Option<Level> {
        match self {
            Reason::Import
            | Reason::Reexport
            | Reason::Moved { .. }
            | Reason::MovedEdited { .. }
            | Reason::Rename
            | Reason::Format => Some(Level::Mechanical),
            Reason::Test => Some(Level::Tests),
            Reason::Comment | Reason::SideEffectImport => Some(Level::Focus),
            Reason::Blank => None,
        }
    }
    fn kind(self) -> u8 {
        match self {
            Reason::Test => 0,
            Reason::Import => 1,
            Reason::Moved { .. } | Reason::MovedEdited { .. } => 2,
            Reason::Rename => 3,
            Reason::Format => 4,
            Reason::Reexport => 5,
            Reason::SideEffectImport => 6,
            Reason::Comment => 7,
            Reason::Blank => 8,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct FileClass {
    pub category: Category,
    /// Why a non-core file can be skipped, e.g. "imports" or "moved code, imports".
    pub summary: String,
    /// Per hunk, per line: why the line can be skipped (`None`: read it). Context lines are `None`.
    pub reasons: Vec<Vec<Option<Reason>>>,
    /// Identifier renames found in this file, old → new.
    pub renames: Vec<(String, String)>,
    /// Lines of other files that moved here with edits: show them as removed lines here.
    pub moved_edits: Vec<MovedEdit>,
}

/// Removed lines of another file, edited or dropped while their block moved into this one.
/// Shown in this file, just before line `before` of hunk `hunk`, as the "before" side of the edit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MovedEdit {
    pub hunk: usize,
    pub before: usize,
    pub from_file: usize,
    pub from_hunk: usize,
    /// Indexes into that hunk's lines.
    pub lines: std::ops::Range<usize>,
    /// The lines of `hunk` they became; empty if they were dropped.
    pub became: std::ops::Range<usize>,
}

impl FileClass {
    pub fn is_noise(&self) -> bool {
        self.category != Category::Core
    }
}

pub struct Input<'a> {
    pub diff: &'a FileDiff,
    pub old: Option<&'a str>,
    pub new: Option<&'a str>,
    /// Already known to be generated (attributes, forge flag, markers).
    pub generated: bool,
}

/// Looks up where names occur in the head tree: returns (path, name) for each occurrence.
pub type NameLookup<'a> = &'a dyn Fn(&[String]) -> Vec<(String, String)>;

/// A foldable run of lines inside one hunk: `start..end` index the hunk's lines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoldRun {
    pub start: usize,
    pub end: usize,
    /// The reasons in the run, most frequent first (one per kind).
    pub reasons: Vec<Reason>,
}

/// Fewest lines worth folding: folding fewer saves no space.
pub const MIN_FOLD: usize = 3;

/// Maximal runs of skippable changed lines in a hunk. Blank changed lines and unchanged
/// lines between them join a run; comments and must-read lines end it.
pub fn fold_runs(
    lines: &[DiffLine],
    reasons: &[Option<Reason>],
    min: usize,
    level: Level,
) -> Vec<FoldRun> {
    let noise = |i: usize| {
        lines[i].kind != LineKind::Context
            && reasons
                .get(i)
                .copied()
                .flatten()
                .and_then(Reason::hidden_from)
                .is_some_and(|l| l <= level)
    };
    let neutral = |i: usize| {
        lines[i].kind == LineKind::Context
            || reasons.get(i).copied().flatten() == Some(Reason::Blank)
    };
    let mut runs = vec![];
    let mut i = 0;
    while i < lines.len() {
        if !noise(i) {
            i += 1;
            continue;
        }
        let start = i;
        let mut end = i + 1; // one past the last noise line
        let mut j = i + 1;
        while j < lines.len() && (noise(j) || neutral(j)) {
            if noise(j) {
                end = j + 1;
            }
            j += 1;
        }
        if end - start >= min {
            let mut counts: Vec<(Reason, usize)> = vec![];
            for r in (start..end)
                .filter(|&k| noise(k))
                .filter_map(|k| reasons[k])
            {
                match counts.iter_mut().find(|(c, _)| c.kind() == r.kind()) {
                    Some((_, n)) => *n += 1,
                    None => counts.push((r, 1)),
                }
            }
            counts.sort_by_key(|c| std::cmp::Reverse(c.1));
            runs.push(FoldRun {
                start,
                end,
                reasons: counts.into_iter().map(|(r, _)| r).collect(),
            });
        }
        i = end.max(j);
    }
    runs
}

/// Splits runs at `cuts` (sorted line indexes) that fall strictly inside one, so something can
/// be shown between the halves.
pub fn split_runs(runs: Vec<FoldRun>, cuts: &[usize]) -> Vec<FoldRun> {
    let mut out = Vec::with_capacity(runs.len());
    for run in runs {
        let mut start = run.start;
        for &c in cuts.iter().filter(|&&c| c > run.start && c < run.end) {
            out.push(FoldRun {
                start,
                end: c,
                reasons: run.reasons.clone(),
            });
            start = c;
        }
        out.push(FoldRun { start, ..run });
    }
    out
}

// ------------------------------------------------------------------ paths

pub fn is_test_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let mut segs: Vec<&str> = lower.split('/').collect();
    let name = segs.pop().unwrap_or("");
    // Docs under a test data folder are fixtures; under `write-tests/` (a skill) they are docs.
    if segs.iter().any(|s| {
        matches!(
            *s,
            "test"
                | "tests"
                | "__tests__"
                | "testdata"
                | "test_data"
                | "fixtures"
                | "__fixtures__"
                | "__snapshots__"
        )
    }) {
        return true;
    }
    let dir_hit = segs.iter().any(|s| {
        // Not `spec/`: outside RSpec it holds specifications (protocols, schemas); `*.spec.ts`
        // and `*_spec.rb` are caught by name.
        matches!(
            *s,
            "test-utils" | "test_utils" | "testutils" | "testing" | "e2e" | "benches"
        ) || s.starts_with("e2e-")
            || s.starts_with("e2e_")
            || s.ends_with("-tests")
            || s.ends_with("_tests")
            || s.ends_with("-test")
            || s.ends_with("_test")
    });
    if dir_hit {
        return !is_docs(&lower);
    }
    if is_config(path) {
        return false; // `schedule_tests.yml` is CI, not a test
    }
    let stem = name.rsplit_once('.').map(|(s, _)| s).unwrap_or(name);
    matches!(name, "tests.rs" | "test.rs" | "conftest.py")
        || stem.ends_with("_test")
        || stem.ends_with("_tests")
        || stem.ends_with("_spec")
        || (stem.starts_with("test_") && name.ends_with(".py"))
        || name.contains(".test.")
        || name.contains(".spec.")
        || (path.rsplit('/').next().is_some_and(|n| {
            let s = n.rsplit_once('.').map(|(s, _)| s).unwrap_or(n);
            (s.ends_with("Test") || s.ends_with("Tests"))
                && n.ends_with(".java")
                    | n.ends_with(".kt")
                    | n.ends_with(".cs")
                    | n.ends_with(".swift")
        }))
}

fn is_docs(lower: &str) -> bool {
    lower.ends_with(".md")
        || lower.ends_with(".mdx")
        || lower.ends_with(".rst")
        || lower.ends_with(".adoc")
}

/// Config, data and migrations: values that move or change name still matter there.
fn is_config(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let name = lower.rsplit('/').next().unwrap_or(&lower);
    const EXT: &[&str] = &[
        ".toml",
        ".yaml",
        ".yml",
        ".json",
        ".ini",
        ".cfg",
        ".conf",
        ".env",
        ".properties",
        ".sql",
        ".tf",
        ".tfvars",
        ".hcl",
        ".xml",
        ".plist",
        ".lock",
    ];
    EXT.iter().any(|e| name.ends_with(e))
        || name.starts_with(".env")
        || name == "dockerfile"
        || name.ends_with(".dockerfile")
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Lang {
    Rust,
    Python,
    Js,
    Go,
    Jvm,
    CSharp,
    C,
    Swift,
    Dart,
    Ruby,
    Php,
    Shell,
    Sql,
    Other,
}

fn lang_of(path: &str) -> Lang {
    let lower = path.to_ascii_lowercase();
    let name = lower.rsplit('/').next().unwrap_or(&lower);
    let ext = name.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    match ext {
        "rs" => Lang::Rust,
        "py" | "pyi" => Lang::Python,
        "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "mts" | "cts" | "vue" | "svelte" => Lang::Js,
        "go" => Lang::Go,
        "java" | "kt" | "kts" | "scala" | "groovy" => Lang::Jvm,
        "cs" => Lang::CSharp,
        "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "m" | "mm" => Lang::C,
        "swift" => Lang::Swift,
        "dart" => Lang::Dart,
        "rb" => Lang::Ruby,
        "php" => Lang::Php,
        "sh" | "bash" | "zsh" | "toml" | "yaml" | "yml" => Lang::Shell,
        "sql" => Lang::Sql,
        _ if matches!(name, "justfile" | "makefile" | "dockerfile") => Lang::Shell,
        _ => Lang::Other,
    }
}

fn is_comment(lang: Lang, line: &str) -> bool {
    let s = line.trim_start();
    match lang {
        Lang::Rust
        | Lang::Js
        | Lang::Go
        | Lang::Jvm
        | Lang::CSharp
        | Lang::C
        | Lang::Swift
        | Lang::Dart
        | Lang::Php => {
            s.starts_with("//")
                || s.starts_with("/*")
                || s.starts_with("* ")
                || s == "*"
                || s.starts_with("*/")
        }
        Lang::Python | Lang::Ruby | Lang::Shell => s.starts_with('#'),
        Lang::Sql => s.starts_with("--"),
        Lang::Other => false,
    }
}

/// [`Grammar::wiring`] for languages without a grammar here: one-line statements only.
fn wiring_line(lang: Lang, line: &str) -> Option<Reason> {
    let s = line.trim();
    match lang {
        Lang::Js if s.starts_with("import '") || s.starts_with("import \"") => {
            Some(Reason::SideEffectImport)
        }
        Lang::Js
            if (s.starts_with("export {") || s.starts_with("export *")) && s.contains(" from ") =>
        {
            Some(Reason::Reexport)
        }
        Lang::Dart
            if (s.starts_with("export '") || s.starts_with("export \"")) && s.ends_with(';') =>
        {
            Some(Reason::Reexport)
        }
        _ => None,
    }
}

// ------------------------------------------------------------------ structure

/// Per line (0-based): (inside an import statement, inside inline test code). Line-based,
/// for languages without a grammar here (see [`grammar_of`]).
fn structure(lang: Lang, text: &str) -> (Vec<bool>, Vec<bool>) {
    let lines: Vec<&str> = text.split('\n').collect();
    let n = lines.len();
    let mut decl = vec![false; n];
    let test = vec![false; n];
    let mut i = 0;
    while i < n {
        if let Some(end) = import_end(lang, &lines, i) {
            for d in decl.iter_mut().take(end + 1).skip(i) {
                *d = true;
            }
            i = end + 1;
            continue;
        }
        i += 1;
    }
    (decl, test)
}

/// If an import statement starts at line `i`, the line it ends on.
fn import_end(lang: Lang, lines: &[&str], i: usize) -> Option<usize> {
    let s = lines[i].trim();
    let until = |pred: &dyn Fn(&str) -> bool| -> usize {
        (i..lines.len())
            .find(|&j| pred(lines[j]))
            .unwrap_or(lines.len() - 1)
    };
    match lang {
        // Read with tree-sitter (see `read_syntax`).
        Lang::Rust => None,
        Lang::Python => {
            let starts =
                s.starts_with("import ") || (s.starts_with("from ") && s.contains(" import"));
            starts.then(|| {
                if s.contains('(') && !s.contains(')') {
                    until(&|l| l.contains(')'))
                } else if s.ends_with('\\') {
                    until(&|l| !l.trim_end().ends_with('\\'))
                } else {
                    i
                }
            })
        }
        Lang::Js => {
            // Side-effect imports run a module and re-exports change what this one exposes: see
            // `wiring_line`, and `Grammar::wiring` in the parse-tree rules.
            let side_effect = s.starts_with("import '") || s.starts_with("import \"");
            let import = s.starts_with("import ") || s.starts_with("import{");
            if side_effect {
                None
            } else if import {
                Some(
                    if s.contains(" from ")
                        || s.contains("require(")
                        || s.ends_with(';') && !s.ends_with("{;")
                    {
                        i
                    } else {
                        until(&|l| {
                            l.contains(" from ")
                                || l.trim_start().starts_with("} from")
                                || l.trim_start().starts_with("from ")
                        })
                    },
                )
            } else {
                None
            }
        }
        Lang::Go => {
            if s == "import (" {
                Some(until(&|l| l.trim() == ")"))
            } else {
                (s.starts_with("import ") || s.starts_with("package ")).then_some(i)
            }
        }
        Lang::Jvm => (s.starts_with("import ") || s.starts_with("package ")).then_some(i),
        Lang::CSharp => (s.starts_with("using ") && s.ends_with(';') && !s.contains('(')
            || s.starts_with("namespace ") && s.ends_with(';'))
        .then_some(i),
        Lang::C => (s.starts_with("#include") || s.starts_with("#import")).then_some(i),
        Lang::Swift => s.starts_with("import ").then_some(i),
        // `import 'a.dart'\n    show A, B;`. `part` joins a file to the library, like Rust's `mod a;`.
        Lang::Dart => {
            let starts = [
                "import '",
                "import \"",
                "part '",
                "part \"",
                "part of ",
                "library ",
            ]
            .iter()
            .any(|p| s.starts_with(p));
            starts.then(|| until(&|l| l.contains(';')))
        }
        Lang::Ruby => (s.starts_with("require ")
            || s.starts_with("require_relative ")
            || s.starts_with("require("))
        .then_some(i),
        Lang::Php => (s.starts_with("use ") && s.ends_with(';')
            || s.starts_with("namespace ") && s.ends_with(';'))
        .then_some(i),
        Lang::Shell | Lang::Sql | Lang::Other => None,
    }
}

// ------------------------------------------------------------------ tree-sitter

/// Languages read with a parser rather than line rules.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Grammar {
    Rust,
    Python,
    TypeScript,
    Tsx,
    JavaScript,
}

fn grammar_of(path: &str) -> Option<Grammar> {
    let lower = path.to_ascii_lowercase();
    let ext = lower.rsplit_once('.').map(|(_, e)| e)?;
    Some(match ext {
        "rs" => Grammar::Rust,
        "py" | "pyi" => Grammar::Python,
        "ts" | "mts" | "cts" => Grammar::TypeScript,
        "tsx" => Grammar::Tsx,
        "js" | "jsx" | "mjs" | "cjs" => Grammar::JavaScript,
        _ => return None,
    })
}

impl Grammar {
    fn language(self) -> tree_sitter::Language {
        match self {
            Grammar::Rust => tree_sitter_rust::LANGUAGE.into(),
            Grammar::Python => tree_sitter_python::LANGUAGE.into(),
            Grammar::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Grammar::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Grammar::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
        }
    }

    fn is_comment(self, kind: &str) -> bool {
        match self {
            Grammar::Rust => matches!(kind, "line_comment" | "block_comment"),
            _ => kind == "comment",
        }
    }

    fn is_string(self, kind: &str) -> bool {
        match self {
            Grammar::Rust => matches!(
                kind,
                "string_literal" | "raw_string_literal" | "char_literal"
            ),
            Grammar::Python => kind == "string",
            _ => matches!(kind, "string" | "template_string" | "regex" | "jsx_text"),
        }
    }

    fn is_ident(self, kind: &str) -> bool {
        match self {
            Grammar::Rust => matches!(
                kind,
                "identifier"
                    | "type_identifier"
                    | "field_identifier"
                    | "shorthand_field_identifier"
            ),
            Grammar::Python => kind == "identifier",
            _ => matches!(
                kind,
                "identifier"
                    | "property_identifier"
                    | "type_identifier"
                    | "shorthand_property_identifier"
                    | "shorthand_property_identifier_pattern"
                    | "private_property_identifier"
                    | "statement_identifier"
            ),
        }
    }

    /// Whether `node` is a statement like an import that does more than bring in a name.
    fn wiring(self, node: tree_sitter::Node, text: &str) -> Option<Reason> {
        match (self, node.kind()) {
            (Grammar::Rust, "use_declaration" | "extern_crate_declaration") => {
                is_public(node, text).then_some(Reason::Reexport)
            }
            (Grammar::Rust, "mod_item") => (node.child_by_field_name("body").is_none()
                && is_public(node, text))
            .then_some(Reason::Reexport),
            (Grammar::Rust | Grammar::Python, _) => None,
            (_, "export_statement") => node.child_by_field_name("source").map(|_| Reason::Reexport),
            (_, "import_statement") => {
                (!self.is_import(node, text)).then_some(Reason::SideEffectImport)
            }
            _ => None,
        }
    }

    /// Whether `node` is a plain import or module declaration (see also [`Grammar::wiring`]).
    fn is_import(self, node: tree_sitter::Node, text: &str) -> bool {
        match (self, node.kind()) {
            // `pub use` and `pub mod` change a crate's public API; `pub(crate) use` does not.
            (Grammar::Rust, "use_declaration" | "extern_crate_declaration") => {
                !is_public(node, text)
            }
            (Grammar::Rust, "mod_item") => {
                node.child_by_field_name("body").is_none() && !is_public(node, text)
            }
            (
                Grammar::Python,
                "import_statement" | "import_from_statement" | "future_import_statement",
            ) => true,
            (Grammar::Python, _) | (Grammar::Rust, _) => false,
            // `import './styles.css'` binds nothing and runs the module: not an import to skip.
            (_, "import_statement") => {
                let mut cursor = node.walk();
                node.named_children(&mut cursor)
                    .any(|c| matches!(c.kind(), "import_clause" | "import_require_clause"))
            }
            // `const x = require('x')`
            (_, "lexical_declaration" | "variable_declaration") => {
                let mut cursor = node.walk();
                let mut declarators = node
                    .named_children(&mut cursor)
                    .filter(|c| c.kind() == "variable_declarator")
                    .peekable();
                declarators.peek().is_some()
                    && declarators.all(|d| {
                        d.child_by_field_name("value").is_some_and(|v| {
                            v.kind() == "call_expression"
                                && v.child_by_field_name("function")
                                    .is_some_and(|f| &text[f.byte_range()] == "require")
                        })
                    })
            }
            _ => false,
        }
    }
}

/// A source token as tree-sitter sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Tok {
    Ident(String),
    /// String, char, template and regex literals.
    Str(String),
    /// Comments, and docstrings in Python.
    Comment(String),
    /// Keywords, punctuation, numbers, primitive types: anything that must stay the same.
    Other(String),
}

/// What the parse tree says about each line of a file (0-based).
struct Syntax {
    decl: Vec<bool>,
    /// Re-exports and side-effect imports.
    wiring: Vec<Option<Reason>>,
    test: Vec<bool>,
    comment: Vec<bool>,
    tokens: Vec<Vec<Tok>>,
    /// Rows (first, last) of declarations that touch a changed line: items of a file, or of a
    /// class, impl, trait or module body.
    items: Vec<(usize, usize)>,
}

impl Syntax {
    /// Whether rows `a..=b` hold whole declarations and nothing else but blanks and comments,
    /// so moving them reorders definitions rather than statements.
    fn whole_items(&self, a: usize, b: usize) -> bool {
        let mut any = false;
        for &(r0, r1) in &self.items {
            if r1 < a || r0 > b || (r0 <= a && r1 >= b && (r0 < a || r1 > b)) {
                continue; // apart, or the class or impl around the block
            }
            if r0 < a || r1 > b {
                return false; // cut in two
            }
            any = true;
        }
        any && (a..=b).all(|r| {
            self.items
                .iter()
                .any(|&(r0, r1)| r0 >= a && r1 <= b && r0 <= r && r <= r1)
                || self.tokens.get(r).is_none_or(|t| t.is_empty())
                || self.comment.get(r).copied().unwrap_or(false)
        })
    }
}

impl Grammar {
    /// Whether children of `node` are declarations that can be reordered freely.
    fn holds_items(self, node: tree_sitter::Node) -> bool {
        match (self, node.kind()) {
            (Grammar::Rust, "source_file" | "declaration_list") => true,
            (Grammar::Python, "module") => true,
            (Grammar::Python, "block") => node
                .parent()
                .is_some_and(|p| p.kind() == "class_definition"),
            (Grammar::Python, _) | (Grammar::Rust, _) => false,
            (_, "program" | "class_body" | "interface_body") => true,
            _ => false,
        }
    }
}

fn parser_for(g: Grammar) -> Option<tree_sitter::Parser> {
    let mut p = tree_sitter::Parser::new();
    p.set_language(&g.language()).ok()?;
    Some(p)
}

/// Whether a Rust attribute's content (between `#[` and `]`) marks test code.
fn is_test_attr(content: &str) -> bool {
    let c: String = content.chars().filter(|c| !c.is_whitespace()).collect();
    let path = c.split('(').next().unwrap_or("");
    c.starts_with("cfg(test")
        || c.starts_with("cfg(all(test")
        || path == "test"
        || path.ends_with("::test")
        || path == "rstest"
        || path == "test_case"
}

/// A Rust item marked plain `pub` (not `pub(crate)`, `pub(super)`…).
fn is_public(node: tree_sitter::Node, text: &str) -> bool {
    let mut cursor = node.walk();
    let public = node
        .children(&mut cursor)
        .any(|c| c.kind() == "visibility_modifier" && text[c.byte_range()].trim() == "pub");
    public
}

/// A Python string that is the first statement of a module, class or function body.
fn is_docstring(node: tree_sitter::Node) -> bool {
    let Some(stmt) = node
        .parent()
        .filter(|p| p.kind() == "expression_statement" && p.named_child_count() == 1)
    else {
        return false;
    };
    if !stmt
        .parent()
        .is_some_and(|b| matches!(b.kind(), "module" | "block"))
    {
        return false;
    }
    let mut prev = stmt.prev_named_sibling();
    while let Some(p) = prev {
        if p.kind() != "comment" {
            return false;
        }
        prev = p.prev_named_sibling();
    }
    true
}

/// One side of one file to parse: (file index, old side?, grammar, text, lines to read).
type ParseJob<'a> = (usize, bool, Grammar, &'a str, Vec<bool>);

/// Parses the files to analyze that have a grammar, the old and new side of each, on
/// several threads when there is enough to parse. A side with no changed lines is skipped.
fn parse_files(inputs: &[Input], analyze: &[bool]) -> Vec<(Option<Syntax>, Option<Syntax>)> {
    let mut jobs: Vec<ParseJob> = vec![];
    for (fi, inp) in inputs.iter().enumerate().filter(|(i, _)| analyze[*i]) {
        let Some(grammar) = grammar_of(inp.diff.path()) else {
            continue;
        };
        for (removed, text) in [(true, inp.old), (false, inp.new)] {
            let Some(text) = text else { continue };
            let kind = if removed {
                LineKind::Removed
            } else {
                LineKind::Added
            };
            let mut wanted = vec![false; text.split('\n').count()];
            let mut any = false;
            for l in inp
                .diff
                .hunks
                .iter()
                .flat_map(|h| &h.lines)
                .filter(|l| l.kind == kind)
            {
                if let Some(x) = (if removed { l.old_no } else { l.new_no })
                    .and_then(|n| wanted.get_mut(n as usize - 1))
                {
                    *x = true;
                    any = true;
                }
            }
            if any {
                jobs.push((fi, removed, grammar, text, wanted));
            }
        }
    }
    let mut out: Vec<(Option<Syntax>, Option<Syntax>)> =
        (0..inputs.len()).map(|_| (None, None)).collect();
    // About 64 KiB of source per thread (a couple of ms of parsing); a thread costs ~20 µs.
    let bytes: usize = jobs.iter().map(|j| j.3.len()).sum();
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    let threads = (bytes / (64 * 1024)).clamp(1, cores.min(8));
    // Largest files first, each to the least loaded thread.
    jobs.sort_by_key(|j| std::cmp::Reverse(j.3.len()));
    let mut buckets: Vec<(usize, Vec<ParseJob>)> = (0..threads).map(|_| (0, vec![])).collect();
    for job in jobs {
        let b = buckets.iter_mut().min_by_key(|b| b.0).unwrap();
        b.0 += job.3.len();
        b.1.push(job);
    }
    let parse_all = |jobs: Vec<ParseJob>| -> Vec<(usize, bool, Option<Syntax>)> {
        let mut parsers: HashMap<Grammar, Option<tree_sitter::Parser>> = HashMap::new();
        jobs.into_iter()
            .map(|(fi, removed, g, text, wanted)| {
                let syn = parsers
                    .entry(g)
                    .or_insert_with(|| parser_for(g))
                    .as_mut()
                    .and_then(|p| read_syntax(p, g, text, &wanted));
                (fi, removed, syn)
            })
            .collect()
    };
    let results: Vec<(usize, bool, Option<Syntax>)> = if threads == 1 {
        buckets.pop().map(|b| parse_all(b.1)).unwrap_or_default()
    } else {
        std::thread::scope(|scope| {
            let handles: Vec<_> = buckets
                .into_iter()
                .map(|b| scope.spawn(|| parse_all(b.1)))
                .collect();
            handles
                .into_iter()
                .flat_map(|h| h.join().unwrap_or_default())
                .collect()
        })
    };
    for (fi, removed, syn) in results {
        if removed {
            out[fi].0 = syn;
        } else {
            out[fi].1 = syn;
        }
    }
    out
}

/// Reads the parse tree of `text` along the paths that lead to the `wanted` lines (0-based)
/// only: the rest of the file is parsed but never walked.
fn read_syntax(
    parser: &mut tree_sitter::Parser,
    g: Grammar,
    text: &str,
    wanted: &[bool],
) -> Option<Syntax> {
    let tree = parser.parse(text, None)?;
    let rows = text.split('\n').count();
    let mut syn = Syntax {
        decl: vec![false; rows],
        wiring: vec![None; rows],
        test: vec![false; rows],
        comment: vec![false; rows],
        tokens: vec![vec![]; rows],
        items: vec![],
    };
    let mut prefix = vec![0usize; rows + 1];
    for r in 0..rows {
        prefix[r + 1] = prefix[r] + usize::from(wanted.get(r).copied().unwrap_or(false));
    }
    let hits = |r0: usize, r1: usize| prefix[(r1 + 1).min(rows)] > prefix[r0.min(rows)];
    let mark = |v: &mut Vec<bool>, a: usize, b: usize| {
        v.iter_mut().take(b + 1).skip(a).for_each(|x| *x = true)
    };
    let src = |n: tree_sitter::Node| &text[n.byte_range()];
    let attr_content = |n: tree_sitter::Node| {
        src(n)
            .trim_start_matches("#!")
            .trim_start_matches('#')
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_string()
    };
    let root = tree.root_node();

    // Rust: `#![cfg(test)]` at the top makes the whole file test code.
    if g == Grammar::Rust {
        let mut cursor = root.walk();
        for child in root.named_children(&mut cursor) {
            match child.kind() {
                "inner_attribute_item" if is_test_attr(&attr_content(child)) => {
                    mark(&mut syn.test, 0, rows - 1)
                }
                "inner_attribute_item" | "line_comment" | "block_comment" => continue,
                _ => {}
            }
            break;
        }
    }

    let mut cursor = root.walk();
    'walk: loop {
        let node = cursor.node();
        let (r0, r1) = (node.start_position().row, node.end_position().row);
        let mut descend = false;
        if hits(r0, r1) {
            if node.is_named()
                && !g.is_comment(node.kind())
                && node.parent().is_some_and(|p| g.holds_items(p))
            {
                syn.items.push((r0, r1));
            }
            if node.is_named() && g.is_import(node, text) {
                mark(&mut syn.decl, r0, r1);
            }
            if let Some(reason) = node.is_named().then(|| g.wiring(node, text)).flatten() {
                syn.wiring
                    .iter_mut()
                    .take(r1 + 1)
                    .skip(r0)
                    .for_each(|w| *w = Some(reason));
            }
            // Rust test attributes cover the item after them, past other attributes and comments.
            if g == Grammar::Rust {
                if node.kind() == "attribute_item" {
                    if is_test_attr(&attr_content(node)) {
                        let mut item = node.next_named_sibling();
                        while let Some(n) = item.filter(|n| {
                            matches!(
                                n.kind(),
                                "attribute_item" | "line_comment" | "block_comment"
                            )
                        }) {
                            item = n.next_named_sibling();
                        }
                        mark(
                            &mut syn.test,
                            r0,
                            item.map(|n| n.end_position().row).unwrap_or(r1),
                        );
                    }
                } else if node.is_named() {
                    let mut prev = node.prev_named_sibling();
                    while let Some(a) = prev.filter(|n| {
                        matches!(
                            n.kind(),
                            "attribute_item" | "line_comment" | "block_comment"
                        )
                    }) {
                        if a.kind() == "attribute_item" && is_test_attr(&attr_content(a)) {
                            mark(&mut syn.test, a.start_position().row, r1);
                            break;
                        }
                        prev = a.prev_named_sibling();
                    }
                }
            }
            let kind = node.kind();
            let comment = g.is_comment(kind)
                || (g == Grammar::Python && kind == "string" && is_docstring(node));
            let atomic = comment || g.is_string(kind);
            if atomic || node.child_count() == 0 {
                for (i, part) in src(node).split('\n').enumerate() {
                    let row = r0 + i;
                    if !wanted.get(row).copied().unwrap_or(false) {
                        continue;
                    }
                    let part = part.trim_end_matches('\r');
                    if part.trim().is_empty() && !atomic {
                        continue;
                    }
                    let tok = if comment {
                        Tok::Comment(part.to_string())
                    } else if g.is_string(kind) {
                        Tok::Str(part.to_string())
                    } else if g.is_ident(kind) {
                        Tok::Ident(part.to_string())
                    } else {
                        Tok::Other(part.to_string())
                    };
                    syn.tokens[row].push(tok);
                }
            } else {
                descend = true;
            }
        }
        if descend && cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                break 'walk;
            }
        }
    }
    for (row, toks) in syn.tokens.iter().enumerate() {
        syn.comment[row] = !toks.is_empty() && toks.iter().all(|t| matches!(t, Tok::Comment(_)));
    }
    Some(syn)
}

// ------------------------------------------------------------------ tokens

/// Files where a line's indentation is part of its meaning (Python blocks, YAML nesting).
fn indent_matters(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let name = lower.rsplit('/').next().unwrap_or(&lower);
    const EXT: &[&str] = &[
        ".py", ".pyi", ".pyx", ".yml", ".yaml", ".mk", ".sass", ".styl", ".pug", ".jade", ".haml",
        ".slim", ".coffee", ".nim", ".hs", ".elm", ".fs", ".fsx", ".gd", ".cabal",
    ];
    EXT.iter().any(|e| name.ends_with(e))
        || matches!(name, "makefile" | "gnumakefile" | "snakefile")
}

/// How much whitespace a file's syntax lets a formatter change.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Spacing {
    /// Code: any spacing outside string literals, as long as words stay apart.
    Code,
    /// Code where indentation is structure (Python, YAML): also keeps each statement's indent.
    Indent,
    /// Prose, markup, CSS, shell: only line breaks and indentation; spaces within a line count.
    Text,
}

fn spacing_of(path: &str) -> Spacing {
    if indent_matters(path) {
        return Spacing::Indent;
    }
    match lang_of(path) {
        Lang::Other | Lang::Shell => Spacing::Text,
        _ => Spacing::Code,
    }
}

/// A hunk side reduced to what a formatter cannot change, for "only formatting changed".
fn layout<'a>(lines: impl Iterator<Item = &'a str>, spacing: Spacing, rust: bool) -> String {
    let mut out = String::new();
    if spacing == Spacing::Text {
        for word in lines.flat_map(str::split_ascii_whitespace) {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(word);
        }
        return out;
    }
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let mut depth = 0usize;
    for line in lines {
        if line.trim().is_empty() {
            continue;
        }
        if spacing == Spacing::Indent && depth == 0 {
            // A statement's indentation says which block it is in: dedenting moves it out.
            out.push('\n');
            out.extend(line.chars().take_while(|c| *c == ' ' || *c == '\t'));
        }
        let mut gap = true; // a line break separates words too
        let mut quote: Option<char> = None;
        let mut prev = '\0';
        for c in line.chars() {
            if let Some(q) = quote {
                out.push(c); // spaces inside a string literal are its value
                if c == q && prev != '\\' {
                    quote = None;
                }
            } else if c.is_ascii_whitespace() {
                gap = true;
            } else {
                let last = out.chars().last().unwrap_or('\n');
                // `not x` is not `notx`, and `a - -b` is not `a--b`.
                if gap && ((word(last) && word(c)) || (last == c && "+-*/&|<>=:.".contains(c))) {
                    out.push(' ');
                }
                gap = false;
                out.push(c);
                match c {
                    '"' | '`' => quote = Some(c),
                    '\'' if !rust => quote = Some(c),
                    '#' if spacing == Spacing::Indent => quote = Some('\n'), // a comment: kept as is
                    '(' | '[' | '{' => depth += 1,
                    ')' | ']' | '}' => depth = depth.saturating_sub(1),
                    _ => {}
                }
            }
            prev = c;
        }
    }
    out
}

/// A line with its ASCII whitespace taken out. Other spaces (no-break, zero-width…) stay:
/// swapping one in or out is a change worth seeing, not formatting.
fn norm(s: &str) -> String {
    s.chars().filter(|c| !c.is_ascii_whitespace()).collect()
}

fn is_ident_start(c: char) -> bool {
    c.is_alphabetic() || c == '_'
}

/// String literals (double quotes; single quotes too outside Rust, where they are chars).
fn strings(lang: Lang, s: &str) -> (Vec<String>, String) {
    let mut lits = vec![];
    let mut rest = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        let quote = c == '"' || c == '`' || (c == '\'' && lang != Lang::Rust);
        if !quote {
            rest.push(c);
            continue;
        }
        let mut lit = String::new();
        while let Some(d) = chars.next() {
            if d == '\\' {
                if let Some(e) = chars.next() {
                    lit.push(d);
                    lit.push(e);
                }
            } else if d == c {
                break;
            } else {
                lit.push(d);
            }
        }
        lits.push(lit);
        rest.push_str("\"\"");
    }
    (lits, rest)
}

/// Identifiers and the line's shape with every identifier replaced by `I`.
fn tokens(s: &str) -> (Vec<&str>, String) {
    let mut ids = vec![];
    let mut skel = String::with_capacity(s.len());
    let mut iter = s.char_indices().peekable();
    while let Some((i, c)) = iter.next() {
        if is_ident_start(c) {
            let mut end = i + c.len_utf8();
            while let Some(&(j, d)) = iter.peek() {
                if d.is_alphanumeric() || d == '_' {
                    end = j + d.len_utf8();
                    iter.next();
                } else {
                    break;
                }
            }
            ids.push(&s[i..end]);
            skel.push('I');
        } else if !c.is_ascii_whitespace() {
            skel.push(c);
        }
    }
    (ids, skel)
}

/// A changed line as (string literals, identifiers, shape with identifiers as `I`).
fn line_parts(
    lang: Lang,
    syn: Option<&Syntax>,
    line_no: Option<u32>,
    text: &str,
) -> (Vec<String>, Vec<String>, String) {
    if let Some(toks) = syn
        .zip(line_no)
        .and_then(|(s, n)| s.tokens.get(n as usize - 1))
    {
        let (mut strs, mut ids, mut skel) = (vec![], vec![], String::new());
        for t in toks {
            match t {
                Tok::Ident(x) => {
                    ids.push(x.clone());
                    skel.push('I');
                }
                Tok::Str(x) => {
                    strs.push(x.clone());
                    skel.push_str("\"\"");
                }
                // Doc comments name things too (`[`crate::old_name`]`): compare their words.
                Tok::Comment(x) => {
                    let (i, k) = tokens(x);
                    ids.extend(i.into_iter().map(str::to_string));
                    skel.push_str(&k);
                }
                Tok::Other(x) => skel.extend(x.chars().filter(|c| !c.is_ascii_whitespace())),
            }
        }
        return (strs, ids, skel);
    }
    let (strs, rest) = strings(lang, text);
    let (ids, skel) = tokens(&rest);
    (strs, ids.into_iter().map(str::to_string).collect(), skel)
}

/// Keywords and logging macros: changing one is a change in meaning, not a rename.
const KEYWORDS: &[&str] = &[
    "as",
    "async",
    "await",
    "break",
    "const",
    "continue",
    "crate",
    "dyn",
    "else",
    "enum",
    "extern",
    "false",
    "fn",
    "for",
    "if",
    "impl",
    "in",
    "let",
    "loop",
    "match",
    "mod",
    "move",
    "mut",
    "pub",
    "ref",
    "return",
    "self",
    "Self",
    "static",
    "struct",
    "super",
    "trait",
    "true",
    "type",
    "unsafe",
    "use",
    "where",
    "while",
    "def",
    "class",
    "function",
    "var",
    "val",
    "public",
    "private",
    "protected",
    "internal",
    "final",
    "abstract",
    "override",
    "virtual",
    "new",
    "delete",
    "null",
    "nil",
    "None",
    "True",
    "False",
    "and",
    "or",
    "not",
    "is",
    "this",
    "import",
    "from",
    "export",
    "default",
    "throw",
    "throws",
    "try",
    "catch",
    "except",
    "finally",
    "yield",
    "lambda",
    "with",
    "go",
    "defer",
    "chan",
    "func",
    "interface",
    "package",
    "select",
    "case",
    "switch",
    "do",
    "goto",
    "sizeof",
    "typeof",
    "instanceof",
    "void",
    "int",
    "long",
    "short",
    "float",
    "double",
    "bool",
    "boolean",
    "char",
    "string",
    "str",
    "u8",
    "u16",
    "u32",
    "u64",
    "u128",
    "usize",
    "i8",
    "i16",
    "i32",
    "i64",
    "i128",
    "isize",
    "f32",
    "f64",
    "Some",
    "Ok",
    "Err",
    "info",
    "debug",
    "warn",
    "error",
    "trace",
    "log",
    "print",
    "println",
    "eprintln",
    "assert",
    "assert_eq",
    "assert_ne",
    "todo",
    "unimplemented",
    "unreachable",
    "panic",
    "min",
    "max",
    "pub_crate",
];

fn contains_word(text: &str, word: &str) -> bool {
    let bytes = text.as_bytes();
    let is_id = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut from = 0;
    while let Some(off) = text[from..].find(word) {
        let i = from + off;
        let j = i + word.len();
        if (i == 0 || !is_id(bytes[i - 1])) && (j >= bytes.len() || !is_id(bytes[j])) {
            return true;
        }
        from = i + 1;
    }
    false
}

// ------------------------------------------------------------------ classify

pub fn classify(inputs: &[Input], lookup: NameLookup) -> Vec<FileClass> {
    let mut out: Vec<FileClass> = inputs
        .iter()
        .map(|inp| FileClass {
            reasons: inp
                .diff
                .hunks
                .iter()
                .map(|h| vec![None; h.lines.len()])
                .collect(),
            ..Default::default()
        })
        .collect();
    let mut analyze = vec![false; inputs.len()];
    for (fi, inp) in inputs.iter().enumerate() {
        let path = inp.diff.path();
        out[fi].category = if inp.generated {
            Category::Generated
        } else if inp.diff.binary {
            Category::Core
        } else if is_test_path(path) {
            Category::Tests
        } else {
            analyze[fi] = true;
            Category::Core
        };
    }

    // Parse each file that has a grammar once, old and new.
    let syntax = parse_files(inputs, &analyze);

    // 1. Structure: inline tests, imports, blank lines.
    for (fi, inp) in inputs.iter().enumerate().filter(|(i, _)| analyze[*i]) {
        let lang = lang_of(inp.diff.path());
        let config = is_config(inp.diff.path());
        let side = |text: Option<&str>, syn: &Option<Syntax>| match syn {
            Some(s) => Some((s.decl.clone(), s.test.clone())),
            None => text.map(|t| structure(lang, t)),
        };
        let old_s = side(inp.old, &syntax[fi].0);
        let new_s = side(inp.new, &syntax[fi].1);
        for (hi, h) in inp.diff.hunks.iter().enumerate() {
            for (li, l) in h.lines.iter().enumerate() {
                let (s, n) = match l.kind {
                    LineKind::Context => continue,
                    LineKind::Removed => (&old_s, l.old_no),
                    LineKind::Added => (&new_s, l.new_no),
                };
                let at = |v: &Vec<bool>| {
                    n.and_then(|n| v.get(n as usize - 1).copied())
                        .unwrap_or(false)
                };
                let r = &mut out[fi].reasons[hi][li];
                if let Some((decl, test)) = s {
                    if at(test) {
                        *r = Some(Reason::Test);
                    } else if at(decl) && !config {
                        *r = Some(Reason::Import);
                    }
                }
                if r.is_none() && l.text.trim().is_empty() {
                    *r = Some(Reason::Blank);
                }
            }
            // 2. Hunks identical once whitespace is ignored: old side against new side, unchanged
            //    lines included, so lines that swapped places are not taken for formatting.
            let spacing = spacing_of(inp.diff.path());
            let rust = lang == Lang::Rust;
            let old = layout(
                h.lines
                    .iter()
                    .filter(|l| l.kind != LineKind::Added)
                    .map(|l| &*l.text),
                spacing,
                rust,
            );
            let new = layout(
                h.lines
                    .iter()
                    .filter(|l| l.kind != LineKind::Removed)
                    .map(|l| &*l.text),
                spacing,
                rust,
            );
            if old == new && h.lines.iter().any(|l| l.kind != LineKind::Context) {
                for (li, l) in h.lines.iter().enumerate() {
                    let r = &mut out[fi].reasons[hi][li];
                    if l.kind != LineKind::Context && r.is_none() {
                        *r = Some(Reason::Format);
                    }
                }
            }
        }
    }

    // 3. Moved blocks: runs of removed lines found among added lines elsewhere, and back.
    mark_moved(inputs, &analyze, &syntax, &mut out);

    // 4. Renames.
    mark_renames(inputs, &analyze, &syntax, &mut out, lookup);

    // 5. Re-exports, side-effect imports and comments, unless they moved or were renamed.
    for (fi, inp) in inputs.iter().enumerate().filter(|(i, _)| analyze[*i]) {
        let lang = lang_of(inp.diff.path());
        for (hi, h) in inp.diff.hunks.iter().enumerate() {
            for (li, l) in h.lines.iter().enumerate() {
                let r = &mut out[fi].reasons[hi][li];
                let syn = if l.kind == LineKind::Removed {
                    &syntax[fi].0
                } else {
                    &syntax[fi].1
                };
                let n = if l.kind == LineKind::Removed {
                    l.old_no
                } else {
                    l.new_no
                };
                let comment = match (syn, n) {
                    (Some(s), Some(n)) => s.comment.get(n as usize - 1).copied().unwrap_or(false),
                    _ => is_comment(lang, &l.text),
                };
                let wiring = match (syn, n) {
                    (Some(s), Some(n)) => s.wiring.get(n as usize - 1).copied().flatten(),
                    _ => wiring_line(lang, &l.text),
                };
                if l.kind != LineKind::Context && r.is_none() {
                    *r = if comment {
                        Some(Reason::Comment)
                    } else {
                        wiring
                    };
                }
            }
        }
    }

    // 6. File categories.
    for (fi, inp) in inputs.iter().enumerate().filter(|(i, _)| analyze[*i]) {
        let class = &mut out[fi];
        let changed: Vec<Option<Reason>> = inp
            .diff
            .hunks
            .iter()
            .zip(&class.reasons)
            .flat_map(|(h, rs)| {
                h.lines
                    .iter()
                    .zip(rs)
                    .filter(|(l, _)| l.kind != LineKind::Context)
                    .map(|(_, r)| *r)
            })
            .collect();
        if changed.is_empty() {
            class.category = Category::Mechanical;
            class.summary = if inp.diff.status == crate::diff_model::FileStatus::Renamed {
                "renamed without changes".into()
            } else {
                "no textual changes".into()
            };
            continue;
        }
        if changed.iter().any(Option::is_none) {
            continue;
        }
        let mut kinds: Vec<Reason> = vec![];
        for r in changed.iter().flatten().filter(|r| **r != Reason::Blank) {
            if !kinds.iter().any(|k| k.kind() == r.kind()) {
                kinds.push(*r);
            }
        }
        if kinds.is_empty() {
            continue;
        }
        // A file is hidden only where everything in it is: with comments, only at Focus.
        let focus = kinds.iter().any(|k| k.hidden_from() == Some(Level::Focus));
        if kinds.iter().all(|k| *k == Reason::Test) {
            class.category = Category::Tests;
            class.summary = "test code".into();
            continue;
        }
        // Test code with imports or moves: hidden only where tests are, but say what else changed.
        let tests = kinds.contains(&Reason::Test);
        if is_config(inp.diff.path())
            && kinds
                .iter()
                .any(|k| *k != Reason::Format && *k != Reason::Comment)
        {
            continue;
        }
        class.category = if focus {
            Category::Peripheral
        } else if tests {
            Category::Tests
        } else {
            Category::Mechanical
        };
        kinds.sort_by_key(|k| k.kind());
        class.summary = kinds
            .iter()
            .map(|k| match k {
                Reason::Test => "test code".to_string(),
                Reason::Import => "imports".to_string(),
                Reason::Reexport => "re-exports".to_string(),
                Reason::SideEffectImport => "side-effect imports".to_string(),
                Reason::Moved { .. } | Reason::MovedEdited { .. } => "moved code".to_string(),
                Reason::Rename => match class.renames.as_slice() {
                    [(a, b)] => format!("rename {a} → {b}"),
                    _ => "renames".to_string(),
                },
                Reason::Format => "formatting".to_string(),
                Reason::Comment => "comments".to_string(),
                Reason::Blank => String::new(),
            })
            .collect::<Vec<_>>()
            .join(", ");
    }

    // 7. Files to read last, if at all: only a file nothing else explains can be one.
    for (fi, inp) in inputs.iter().enumerate() {
        if out[fi].category == Category::Core && !inp.generated {
            if let Some(kind) = peripheral(inp.diff) {
                out[fi].category = Category::Peripheral;
                out[fi].summary = kind.into();
            }
        }
    }
    out
}

/// Docs, changelogs, translations, CI config and dependency version bumps: changes a reviewer
/// in a hurry reads last. Says which, or `None` for anything else.
fn peripheral(diff: &FileDiff) -> Option<&'static str> {
    let lower = diff.path().to_ascii_lowercase();
    let segs: Vec<&str> = lower.split('/').collect();
    let (dirs, name) = segs.split_at(segs.len() - 1);
    let name = name[0];
    let (stem, ext) = name.rsplit_once('.').unwrap_or((name, ""));
    let prose = matches!(ext, "" | "md" | "mdx" | "rst" | "adoc" | "txt");
    if (prose
        && matches!(
            stem,
            "changelog"
                | "changes"
                | "history"
                | "news"
                | "release-notes"
                | "release_notes"
                | "releasenotes"
                | "whatsnew"
        ))
        || dirs.contains(&".changeset")
    {
        return Some("changelog");
    }
    let data = matches!(
        ext,
        "json" | "yaml" | "yml" | "toml" | "properties" | "csv" | "ini"
    );
    if matches!(
        ext,
        "po" | "pot" | "xlf" | "xliff" | "arb" | "strings" | "stringsdict" | "ftl"
    ) || (data
        && dirs.iter().any(|d| {
            matches!(
                *d,
                "locales" | "locale" | "i18n" | "l10n" | "translations" | "lang" | "langs"
            )
        }))
    {
        return Some("translations");
    }
    const CI_DIRS: &[&str] = &[
        ".github/workflows/",
        ".github/actions/",
        ".gitlab/",
        ".circleci/",
        ".buildkite/",
        ".woodpecker/",
        ".azure-pipelines/",
    ];
    const CI_FILES: &[&str] = &[
        ".gitlab-ci.yml",
        ".travis.yml",
        "azure-pipelines.yml",
        "bitbucket-pipelines.yml",
        "jenkinsfile",
        ".drone.yml",
        "appveyor.yml",
        ".woodpecker.yml",
        "cloudbuild.yaml",
        "cloudbuild.yml",
        "dependabot.yml",
        "renovate.json",
        ".pre-commit-config.yaml",
    ];
    if CI_DIRS.iter().any(|d| lower.starts_with(d)) || CI_FILES.contains(&name) {
        return Some("CI config");
    }
    const MANIFESTS: &[&str] = &[
        "cargo.toml",
        "package.json",
        "pyproject.toml",
        "go.mod",
        "gemfile",
        "composer.json",
        "pom.xml",
        "build.gradle",
        "build.gradle.kts",
        "libs.versions.toml",
        "pipfile",
        "deno.json",
        "pubspec.yaml",
        "mix.exs",
        "package.swift",
        "rust-toolchain",
        "rust-toolchain.toml",
        ".tool-versions",
        ".nvmrc",
        ".python-version",
    ];
    let manifest = MANIFESTS.contains(&name)
        || ext == "csproj"
        || ((stem.starts_with("requirements") || stem.starts_with("constraints")) && ext == "txt");
    if manifest && only_versions(diff) {
        return Some("version bump");
    }
    if is_docs(&lower)
        || stem == "readme"
        || dirs
            .iter()
            .any(|d| matches!(*d, "docs" | "doc" | "documentation"))
    {
        return Some("docs");
    }
    None
}

/// Whether every changed line pairs with one that differs from it only in version numbers.
fn only_versions(diff: &FileDiff) -> bool {
    let mut any = false;
    for h in &diff.hunks {
        let rem: Vec<&str> = h
            .lines
            .iter()
            .filter(|l| l.kind == LineKind::Removed)
            .map(|l| &*l.text)
            .collect();
        let add: Vec<&str> = h
            .lines
            .iter()
            .filter(|l| l.kind == LineKind::Added)
            .map(|l| &*l.text)
            .collect();
        if rem.len() != add.len()
            || !rem
                .iter()
                .zip(&add)
                .all(|(a, b)| unversioned(a) == unversioned(b))
        {
            return false;
        }
        any |= !rem.is_empty();
    }
    any
}

/// A line with each version number (`1.2.3`, `v0.4.0-rc.1`, `^2`) replaced by `V`. Digits
/// inside a name (`base64`, `h2`) stay.
fn unversioned(s: &str) -> String {
    let chars: Vec<char> = s.trim().chars().collect();
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let before = |k: usize| if i >= k { Some(chars[i - k]) } else { None };
        let starts = c.is_ascii_digit()
            && (!before(1).is_some_and(word)
                || (before(1) == Some('v') && !before(2).is_some_and(word)));
        if starts {
            if before(1) == Some('v') {
                out.pop();
            }
            while i < chars.len()
                && (chars[i].is_ascii_alphanumeric() || matches!(chars[i], '.' | '-' | '+'))
            {
                i += 1;
            }
            out.push('V');
        } else {
            out.push(c);
            i += 1;
        }
    }
    out
}

/// A run of consecutive removed (or added) lines in one hunk.
struct Run {
    file: usize,
    hunk: usize,
    /// Indexes into the hunk's lines.
    lines: Vec<usize>,
    norms: Vec<String>,
}

fn runs_of(inputs: &[Input], kind: LineKind) -> Vec<Run> {
    let mut runs = vec![];
    for (fi, inp) in inputs.iter().enumerate() {
        // Generated and test files can be the other side of a move, but never config.
        if inp.diff.binary
            || inp.generated
            || is_config(inp.diff.path())
            || inp.diff.line_count() > 50_000
        {
            continue;
        }
        for (hi, h) in inp.diff.hunks.iter().enumerate() {
            let mut cur: Option<Run> = None;
            for (li, l) in h.lines.iter().enumerate() {
                if l.kind == kind {
                    let r = cur.get_or_insert_with(|| Run {
                        file: fi,
                        hunk: hi,
                        lines: vec![],
                        norms: vec![],
                    });
                    r.lines.push(li);
                    r.norms.push(norm(&l.text));
                } else if let Some(r) = cur.take() {
                    runs.push(r);
                }
            }
            runs.extend(cur);
        }
    }
    runs
}

/// Blocks moved with edits are joined across gaps of at most this many lines on each side.
const MAX_MOVE_GAP: usize = 12;

/// A block of lines found in both runs: `a[a_at..a_at + len]` == `b[b_at..b_at + len]`.
struct Match {
    a: usize,
    a_at: usize,
    b: usize,
    b_at: usize,
    len: usize,
}

/// Blocks of `mine` (at least 3 lines, 40 characters) found in `other`, longest first at each
/// step, among those `accept(mine run, at, other run, at, len)` allows.
fn find_blocks(
    mine: &[Run],
    other: &[Run],
    take: impl Fn(&Run) -> bool,
    accept: impl Fn(&Run, usize, &Run, usize, usize) -> bool,
) -> Vec<Match> {
    let mut index: HashMap<&str, Vec<(usize, usize)>> = HashMap::new();
    for (ri, r) in other.iter().enumerate() {
        for (j, n) in r.norms.iter().enumerate() {
            if n.len() >= 4 {
                let v = index.entry(n.as_str()).or_default();
                if v.len() < 64 {
                    v.push((ri, j));
                }
            }
        }
    }
    let mut found = vec![];
    for (ai, run) in mine.iter().enumerate().filter(|(_, r)| take(r)) {
        let mut i = 0;
        while i < run.norms.len() {
            let mut best: Option<(usize, usize, usize)> = None; // (len, other run, at)
            for &(ri, j) in index.get(run.norms[i].as_str()).into_iter().flatten() {
                let o = &other[ri];
                let mut len = 0;
                while i + len < run.norms.len()
                    && j + len < o.norms.len()
                    && run.norms[i + len] == o.norms[j + len]
                {
                    len += 1;
                }
                if best.is_none_or(|b| len > b.0) && (len < 3 || accept(run, i, o, j, len)) {
                    best = Some((len, ri, j));
                }
            }
            match best {
                Some((len, ri, j))
                    if len >= 3
                        && run.norms[i..i + len].iter().map(String::len).sum::<usize>() >= 40 =>
                {
                    found.push(Match {
                        a: ai,
                        a_at: i,
                        b: ri,
                        b_at: j,
                        len,
                    });
                    i += len;
                }
                _ => i += 1,
            }
        }
    }
    found
}

fn mark_moved(
    inputs: &[Input],
    analyze: &[bool],
    syntax: &[(Option<Syntax>, Option<Syntax>)],
    out: &mut [FileClass],
) {
    let removed = runs_of(inputs, LineKind::Removed);
    let added = runs_of(inputs, LineKind::Added);
    // Within one file, only whole declarations count as moved: a reordered statement, or a
    // piece of a rewritten function that happens to match, changes what the code does.
    let whole = |run: &Run, at: usize, len: usize, old: bool| {
        let Some(syn) = (if old {
            syntax[run.file].0.as_ref()
        } else {
            syntax[run.file].1.as_ref()
        }) else {
            return false;
        };
        let h = &inputs[run.file].diff.hunks[run.hunk];
        let no = |k: usize| {
            let l = &h.lines[run.lines[k]];
            if old { l.old_no } else { l.new_no }
        };
        match (no(at), no(at + len - 1)) {
            (Some(a), Some(b)) => syn.whole_items(a as usize - 1, b as usize - 1),
            _ => false,
        }
    };
    let accept = |a_old: bool| {
        move |a: &Run, a_at: usize, b: &Run, b_at: usize, len: usize| {
            a.file != b.file || (whole(a, a_at, len, a_old) && whole(b, b_at, len, !a_old))
        }
    };
    let free = |out: &[FileClass], r: &Run, at: usize| {
        let reason = out[r.file].reasons[r.hunk][r.lines[at]];
        reason.is_none() || reason == Some(Reason::Blank)
    };
    let set = |out: &mut [FileClass], r: &Run, at: usize, reason: Reason| {
        if analyze[r.file] && free(out, r, at) {
            out[r.file].reasons[r.hunk][r.lines[at]] = Some(reason);
        }
    };

    // Removed blocks and where they went: both sides are moved code.
    let pairs = find_blocks(&removed, &added, |_| true, accept(true));
    for m in &pairs {
        let (src, dst) = (&removed[m.a], &added[m.b]);
        for k in 0..m.len {
            set(
                out,
                src,
                m.a_at + k,
                Reason::Moved {
                    file: dst.file as u32,
                },
            );
            set(
                out,
                dst,
                m.b_at + k,
                Reason::Moved {
                    file: src.file as u32,
                },
            );
        }
    }
    // Added blocks whose source was already claimed (code copied to several places).
    for m in find_blocks(&added, &removed, |r| analyze[r.file], accept(false)) {
        let (dst, src) = (&added[m.a], &removed[m.b]);
        for k in 0..m.len {
            set(
                out,
                dst,
                m.a_at + k,
                Reason::Moved {
                    file: src.file as u32,
                },
            );
        }
    }

    // Blocks that moved together with a few lines between them on either side: the lines
    // between were edited (or dropped, or added) in the move. Fold the source as one block and
    // show the edit where the code went.
    let mut by_runs: HashMap<(usize, usize), Vec<&Match>> = HashMap::new();
    for m in &pairs {
        by_runs.entry((m.a, m.b)).or_default().push(m);
    }
    for ((a, b), mut ms) in by_runs {
        let (src, dst) = (&removed[a], &added[b]);
        if !analyze[src.file] || !analyze[dst.file] {
            continue;
        }
        ms.sort_by_key(|m| m.a_at);
        for w in ms.windows(2) {
            let (p, q) = (w[0], w[1]);
            let (mut s0, mut s1) = (p.a_at + p.len, q.a_at);
            let (mut d0, mut d1) = (p.b_at + p.len, q.b_at);
            if s1 < s0
                || d1 < d0
                || s1 - s0 > MAX_MOVE_GAP
                || d1 - d0 > MAX_MOVE_GAP
                || (s1 == s0 && d1 == d0)
            {
                continue;
            }
            if !(s0..s1).all(|k| free(out, src, k)) || !(d0..d1).all(|k| free(out, dst, k)) {
                continue;
            }
            // Lines too short to start a block (`}`, blank) that are the same on both sides moved too.
            while s0 < s1 && d0 < d1 && src.norms[s0] == dst.norms[d0] {
                out[src.file].reasons[src.hunk][src.lines[s0]] = Some(Reason::Moved {
                    file: dst.file as u32,
                });
                out[dst.file].reasons[dst.hunk][dst.lines[d0]] = Some(Reason::Moved {
                    file: src.file as u32,
                });
                (s0, d0) = (s0 + 1, d0 + 1);
            }
            while s0 < s1 && d0 < d1 && src.norms[s1 - 1] == dst.norms[d1 - 1] {
                out[src.file].reasons[src.hunk][src.lines[s1 - 1]] = Some(Reason::Moved {
                    file: dst.file as u32,
                });
                out[dst.file].reasons[dst.hunk][dst.lines[d1 - 1]] = Some(Reason::Moved {
                    file: src.file as u32,
                });
                (s1, d1) = (s1 - 1, d1 - 1);
            }
            for k in s0..s1 {
                out[src.file].reasons[src.hunk][src.lines[k]] = Some(Reason::MovedEdited {
                    file: dst.file as u32,
                });
            }
            if s1 > s0
                && src.lines[s0..s1].iter().any(|&li| {
                    !inputs[src.file].diff.hunks[src.hunk].lines[li]
                        .text
                        .trim()
                        .is_empty()
                })
            {
                out[dst.file].moved_edits.push(MovedEdit {
                    hunk: dst.hunk,
                    before: dst.lines[d0.min(dst.lines.len() - 1)],
                    from_file: src.file,
                    from_hunk: src.hunk,
                    lines: src.lines[s0]..src.lines[s1 - 1] + 1,
                    became: if d1 > d0 {
                        dst.lines[d0]..dst.lines[d1 - 1] + 1
                    } else {
                        0..0
                    },
                });
            }
        }
    }
    for c in out.iter_mut() {
        c.moved_edits.sort_by_key(|e| (e.hunk, e.before));
    }
}

/// The most distinct name swaps one change may make and still count as renames.
const MAX_RENAMES: usize = 16;

fn mark_renames(
    inputs: &[Input],
    analyze: &[bool],
    syntax: &[(Option<Syntax>, Option<Syntax>)],
    out: &mut [FileClass],
    lookup: NameLookup,
) {
    // Pair removed and added lines hunk by hunk; keep hunks whose lines differ only in identifiers.
    let mut hunk_subs: HashMap<(usize, usize), Vec<(String, String)>> = HashMap::new();
    let mut seen: HashMap<(String, String), usize> = HashMap::new();
    for (fi, inp) in inputs.iter().enumerate().filter(|(i, _)| analyze[*i]) {
        let lang = lang_of(inp.diff.path());
        // Words swapped in prose (docs, translations) are edits, not renames.
        if is_config(inp.diff.path()) || lang == Lang::Other {
            continue;
        }
        for (hi, h) in inp.diff.hunks.iter().enumerate() {
            let rem: Vec<&DiffLine> = h
                .lines
                .iter()
                .filter(|l| l.kind == LineKind::Removed)
                .collect();
            let add: Vec<&DiffLine> = h
                .lines
                .iter()
                .filter(|l| l.kind == LineKind::Added)
                .collect();
            if rem.is_empty() || rem.len() != add.len() {
                continue;
            }
            let mut map: Vec<(String, String)> = vec![];
            let ok = rem.iter().zip(&add).all(|(a, b)| {
                let (sa, ia, ka) = line_parts(lang, syntax[fi].0.as_ref(), a.old_no, &a.text);
                let (sb, ib, kb) = line_parts(lang, syntax[fi].1.as_ref(), b.new_no, &b.text);
                if sa != sb || ka != kb || ia.len() != ib.len() {
                    return false;
                }
                for (x, y) in ia.iter().zip(&ib).filter(|(x, y)| x != y) {
                    if KEYWORDS.contains(&x.as_str()) || KEYWORDS.contains(&y.as_str()) {
                        return false;
                    }
                    match map.iter().find(|(o, _)| o == x) {
                        Some((_, n)) if n != y => return false,
                        Some(_) => {}
                        None => map.push((x.clone(), y.clone())),
                    }
                }
                true
            });
            if ok && !map.is_empty() {
                for p in &map {
                    *seen.entry(p.clone()).or_default() += 1;
                }
                hunk_subs.insert((fi, hi), map);
            }
        }
    }
    // A substitution must recur, and look like a real rename: the old name is gone from the
    // head tree, and the new one appears only in files this change touches, and in none of
    // them before it.
    let candidates: Vec<(String, String)> = seen
        .into_iter()
        .filter(|(_, n)| *n >= 2)
        .map(|(p, _)| p)
        .collect();
    // Dozens of different swaps are a rewrite, not a rename someone can skip.
    if candidates.is_empty() || candidates.len() > MAX_RENAMES {
        return;
    }
    let mut names: Vec<String> = candidates
        .iter()
        .flat_map(|(a, b)| [a.clone(), b.clone()])
        .collect();
    names.sort();
    names.dedup();
    let found = lookup(&names);
    let touched: HashSet<&str> = inputs.iter().map(|i| i.diff.new_path.as_str()).collect();
    let mut in_head: HashSet<&str> = HashSet::new();
    let mut outside: HashSet<&str> = HashSet::new();
    for (path, name) in &found {
        in_head.insert(name.as_str());
        if !touched.contains(path.as_str()) {
            outside.insert(name.as_str());
        }
    }
    let real: HashSet<(String, String)> = candidates
        .into_iter()
        .filter(|(a, b)| {
            !in_head.contains(a.as_str())
                && !outside.contains(b.as_str())
                && !inputs
                    .iter()
                    .any(|i| i.old.is_some_and(|t| contains_word(t, b)))
        })
        .collect();
    for ((fi, hi), subs) in hunk_subs {
        if subs.iter().all(|p| real.contains(p)) {
            for (li, l) in inputs[fi].diff.hunks[hi].lines.iter().enumerate() {
                let r = &mut out[fi].reasons[hi][li];
                if l.kind != LineKind::Context && (r.is_none() || *r == Some(Reason::Blank)) {
                    *r = Some(Reason::Rename);
                }
            }
            for p in subs {
                if !out[fi].renames.contains(&p) {
                    out[fi].renames.push(p);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff_model::parse;

    fn run(patch: &str, files: &[(&str, &str)], lookup: NameLookup) -> Vec<FileClass> {
        let diffs = parse(patch);
        let inputs: Vec<Input> = diffs
            .iter()
            .map(|d| {
                let old = files
                    .iter()
                    .find(|(p, _)| *p == format!("a/{}", d.old_path))
                    .map(|(_, t)| *t);
                let new = files
                    .iter()
                    .find(|(p, _)| *p == format!("b/{}", d.new_path))
                    .map(|(_, t)| *t);
                Input {
                    diff: d,
                    old,
                    new,
                    generated: false,
                }
            })
            .collect();
        classify(&inputs, lookup)
    }

    fn none(_: &[String]) -> Vec<(String, String)> {
        vec![]
    }

    /// Classifies one file changed from `old` to `new`, diffed by git.
    fn change(path: &str, old: &str, new: &str) -> FileClass {
        let dir = tempfile::tempdir().unwrap();
        for (side, text) in [("a", old), ("b", new)] {
            let f = dir.path().join(side).join(path);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, text).unwrap();
        }
        let out = std::process::Command::new("git")
            .args([
                "diff",
                "--no-index",
                "--no-prefix",
                "--",
                &format!("a/{path}"),
                &format!("b/{path}"),
            ])
            .current_dir(dir.path())
            .output()
            .unwrap();
        let patch = String::from_utf8(out.stdout).unwrap();
        let (a, b) = (format!("a/{path}"), format!("b/{path}"));
        run(&patch, &[(&a, old), (&b, new)], &none).remove(0)
    }

    fn has(c: &FileClass, f: impl Fn(Reason) -> bool) -> bool {
        c.reasons.iter().flatten().flatten().any(|r| f(*r))
    }

    #[test]
    fn unicode_spaces_are_not_formatting() {
        let c = change(
            "src/a.py",
            "total = add(first,\u{a0}second)\n",
            "total = add(first, second)\n",
        );
        assert_eq!(
            c.category,
            Category::Core,
            "a no-break space swapped out is a real change"
        );
        let c = change(
            "src/a.py",
            "total = add(first,  second)\n",
            "total = add(first, second)\n",
        );
        assert_eq!(c.category, Category::Mechanical);
    }

    #[test]
    fn formatting_keeps_meaningful_spaces() {
        let core = |path: &str, old: &str, new: &str| {
            assert_eq!(
                change(path, old, new).category,
                Category::Core,
                "{path}: {old:?} → {new:?}"
            )
        };
        let mech = |path: &str, old: &str, new: &str| {
            assert_eq!(
                change(path, old, new).category,
                Category::Mechanical,
                "{path}: {old:?} → {new:?}"
            )
        };
        core(
            "src/a.ts",
            "greet(\"Hello world\")\n",
            "greet(\"Helloworld\")\n",
        );
        core(
            "src/a.py",
            "if not ready:\n    go()\n",
            "if notready:\n    go()\n",
        );
        core("src/a.ts", "x = a - -b\n", "x = a--b\n");
        core(
            "web/a.css",
            ".menu .item { color: red; }\n",
            ".menu.item { color: red; }\n",
        );
        core(
            "web/a.css",
            "a { width: calc(1px + 2px); }\n",
            "a { width: calc(1px+2px); }\n",
        );
        mech("src/a.ts", "const x = f(a,b)\n", "const x = f(a, b)\n");
        mech(
            "src/a.rs",
            "fn f<'a>(x: &'a str) -> &'a str { x }\n",
            "fn f<'a>(x: &'a str) -> &'a str {\n    x\n}\n",
        );
        mech(
            "docs/a.md",
            "One long sentence that a formatter\nwraps differently.\n",
            "One long sentence that a\nformatter wraps differently.\n",
        );
    }

    #[test]
    fn python_indentation_is_not_formatting() {
        let c = change(
            "src/a.py",
            "if ready:\n    start()\n    notify()\n",
            "if ready:\n    start()\nnotify()\n",
        );
        assert_eq!(
            c.category,
            Category::Core,
            "a dedent moves notify() out of the if"
        );
        let c = change(
            "src/a.py",
            "total = add(first, second)\n",
            "total = add(\n    first,\n    second\n)\n",
        );
        assert_eq!(
            c.category,
            Category::Mechanical,
            "re-wrapping inside brackets is formatting"
        );
        let c = change(
            "ci.yml",
            "jobs:\n  test:\n    runs-on: linux\n",
            "jobs:\n  test:\n  runs-on: linux\n",
        );
        assert_ne!(c.category, Category::Mechanical, "YAML nesting changed");
    }

    #[test]
    fn peripheral_files_say_what_they_are() {
        let kind = |path: &str, old: &str, new: &str| {
            let c = change(path, old, new);
            if c.category == Category::Peripheral {
                Some(c.summary)
            } else {
                None
            }
        };
        assert_eq!(
            kind("docs/setup.md", "Run it.\n", "Run it twice.\n").as_deref(),
            Some("docs")
        );
        assert_eq!(
            kind("CHANGELOG.md", "# Changes\n", "# Changes\n\n- Faster.\n").as_deref(),
            Some("changelog")
        );
        assert_eq!(
            kind(
                "locales/de.json",
                "{\"hi\": \"Hallo\"}\n",
                "{\"hi\": \"Servus\"}\n"
            )
            .as_deref(),
            Some("translations")
        );
        assert_eq!(
            kind(
                ".github/workflows/ci.yml",
                "runs-on: ubuntu-22.04\n",
                "runs-on: ubuntu-24.04\n"
            )
            .as_deref(),
            Some("CI config")
        );
        assert_eq!(
            kind(
                "Cargo.toml",
                "serde = \"1.0.100\"\ntokio = { version = \"1.40\", features = [\"rt\"] }\n",
                "serde = \"1.0.200\"\ntokio = { version = \"1.41\", features = [\"rt\"] }\n"
            )
            .as_deref(),
            Some("version bump")
        );
        assert_eq!(
            kind(
                "go.mod",
                "require golang.org/x/net v0.30.0\n",
                "require golang.org/x/net v0.31.0\n"
            )
            .as_deref(),
            Some("version bump")
        );
        // A new dependency, a changed feature list, or code under a translations folder is core.
        assert_eq!(
            kind(
                "Cargo.toml",
                "serde = \"1.0\"\n",
                "serde = \"1.0\"\nrand = \"0.8\"\n"
            ),
            None
        );
        assert_eq!(
            kind(
                "Cargo.toml",
                "tokio = { version = \"1.40\", features = [\"rt\"] }\n",
                "tokio = { version = \"1.41\", features = [\"full\"] }\n"
            ),
            None
        );
        assert_eq!(
            kind(
                "src/i18n/load.ts",
                "export const x = 1\n",
                "export const x = 2\n"
            ),
            None
        );
        assert_eq!(
            unversioned("base64 = \"0.21.7\""),
            unversioned("base64 = \"0.22.1\"")
        );
        assert_ne!(
            unversioned("base64 = \"0.21\""),
            unversioned("base32 = \"0.21\""),
            "digits in names stay"
        );
    }

    #[test]
    fn test_code_with_imports_waits_for_the_tests_level() {
        let old = "use std::fmt;\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn one() {}\n}\n";
        let new = "use std::fmt::{self, Display};\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn one() {}\n    #[test]\n    fn two() {}\n}\n";
        assert_eq!(change("src/a.rs", old, new).category, Category::Tests);
    }

    #[test]
    fn reexports_are_like_imports_and_side_effect_imports_wait_for_max() {
        let old =
            "mod shapes;\nuse shapes::Circle;\n\npub fn area() -> f64 { Circle::UNIT.area() }\n";
        let c = change(
            "src/lib.rs",
            old,
            &old.replace(
                "use shapes::Circle;",
                "use shapes::Circle;\npub use shapes::Square;",
            ),
        );
        assert_eq!(
            (c.category, c.summary.as_str()),
            (Category::Mechanical, "re-exports")
        );
        let c = change(
            "src/lib.rs",
            old,
            &old.replace("mod shapes;", "pub mod shapes;"),
        );
        assert_eq!(
            (c.category, c.summary.as_str()),
            (Category::Mechanical, "imports, re-exports")
        );
        let c = change(
            "src/lib.rs",
            old,
            &old.replace(
                "mod shapes;",
                "mod shapes;\npub mod lines {\n    pub fn len() -> u32 { 1 }\n}",
            ),
        );
        assert_eq!(
            c.category,
            Category::Core,
            "a module written in place is code"
        );
        let c = change(
            "src/lib.rs",
            old,
            &old.replace(
                "use shapes::Circle;",
                "use shapes::Circle;\npub(crate) use shapes::Square;",
            ),
        );
        assert_eq!(c.category, Category::Mechanical);
        let ts = "import { a } from './a'\n\nexport const x = a\n";
        let c = change(
            "src/index.ts",
            ts,
            &format!("{ts}export {{ b }} from './b'\n"),
        );
        assert_eq!(
            (c.category, c.summary.as_str()),
            (Category::Mechanical, "re-exports")
        );
        let c = change(
            "src/index.ts",
            ts,
            &format!("{ts}export * from './b'\nexport type {{\n  C,\n  D,\n}} from './c'\n"),
        );
        assert_eq!(
            c.category,
            Category::Mechanical,
            "every form, over several lines too: {:?}",
            c.reasons
        );
        let c = change(
            "src/index.ts",
            ts,
            &format!("{ts}const y = 1\nexport {{ y }}\n"),
        );
        assert_eq!(
            c.category,
            Category::Core,
            "exporting its own names is code"
        );

        for path in ["src/x.ts", "src/X.vue"] {
            let c = change(path, ts, &format!("import './styles.css'\n{ts}"));
            assert_eq!(
                (c.category, c.summary.as_str()),
                (Category::Peripheral, "side-effect imports"),
                "{path}: it runs a module"
            );
            let c = change(path, ts, &format!("import {{ b }} from './b'\n{ts}"));
            assert_eq!(c.category, Category::Mechanical, "{path}");
        }
        assert_eq!(
            change("src/X.vue", ts, &format!("{ts}export {{ b }} from './b'\n")).category,
            Category::Mechanical
        );
    }

    #[test]
    fn reexports_fold_with_imports() {
        let old = "pub fn one() -> u32 {\n    1\n}\n";
        let c = change(
            "src/lib.rs",
            old,
            "use std::fmt;\npub use crate::a::A;\npub use crate::b::B;\npub mod c;\n\npub fn one() -> u32 {\n    2\n}\n",
        );
        assert_eq!(c.category, Category::Core);
        let folds = |level: Level| {
            c.reasons[0]
                .iter()
                .filter(|r| r.and_then(Reason::hidden_from).is_some_and(|l| l <= level))
                .count()
        };
        assert_eq!(
            (folds(Level::Generated), folds(Level::Mechanical)),
            (0, 4),
            "{:?}",
            c.reasons
        );
    }

    #[test]
    fn moves_within_a_file_must_be_whole_declarations() {
        // Statements moved below a lock: same lines, different behaviour.
        let setup = "    open_connection_to_the_database()\n    load_every_configuration_file()\n    start_background_workers_now()\n";
        let rest = "    acquire_the_global_lock()\n    check_the_global_state()\n    write_the_audit_record()\n    release_the_global_lock()\n";
        let c = change(
            "src/run.py",
            &format!("def run():\n{setup}{rest}"),
            &format!("def run():\n{rest}{setup}"),
        );
        assert_eq!(c.category, Category::Core);
        assert!(
            !has(&c, |r| matches!(r, Reason::Moved { .. })),
            "{:?}",
            c.reasons
        );

        // Functions reordered: nothing changed but the order.
        let alpha = "fn alpha_function() -> u32 {\n    let value = compute_alpha_value();\n    value + 1\n}\n";
        let beta = "fn beta_function() -> u32 {\n    let value = compute_beta_value();\n    let other = compute_other_value();\n    value + other\n}\n";
        let c = change(
            "src/f.rs",
            &format!("{alpha}\n{beta}"),
            &format!("{beta}\n{alpha}"),
        );
        assert!(
            has(&c, |r| matches!(r, Reason::Moved { .. })),
            "{:?}",
            c.reasons
        );
        assert_eq!(c.category, Category::Mechanical);
    }

    #[test]
    fn test_paths() {
        for p in [
            "tests/a.rs",
            "crates/x/tests/y.rs",
            "src/foo/tests.rs",
            "test/e2e-utils/src/h.rs",
            "test/fixtures/css/expected.md",
            "pkg/a_test.go",
            "app/test_views.py",
            "web/a.test.ts",
            "src/__tests__/a.js",
            "src/test/java/FooTest.java",
            "conftest.py",
        ] {
            assert!(is_test_path(p), "{p}");
        }
        for p in [
            "packages/protocol/spec/mixins.yml",
            "internal/spec/spec.go",
            "src/main.rs",
            "src/testament.rs",
            "src/contest/a.rs",
            ".claude/skills/write-tests/SKILL.md",
            "src/latest.rs",
            ".github/workflows/schedule_tests.yml",
            "ci/coverage_tests.yaml",
        ] {
            assert!(!is_test_path(p), "{p}");
        }
    }

    #[test]
    fn imports_only_is_mechanical() {
        let old = "use a::{B, C};\nuse x::Y;\n\nfn f() {}\n";
        let new = "use a::B;\nuse x::{Y, Z};\nuse q::{\n    R,\n};\n\nfn f() {}\n";
        let patch = "diff --git a/src/f.rs b/src/f.rs\n--- a/src/f.rs\n+++ b/src/f.rs\n@@ -1,3 +1,6 @@\n-use a::{B, C};\n-use x::Y;\n+use a::B;\n+use x::{Y, Z};\n+use q::{\n+    R,\n+};\n \n";
        let c = run(patch, &[("a/src/f.rs", old), ("b/src/f.rs", new)], &none);
        assert_eq!(c[0].category, Category::Mechanical);
        assert_eq!(c[0].summary, "imports");
    }

    #[test]
    fn inline_tests_and_real_changes() {
        let old = "fn f() -> u32 { 1 }\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn t() { assert_eq!(super::f(), 1); }\n}\n";
        let new = "fn f() -> u32 { 2 }\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn t() { assert_eq!(super::f(), 2); }\n}\n";
        let patch = "diff --git a/src/f.rs b/src/f.rs\n--- a/src/f.rs\n+++ b/src/f.rs\n@@ -1,6 +1,6 @@\n-fn f() -> u32 { 1 }\n+fn f() -> u32 { 2 }\n \n #[cfg(test)]\n mod tests {\n     #[test]\n-    fn t() { assert_eq!(super::f(), 1); }\n+    fn t() { assert_eq!(super::f(), 2); }\n";
        let c = run(patch, &[("a/src/f.rs", old), ("b/src/f.rs", new)], &none);
        assert_eq!(c[0].category, Category::Core);
        assert_eq!(c[0].reasons[0][0], None);
        assert_eq!(c[0].reasons[0][6], Some(Reason::Test));
        assert_eq!(c[0].reasons[0][7], Some(Reason::Test));
    }

    #[test]
    fn rust_structure_from_the_parse_tree() {
        let src = r##"use a::{
    B,
    C,
};
pub(crate) mod inner;
mod body { fn x() {} }

fn real() {
    let s = r#"}"#;
    let c = '}';
}

#[test]
fn free_standing_test() {}

#[cfg(test)]
// helpers below
mod tests {
    #[tokio::test]
    async fn t() { let s = "}"; }
}
fn after() {}
"##;
        let all = vec![true; src.lines().count() + 1];
        let syn = read_syntax(
            &mut parser_for(Grammar::Rust).unwrap(),
            Grammar::Rust,
            src,
            &all,
        )
        .unwrap();
        let rows = |v: &Vec<bool>| {
            v.iter()
                .enumerate()
                .filter(|(_, b)| **b)
                .map(|(i, _)| i)
                .collect::<Vec<_>>()
        };
        assert_eq!(rows(&syn.decl), [0, 1, 2, 3, 4]);
        assert_eq!(rows(&syn.test), [12, 13, 15, 16, 17, 18, 19, 20]);
        assert_eq!(rows(&syn.comment), [16]);
        assert_eq!(
            syn.tokens[8],
            [
                Tok::Other("let".into()),
                Tok::Ident("s".into()),
                Tok::Other("=".into()),
                Tok::Str("r#\"}\"#".into()),
                Tok::Other(";".into())
            ]
        );
        let whole = read_syntax(
            &mut parser_for(Grammar::Rust).unwrap(),
            Grammar::Rust,
            "#![cfg(test)]\nfn a() {}\n",
            &[false, true, false],
        )
        .unwrap();
        assert!(whole.test.iter().all(|b| *b));
    }

    fn rows(v: &[bool]) -> Vec<usize> {
        v.iter()
            .enumerate()
            .filter(|(_, b)| **b)
            .map(|(i, _)| i)
            .collect()
    }

    fn read_all(g: Grammar, src: &str) -> Syntax {
        let all = vec![true; src.split('\n').count()];
        read_syntax(&mut parser_for(g).unwrap(), g, src, &all).unwrap()
    }

    #[test]
    fn python_structure_from_the_parse_tree() {
        let src = r##""""Module docstring."""
from a import (
    b,
    c,
)
import os

def f(x):
    """Docstring of f."""
    s = "# not a comment"
    return old_name(x)  # trailing
# full comment
"##;
        let syn = read_all(Grammar::Python, src);
        assert_eq!(rows(&syn.decl), [1, 2, 3, 4, 5]);
        assert_eq!(rows(&syn.comment), [0, 8, 11]);
        assert_eq!(
            syn.tokens[9],
            [
                Tok::Ident("s".into()),
                Tok::Other("=".into()),
                Tok::Str("\"# not a comment\"".into())
            ]
        );
    }

    #[test]
    fn typescript_structure_from_the_parse_tree() {
        let src = "import {\n  a,\n} from './a';\nimport b = require('b');\nexport { c } from './c';\nexport const d = 1;\nconst e = require('e');\n// comment\nconst s = `x ${y} // not comment`;\n";
        let syn = read_all(Grammar::TypeScript, src);
        assert_eq!(rows(&syn.decl), [0, 1, 2, 3, 6]);
        assert_eq!(rows(&syn.comment), [7]);
        assert_eq!(
            syn.tokens[8],
            [
                Tok::Other("const".into()),
                Tok::Ident("s".into()),
                Tok::Other("=".into()),
                Tok::Str("`x ${y} // not comment`".into()),
                Tok::Other(";".into())
            ]
        );
        let jsx = read_all(
            Grammar::Tsx,
            "import React from 'react';\nexport const A = () => <div className=\"a\">Hello {name}</div>;\n",
        );
        assert_eq!(rows(&jsx.decl), [0]);
        assert!(
            jsx.tokens[1].contains(&Tok::Str("Hello ".into())),
            "{:?}",
            jsx.tokens[1]
        );
        let js = read_all(
            Grammar::JavaScript,
            "const { x } = require('y');\nconst z = load('w');\n",
        );
        assert_eq!(rows(&js.decl), [0]);
    }

    #[test]
    fn typescript_imports_only_is_mechanical_and_renames_need_equal_strings() {
        let old = "import { a } from './a';\nimport { b } from './b';\n\nexport const f = () => oldName(`x`);\nexport const g = () => oldName(`y`);\n";
        let new = "import { a, b } from './ab';\n\nexport const f = () => newName(`x`);\nexport const g = () => newName(`y`);\n";
        let patch = "diff --git a/src/f.ts b/src/f.ts\n--- a/src/f.ts\n+++ b/src/f.ts\n@@ -1,5 +1,4 @@\n-import { a } from './a';\n-import { b } from './b';\n+import { a, b } from './ab';\n \n-export const f = () => oldName(`x`);\n-export const g = () => oldName(`y`);\n+export const f = () => newName(`x`);\n+export const g = () => newName(`y`);\n";
        let only_here = |_: &[String]| vec![("src/f.ts".to_string(), "newName".to_string())];
        let c = run(
            patch,
            &[("a/src/f.ts", old), ("b/src/f.ts", new)],
            &only_here,
        );
        assert_eq!(c[0].reasons[0][0], Some(Reason::Import));
        assert_eq!(c[0].reasons[0][2], Some(Reason::Import));
        // One hunk holds both the imports and the calls, so its lines don't pair up as a rename.
        assert_eq!(c[0].reasons[0][4], None);
    }

    #[test]
    fn python_docstring_edit_is_a_comment() {
        let old = "def f():\n    \"\"\"Returns one.\"\"\"\n    return 1\n";
        let new = "def f():\n    \"\"\"Returns one, always.\"\"\"\n    return 1\n";
        let patch = "diff --git a/m.py b/m.py\n--- a/m.py\n+++ b/m.py\n@@ -1,3 +1,3 @@\n def f():\n-    \"\"\"Returns one.\"\"\"\n+    \"\"\"Returns one, always.\"\"\"\n     return 1\n";
        let c = run(patch, &[("a/m.py", old), ("b/m.py", new)], &none);
        assert_eq!(c[0].reasons[0][1], Some(Reason::Comment));
        assert_eq!(c[0].category, Category::Peripheral, "hidden only at Focus");
        assert_eq!(c[0].summary, "comments");
    }

    #[test]
    fn rust_renames_see_through_raw_strings_and_lifetimes() {
        let old = "fn f<'a>(x: &'a str) -> &'a str { old_name(r#\"a\"#) }\nfn g() { old_name(r#\"b\"#); }\n";
        let new = "fn f<'a>(x: &'a str) -> &'a str { new_name(r#\"a\"#) }\nfn g() { new_name(r#\"b\"#); }\n";
        let patch = "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,1 +1,1 @@\n-fn f<'a>(x: &'a str) -> &'a str { old_name(r#\"a\"#) }\n+fn f<'a>(x: &'a str) -> &'a str { new_name(r#\"a\"#) }\n@@ -2,1 +2,1 @@\n-fn g() { old_name(r#\"b\"#); }\n+fn g() { new_name(r#\"b\"#); }\n";
        let only_here = |_: &[String]| vec![("src/a.rs".to_string(), "new_name".to_string())];
        let c = run(
            patch,
            &[("a/src/a.rs", old), ("b/src/a.rs", new)],
            &only_here,
        );
        assert_eq!(c[0].category, Category::Mechanical, "{:?}", c[0].reasons);
        assert_eq!(c[0].summary, "rename old_name → new_name");
    }

    #[test]
    fn moved_block_across_files() {
        let body = "    let total = items.iter().map(|i| i.price).sum::<u64>();\n    let tax = total * rate / 100;\n    total + tax\n";
        let patch = format!(
            "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,6 +1,1 @@\n fn keep() {{}}\n-fn price() -> u64 {{\n{}-}}\ndiff --git a/src/b.rs b/src/b.rs\nnew file mode 100644\n--- /dev/null\n+++ b/src/b.rs\n@@ -0,0 +1,5 @@\n+fn price() -> u64 {{\n{}+}}\n",
            body.lines().map(|l| format!("-{l}\n")).collect::<String>(),
            body.lines().map(|l| format!("+{l}\n")).collect::<String>(),
        );
        let c = run(&patch, &[], &none);
        assert_eq!(c[0].category, Category::Mechanical, "{:?}", c[0].reasons);
        assert_eq!(c[1].category, Category::Mechanical);
        assert!(matches!(
            c[0].reasons[0][2],
            Some(Reason::Moved { file: 1 })
        ));
    }

    /// `src/a.rs` loses `old` lines, new file `src/b.rs` gains `new` lines.
    fn move_patch(old: &[&str], new: &[&str]) -> String {
        format!(
            "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,{} +0,0 @@\n{}diff --git a/src/b.rs b/src/b.rs\nnew file mode 100644\n--- /dev/null\n+++ b/src/b.rs\n@@ -0,0 +1,{} @@\n{}",
            old.len(),
            old.iter().map(|l| format!("-{l}\n")).collect::<String>(),
            new.len(),
            new.iter().map(|l| format!("+{l}\n")).collect::<String>(),
        )
    }

    const BLOCK_A: [&str; 3] = [
        "fn pause(&self) -> Option<Duration> {",
        "    let until = (*self.lock())?;",
        "    Some(until.saturating_duration_since(now()))",
    ];
    const BLOCK_B: [&str; 3] = [
        "fn lock(&self) -> MutexGuard<'_, Option<Instant>> {",
        "    self.until.lock().unwrap_or_else(|p| p.into_inner())",
        "}",
    ];

    #[test]
    fn a_block_moved_with_an_edit_folds_whole_and_shows_the_edit_where_it_went() {
        let old = [
            &BLOCK_A[..],
            &["}", "", "// rate limit for the one endpoint"],
            &BLOCK_B[..],
        ]
        .concat();
        let new = [
            &BLOCK_A[..],
            &["        .filter(|left| !left.is_zero())", "}", ""],
            &BLOCK_B[..],
        ]
        .concat();
        let c = run(&move_patch(&old, &new), &[], &none);
        let moved = |file| Some(Reason::Moved { file });
        let edited = Some(Reason::MovedEdited { file: 1 });
        assert_eq!(
            c[0].reasons[0],
            [
                moved(1),
                moved(1),
                moved(1),
                edited,
                edited,
                edited,
                moved(1),
                moved(1),
                moved(1)
            ]
        );
        assert_eq!(c[0].category, Category::Mechanical);
        assert_eq!(c[0].summary, "moved code");
        assert_eq!(
            c[1].reasons[0][3], None,
            "the edited line is read where it went"
        );
        assert_eq!(c[1].category, Category::Core);
        assert_eq!(
            c[1].moved_edits,
            [MovedEdit {
                hunk: 0,
                before: 3,
                from_file: 0,
                from_hunk: 0,
                lines: 3..6,
                became: 3..6
            }]
        );
    }

    #[test]
    fn lines_dropped_in_a_move_are_shown_where_the_block_went() {
        let old = [
            &BLOCK_A[..],
            &["    if verbose { log(\"pause\") }"],
            &BLOCK_B[..],
        ]
        .concat();
        let new = [&BLOCK_A[..], &BLOCK_B[..]].concat();
        let c = run(&move_patch(&old, &new), &[], &none);
        assert_eq!(c[0].reasons[0][3], Some(Reason::MovedEdited { file: 1 }));
        assert_eq!(
            c[1].moved_edits,
            [MovedEdit {
                hunk: 0,
                before: 3,
                from_file: 0,
                from_hunk: 0,
                lines: 3..4,
                became: 0..0
            }]
        );
        // Folds split where the dropped line goes in.
        let diffs = parse(&move_patch(&old, &new));
        let runs = split_runs(
            fold_runs(
                &diffs[1].hunks[0].lines,
                &c[1].reasons[0],
                MIN_FOLD,
                Level::Focus,
            ),
            &[3],
        );
        assert_eq!(
            runs.iter().map(|r| (r.start, r.end)).collect::<Vec<_>>(),
            [(0, 3), (3, 6)]
        );
    }

    #[test]
    fn blocks_far_apart_are_separate_moves() {
        let filler: Vec<String> = (0..20)
            .map(|i| format!("    let unrelated_{i} = compute_something_else({i});"))
            .collect();
        let filler: Vec<&str> = filler.iter().map(String::as_str).collect();
        let old = [&BLOCK_A[..], &filler[..], &BLOCK_B[..]].concat();
        let new = [&BLOCK_A[..], &BLOCK_B[..]].concat();
        let c = run(&move_patch(&old, &new), &[], &none);
        assert!(
            c[0].reasons[0][3..23].iter().all(Option::is_none),
            "{:?}",
            c[0].reasons[0]
        );
        assert!(c[1].moved_edits.is_empty());
    }

    #[test]
    fn rename_needs_old_name_gone_and_new_name_new() {
        let patch = "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,1 +1,1 @@\n-    old_name(x);\n+    new_name(x);\ndiff --git a/src/b.rs b/src/b.rs\n--- a/src/b.rs\n+++ b/src/b.rs\n@@ -1,1 +1,1 @@\n-    let y = old_name(z);\n+    let y = new_name(z);\n";
        let gone = |_: &[String]| {
            vec![
                ("src/a.rs".to_string(), "new_name".to_string()),
                ("src/b.rs".to_string(), "new_name".to_string()),
            ]
        };
        let c = run(patch, &[], &gone);
        assert_eq!(c[0].category, Category::Mechanical);
        assert_eq!(c[0].summary, "rename old_name → new_name");
        // The old name is still used elsewhere: switching callers, not renaming.
        let still = |_: &[String]| vec![("src/c.rs".to_string(), "old_name".to_string())];
        assert_eq!(run(patch, &[], &still)[0].category, Category::Core);
        // The new name already existed elsewhere.
        let existed = |_: &[String]| vec![("src/c.rs".to_string(), "new_name".to_string())];
        assert_eq!(run(patch, &[], &existed)[0].category, Category::Core);
    }

    #[test]
    fn strings_and_keywords_are_not_renames() {
        let patch = "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,2 +1,2 @@\n-    path = \"/api/admin/x\",\n-    tracing::warn!(\"a\");\n+    path = \"/api/market/x\",\n+    tracing::error!(\"a\");\ndiff --git a/src/b.rs b/src/b.rs\n--- a/src/b.rs\n+++ b/src/b.rs\n@@ -1,1 +1,1 @@\n-    tracing::warn!(\"a\");\n+    tracing::error!(\"a\");\n";
        let c = run(patch, &[], &none);
        assert_eq!(c[0].category, Category::Core);
        assert_eq!(c[1].category, Category::Core);
    }

    #[test]
    fn config_keeps_moved_values() {
        let block = "url = \"nats://prod-cluster:4222\"\nreplicas = 3\ntimeout_secs = 30\n";
        let patch = format!(
            "diff --git a/config/a.toml b/config/a.toml\n--- a/config/a.toml\n+++ b/config/a.toml\n@@ -1,3 +0,0 @@\n{}diff --git a/config/b.toml b/config/b.toml\n--- a/config/b.toml\n+++ b/config/b.toml\n@@ -0,0 +1,3 @@\n{}",
            block.lines().map(|l| format!("-{l}\n")).collect::<String>(),
            block.lines().map(|l| format!("+{l}\n")).collect::<String>(),
        );
        let c = run(&patch, &[], &none);
        assert_eq!(c[0].category, Category::Core);
        assert_eq!(c[1].category, Category::Core);
    }

    #[test]
    fn whitespace_only_hunk_is_formatting() {
        let patch = "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,2 +1,1 @@\n-let x = foo(a,\n-    b);\n+let x = foo(a, b);\n";
        let c = run(patch, &[], &none);
        assert_eq!(c[0].category, Category::Mechanical);
        assert_eq!(c[0].summary, "formatting");
    }

    #[test]
    fn comment_lines_fold_only_at_focus() {
        let old =
            "/// Price.\n/// In cents.\n/// Never negative.\npub fn price() -> u32 {\n    1\n}\n";
        let new = "/// The price.\n/// In whole cents.\n/// Never below zero.\npub fn price() -> u32 {\n    2\n}\n";
        let c = change("src/a.rs", old, new);
        assert_eq!(c.category, Category::Core);
        let runs = |level: Level| {
            c.reasons
                .iter()
                .flatten()
                .filter(|r| r.and_then(Reason::hidden_from).is_some_and(|l| l <= level))
                .count()
        };
        assert_eq!(runs(Level::Tests), 0, "comments stay below Focus");
        assert_eq!(runs(Level::Focus), 6, "and fold at Focus");
    }

    #[test]
    fn comment_edits_wait_for_focus() {
        let patch = "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,2 +1,2 @@\n-/// Returns the price.\n-use a::B;\n+/// Returns the price, with tax.\n+use a::C;\n";
        let c = run(
            patch,
            &[
                ("a/src/a.rs", "/// Returns the price.\nuse a::B;\n"),
                (
                    "b/src/a.rs",
                    "/// Returns the price, with tax.\nuse a::C;\n",
                ),
            ],
            &none,
        );
        // Imports alone would go at Mechanical; with a comment edit the file waits for Focus.
        assert_eq!(c[0].category, Category::Peripheral);
        assert_eq!(c[0].summary, "imports, comments");
        assert_eq!(c[0].category.hidden_from(), Some(Level::Focus));
    }

    #[test]
    fn folds_runs_of_noise() {
        let patch = "diff --git a/src/f.rs b/src/f.rs\n--- a/src/f.rs\n+++ b/src/f.rs\n@@ -1,4 +1,6 @@\n-use a::B;\n+use a::C;\n+use d::E;\n \n+use f::G;\n fn f() {\n-    1\n+    2\n";
        let old = "use a::B;\n\nfn f() {\n    1\n";
        let new = "use a::C;\nuse d::E;\n\nuse f::G;\nfn f() {\n    2\n";
        let diffs = parse(patch);
        let c = classify(
            &[Input {
                diff: &diffs[0],
                old: Some(old),
                new: Some(new),
                generated: false,
            }],
            &none,
        );
        let runs = fold_runs(
            &diffs[0].hunks[0].lines,
            &c[0].reasons[0],
            MIN_FOLD,
            Level::Focus,
        );
        assert_eq!(
            runs,
            vec![FoldRun {
                start: 0,
                end: 5,
                reasons: vec![Reason::Import]
            }]
        );
        assert!(fold_runs(&diffs[0].hunks[0].lines, &c[0].reasons[0], 6, Level::Focus).is_empty());
    }

    #[test]
    fn other_languages_imports() {
        let py = "from a import (\n    b,\n    c,\n)\nimport os\n\ndef f(): pass\n";
        let (d, _) = structure(Lang::Python, py);
        assert_eq!(&d[..6], &[true, true, true, true, true, false]);
        let ts = "import {\n  a,\n} from './a';\nimport b from 'b';\nexport { c } from './c';\nconst x = 1;\n";
        let (d, _) = structure(Lang::Js, ts);
        assert_eq!(d, vec![true, true, true, true, false, false, false]);
        let go = "package x\n\nimport (\n\t\"fmt\"\n)\n\nfunc f() {}\n";
        let (d, _) = structure(Lang::Go, go);
        assert_eq!(&d[..6], &[true, false, true, true, true, false]);
        let dart = "library x;\nimport 'a.dart'\n    show A,\n        B;\npart 'x.g.dart';\nexport 'b.dart';\nfinal part = 1;\n";
        let (d, _) = structure(Lang::Dart, dart);
        assert_eq!(&d[..7], &[true, true, true, true, true, false, false]);
        assert_eq!(
            wiring_line(Lang::Dart, "export 'b.dart';"),
            Some(Reason::Reexport)
        );
    }
}
