//! End-to-end tests: the real UI on real git repositories, headless.
//!
//! Each test builds a throwaway repository, opens it the way `bs --local
//! main..feature` does, and drives the window with keystrokes and clicks. See
//! `harness.rs` for how; run with `cargo nextest run --test e2e`.

mod harness;

mod comments;
mod diff;
mod finish;
mod keys;
mod links;
mod lsp;
#[cfg(target_os = "macos")]
mod menu;
mod motion;
mod navigation;
mod noise;
mod review_picker;
mod scrollbar;
mod search;
mod selection;
mod settings;
mod sticky;
mod viewed;

use harness::TestRepo;

/// `main` plus a `feature` branch that edits, adds and deletes files.
pub fn feature_repo() -> TestRepo {
    let repo = TestRepo::new();
    repo.write(
        "src/lib.rs",
        "pub fn one() -> u32 {\n    1\n}\n\npub fn two() -> u32 {\n    2\n}\n",
    )
    .write("README.md", "# Demo\n")
    .write("old.txt", "going away\n");
    repo.commit("base");
    repo.branch("feature")
        .write("src/lib.rs", "pub fn one() -> u32 {\n    1\n}\n\npub fn two() -> u32 {\n    20\n}\n\npub fn three() -> u32 {\n    3\n}\n")
        .write("src/new.rs", "pub const NEW: bool = true;\n")
        .remove("old.txt");
    repo.commit("feature work");
    repo
}

/// `main` plus a `feature` branch adding three files, each far taller than the window.
pub fn long_files_repo() -> TestRepo {
    let repo = TestRepo::new();
    repo.write("README.md", "# Demo\n");
    repo.commit("base");
    repo.branch("feature");
    for name in ["a.txt", "b.txt", "c.txt"] {
        let body: String = (1..=120).map(|i| format!("{name} line {i}\n")).collect();
        repo.write(name, &body);
    }
    repo.commit("add long files");
    repo
}
