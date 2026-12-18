//! Background syntax highlighting with gpui-component's tree-sitter highlighter.

use crate::session::TextFile;
use gpui::HighlightStyle;
use gpui_component::highlighter::{
    GrammarConfig, HighlightTheme, LanguageRegistry, SyntaxHighlighter,
};
use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, LazyLock, Mutex, Once};

/// Per-line highlight spans, ranges relative to the start of each line.
pub type LineHighlights = Arc<Vec<Vec<(Range<usize>, HighlightStyle)>>>;

pub fn language_for_path(path: &str) -> Option<&'static str> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    Some(match ext.as_str() {
        "rs" => "rust",
        "toml" => "toml",
        "sql" => "sql",
        "md" | "markdown" => "markdown",
        "yml" | "yaml" => "yaml",
        "json" => "json",
        "py" | "pyi" => "python",
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "tsx",
        "js" | "jsx" | "mjs" | "cjs" => "javascript",
        "go" => "go",
        "c" => "c",
        // Headers may be C or C++; the C++ grammar reads both.
        "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" => "cpp",
        "cs" => "csharp",
        "java" => "java",
        "kt" | "kts" => "kotlin",
        "scala" | "sc" | "sbt" => "scala",
        "swift" => "swift",
        // Not `.mm`: the grammar reads no C++.
        "m" => "objc",
        "dart" => "dart",
        "rb" | "rake" | "gemspec" => "ruby",
        "php" | "phtml" => "php",
        "sh" | "bash" | "zsh" => "bash",
        "html" | "htm" => "html",
        "css" | "scss" => "css",
        "svelte" => "svelte",
        "proto" => "proto",
        "graphql" | "gql" => "graphql",
        "mk" => "make",
        _ => match name {
            "Cargo.lock" => "toml",
            "Gemfile" | "Rakefile" => "ruby",
            "Makefile" | "makefile" | "GNUmakefile" => "make",
            ".bashrc" | ".bash_profile" | ".zshrc" | ".zprofile" => "bash",
            _ => return None,
        },
    })
}

/// Like [`language_for_path`], telling Objective-C headers from C and C++ ones.
fn language_of(path: &str, text: &str) -> Option<&'static str> {
    const OBJC: &[&str] = &[
        "@interface",
        "@protocol",
        "@class",
        "@import",
        "#import",
        "NS_ASSUME_NONNULL_BEGIN",
    ];
    let header = path
        .rsplit_once('.')
        .is_some_and(|(_, e)| e.eq_ignore_ascii_case("h"));
    if header
        && text
            .lines()
            .any(|l| OBJC.iter().any(|p| l.trim_start().starts_with(p)))
    {
        return Some("objc");
    }
    language_for_path(path)
}

/// Adds Dart and Objective-C, and completes the highlight queries of grammars that ship without one, or whose capture names
/// the theme doesn't know. Runs once; later calls do nothing.
pub fn init() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // Names from older nvim-treesitter queries.
        let old_names = |q: &str| {
            let renames = [("@spell @comment", "@comment"), ("@conditional", "@keyword"), ("@repeat", "@keyword"), ("@include", "@keyword"), ("@exception", "@keyword"), ("@storageclass", "@keyword"), ("@float", "@number"), ("@method", "@function")];
            renames.iter().fold(q.to_string(), |q, (from, to)| q.replace(from, to))
        };
        patch_query("scala", old_names);
        patch_query("make", old_names);
        patch_query("ruby", |q| q.replace("@escape", "@string.escape"));
        patch_query("proto", |q| format!("{q}\n[\"\\\"proto2\\\"\" \"\\\"proto3\\\"\"] @string\n[\"optional\" \"stream\"] @keyword\n"));
        // SCSS is read with the CSS grammar, which knows `//` comments.
        patch_query("css", |q| format!("{q}\n(js_comment) @comment\n"));
        patch_query("graphql", |_| include_str!("queries/graphql.scm").to_string());

        let registry = LanguageRegistry::singleton();
        let dart = GrammarConfig::new("dart", tree_sitter_dart::LANGUAGE.into(), vec![], tree_sitter_dart::HIGHLIGHTS_QUERY, "", "");
        registry.register("dart", &dart);
        // Objective-C's query builds on C's.
        let c = registry.language("c").map(|c| c.highlights).unwrap_or_default();
        let objc = old_names(
            &tree_sitter_objc::HIGHLIGHTS_QUERY
                // The highlighter ignores `#has-ancestor?`, so this would match every identifier.
                .replace("((identifier) @property\n  (#has-ancestor? @property struct_declaration))", "")
                .replace("@type.qualifier", "@keyword")
                .replace("@function.macro.builtin", "@keyword"),
        );
        let objc = GrammarConfig::new("objc", tree_sitter_objc::LANGUAGE.into(), vec![], &format!("{c}\n{objc}"), "", "");
        registry.register("objc", &objc);
    });
}

fn patch_query(lang: &str, patch: impl Fn(&str) -> String) {
    let registry = LanguageRegistry::singleton();
    if let Some(mut config) = registry.language(lang) {
        config.highlights = patch(&config.highlights).into();
        registry.register(lang, &config);
    }
}

/// Idle highlighters by language. Compiling a language's queries takes up to 100 ms (Swift),
/// so they are reused from file to file.
static IDLE: LazyLock<Mutex<HashMap<&'static str, Vec<SyntaxHighlighter>>>> =
    LazyLock::new(Default::default);

/// Files larger than this are shown without highlighting.
const MAX_BYTES: usize = 4 * 1024 * 1024;

pub fn highlight(path: &str, file: &TextFile, theme: &HighlightTheme) -> Option<LineHighlights> {
    let lang = language_of(path, &file.text)?;
    if file.text.len() > MAX_BYTES {
        return None;
    }
    init();
    let idle = IDLE.lock().unwrap().get_mut(lang).and_then(Vec::pop);
    let mut h = idle.unwrap_or_else(|| SyntaxHighlighter::new(lang));
    let lines = line_styles(&mut h, file, theme);
    IDLE.lock().unwrap().entry(lang).or_default().push(h);
    Some(Arc::new(lines))
}

fn line_styles(
    h: &mut SyntaxHighlighter,
    file: &TextFile,
    theme: &HighlightTheme,
) -> Vec<Vec<(Range<usize>, HighlightStyle)>> {
    h.update(None, &ropey::Rope::from_str(&file.text), None);
    let styles = h.styles(&(0..file.text.len()), theme);
    // Let go of the text and its tree: the highlighter may be kept.
    h.update(None, &ropey::Rope::new(), None);

    let mut lines: Vec<Vec<(Range<usize>, HighlightStyle)>> = vec![Vec::new(); file.line_count()];
    for (range, style) in styles {
        if range.is_empty() {
            continue;
        }
        let mut line = file.line_of_offset(range.start);
        // A span (e.g. block comment) may cross lines: split it.
        loop {
            let Some(lr) = file.line_range(line) else {
                break;
            };
            let start = range.start.max(lr.start);
            let end = range.end.min(lr.end);
            if start < end {
                if let Some(v) = lines.get_mut(line as usize - 1) {
                    v.push((start - lr.start..end - lr.start, style));
                }
            }
            if range.end <= lr.end + 1 {
                break;
            }
            line += 1;
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A path, a snippet, and words in it that must be coloured.
    const SAMPLES: &[(&str, &str, &[&str])] = &[
        (
            "a.rs",
            "fn main() { let s = \"hi\"; } // note\n",
            &["fn", "\"hi\"", "// note"],
        ),
        (
            "a.py",
            "def f():\n    return \"hi\"  # note\n",
            &["def", "\"hi\"", "# note"],
        ),
        (
            "a.ts",
            "const s: string = \"hi\"; // note\n",
            &["const", "\"hi\"", "// note"],
        ),
        (
            "a.tsx",
            "const s = <p>{\"hi\"}</p>; // note\n",
            &["const", "\"hi\"", "// note"],
        ),
        (
            "a.js",
            "const s = \"hi\"; // note\n",
            &["const", "\"hi\"", "// note"],
        ),
        (
            "a.go",
            "package a\n\n// note\nfunc f() string { return \"hi\" }\n",
            &["func", "\"hi\"", "// note"],
        ),
        (
            "a.c",
            "// note\nint f(void) { return g(\"hi\"); }\n",
            &["return", "\"hi\"", "// note"],
        ),
        (
            "a.h",
            "// note\n#define N 1\nstruct s { int x; };\n",
            &["struct", "#define", "// note"],
        ),
        (
            "a.cpp",
            "// note\nclass A { const char *s = \"hi\"; };\n",
            &["class", "\"hi\"", "// note"],
        ),
        (
            "a.cs",
            "// note\nclass A { string s = \"hi\"; }\n",
            &["class", "\"hi\"", "// note"],
        ),
        (
            "a.java",
            "// note\nclass A { String s = \"hi\"; }\n",
            &["class", "\"hi\"", "// note"],
        ),
        (
            "a.kt",
            "// note\nfun f(): String { return \"hi\" }\n",
            &["fun", "\"hi\"", "// note"],
        ),
        (
            "a.scala",
            "// note\nclass A { val s = \"hi\" }\n",
            &["class", "\"hi\"", "// note"],
        ),
        (
            "a.swift",
            "// note\nfunc f() -> String { return \"hi\" }\n",
            &["func", "hi", "// note"],
        ),
        (
            "a.m",
            "// note\n#import <A.h>\n@implementation A\n- (void)f { if (x) { NSLog(@\"hi\"); } }\n@end\n",
            &[
                "#import",
                "@implementation",
                "void",
                "if",
                "\"hi\"",
                "// note",
            ],
        ),
        (
            "b.h",
            "// note\n@interface A : NSObject\n@property (nonatomic) int x;\n@end\n",
            &["@interface", "@property", "int", "// note"],
        ),
        (
            "a.dart",
            "/// doc\nimport 'a.dart';\n// note\nclass A { final String s = 'hi'; }\n",
            &["import", "class", "final", "'hi'", "// note", "/// doc"],
        ),
        (
            "a.rb",
            "# note\ndef f\n  \"hi\"\nend\n",
            &["def", "\"hi\"", "# note"],
        ),
        (
            "a.php",
            "<?php\n// note\nfunction f() { return \"hi\"; }\n",
            &["function", "hi", "// note"],
        ),
        (
            "a.sh",
            "# note\nif true; then echo \"hi\"; fi\n",
            &["if", "\"hi\"", "# note"],
        ),
        (
            "a.html",
            "<!-- note -->\n<p class=\"hi\">x</p>\n",
            &["p", "class", "<!-- note -->"],
        ),
        (
            "a.css",
            "/* note */\np { color: red; content: \"hi\"; }\n",
            &["color", "\"hi\"", "/* note */"],
        ),
        (
            "a.scss",
            "// note\n/* note */\np { color: red; a { content: \"hi\"; } }\n",
            &["color", "\"hi\"", "// note", "/* note */"],
        ),
        (
            "a.svelte",
            "<!-- note -->\n<script>\nconst s = \"hi\";\n</script>\n<p class=\"x\">a</p>\n",
            &["const", "\"hi\"", "class", "<!-- note -->"],
        ),
        (
            "a.proto",
            "// note\nsyntax = \"proto3\";\nmessage A { optional string s = 1; }\n",
            &["message", "optional", "\"proto3\"", "// note"],
        ),
        (
            "a.graphql",
            "# note\ntype A { s(x: String = \"hi\"): Int }\n",
            &["type", "\"hi\"", "# note"],
        ),
        (
            "Makefile",
            "# note\nifdef A\nall: a.o\n\techo hi\nendif\n",
            &["ifdef", "all", "# note"],
        ),
    ];

    /// Every language is compiled in and its highlight query colours real code.
    #[test]
    fn every_language_is_coloured() {
        let theme = HighlightTheme::default_dark();
        let mut missing = vec![];
        for (path, code, words) in SAMPLES {
            let file = TextFile::new(code.as_bytes());
            let lines =
                highlight(path, &file, &theme).unwrap_or_else(|| panic!("{path}: no language"));
            for word in *words {
                let (row, line) = code
                    .lines()
                    .enumerate()
                    .find(|(_, l)| l.contains(word))
                    .unwrap();
                let at = line.find(word).unwrap();
                let coloured = |i: usize| {
                    lines[row]
                        .iter()
                        .any(|(r, s)| r.contains(&i) && s.color.is_some())
                };
                if !(at..at + word.len()).all(|i| line.as_bytes()[i] == b' ' || coloured(i)) {
                    missing.push(format!("{path}: {word}"));
                }
            }
        }
        assert!(missing.is_empty(), "not coloured: {missing:#?}");
    }

    /// A highlighter that already read another file gives the same result as a new one.
    #[test]
    fn reused_highlighters_start_afresh() {
        init();
        let theme = HighlightTheme::default_dark();
        for (path, code, _) in SAMPLES {
            let lang = language_of(path, code).unwrap();
            let file = TextFile::new(code.as_bytes());
            let expected = line_styles(&mut SyntaxHighlighter::new(lang), &file, &theme);
            let mut used = SyntaxHighlighter::new(lang);
            line_styles(
                &mut used,
                &TextFile::new(format!("{code}{code}/* \"").as_bytes()),
                &theme,
            );
            assert_eq!(line_styles(&mut used, &file, &theme), expected, "{path}");
        }
    }

    #[test]
    fn languages_by_file_name() {
        assert_eq!(language_for_path("app/Gemfile"), Some("ruby"));
        assert_eq!(language_for_path("build.gradle.kts"), Some("kotlin"));
        assert_eq!(language_for_path("include/A.HPP"), Some("cpp"));
        assert_eq!(language_for_path("Makefile"), Some("make"));
        assert_eq!(language_for_path("Cargo.lock"), Some("toml"));
        assert_eq!(language_for_path("LICENSE"), None);
        assert_eq!(language_for_path("A.mm"), None);
    }

    #[test]
    fn objective_c_headers() {
        assert_eq!(
            language_of("A.h", "#import <Foundation/Foundation.h>\n"),
            Some("objc")
        );
        assert_eq!(language_of("A.h", "@class B;\n"), Some("objc"));
        assert_eq!(
            language_of("a.h", "// see @interface\n#include <a.h>\nclass A {};\n"),
            Some("cpp")
        );
        assert_eq!(language_of("A.hpp", "#import <a.h>\n"), Some("cpp"));
    }
}
