use crate::harness::{Review, TestRepo};
use bikeshedder::classify::{Category, Level};
use bikeshedder::ui::code_view::Row;

/// `main` plus a `feature` branch with a real change wrapped in import noise, an
/// imports-only file and a test file.
pub fn noisy_repo() -> TestRepo {
    let repo = TestRepo::new();
    repo.write(
        "src/lib.rs",
        "use std::fmt;\n\npub fn price() -> u32 {\n    1\n}\n",
    )
    .write("src/helpers.rs", "use std::fmt;\n\npub fn h() {}\n")
    .write("tests/it.rs", "#[test]\nfn one() {}\n");
    repo.commit("base");
    repo.branch("feature")
        .write("src/lib.rs", "use std::collections::HashMap;\nuse std::fmt;\nuse std::io;\nuse std::sync::Arc;\n\npub fn price() -> u32 {\n    2\n}\n")
        .write("src/helpers.rs", "use std::fmt::{self, Display};\n\npub fn h() {}\n")
        .write("tests/it.rs", "#[test]\nfn one() {}\n\n#[test]\nfn two() {}\n");
    repo.commit("price two");
    repo
}

fn category(review: &Review, path: &str) -> Category {
    review.read(|app| {
        app.diff()
            .unwrap()
            .files
            .iter()
            .find(|f| f.diff.path() == path)
            .unwrap()
            .class
            .category
    })
}

fn folds(review: &Review) -> Vec<String> {
    review.read_view(|v| {
        v.rows
            .iter()
            .filter_map(|r| {
                if let Row::Fold { label, .. } = r {
                    Some(label.to_string())
                } else {
                    None
                }
            })
            .collect()
    })
}

#[test]
fn noise_files_collapse_and_noise_lines_fold() {
    let repo = noisy_repo();
    let mut review = Review::open(&repo, "main", "feature");

    assert_eq!(category(&review, "src/lib.rs"), Category::Core);
    assert_eq!(category(&review, "src/helpers.rs"), Category::Mechanical);
    assert_eq!(category(&review, "tests/it.rs"), Category::Tests);
    assert!(
        review.diff_lines("src/helpers.rs").is_empty(),
        "imports-only file is collapsed"
    );
    assert!(
        review.diff_lines("tests/it.rs").is_empty(),
        "test file is collapsed"
    );

    let lib = review.diff_lines("src/lib.rs");
    assert!(
        lib.contains(&"-     1".to_string()) && lib.contains(&"+     2".to_string()),
        "{lib:#?}"
    );
    assert!(
        !lib.contains(&"+ use std::io;".to_string()),
        "imports are folded: {lib:#?}"
    );
    assert_eq!(folds(&review), ["imports"]);

    review.click("fold:src/lib.rs:0:0");
    assert!(
        review
            .diff_lines("src/lib.rs")
            .contains(&"+ use std::io;".to_string()),
        "a click shows the folded lines"
    );
    assert!(folds(&review).is_empty());
}

#[test]
fn hide_noise_toggles_everything_back() {
    let repo = noisy_repo();
    let mut review = Review::open(&repo, "main", "feature");
    assert_eq!(review.read(|app| app.noise), Level::Tests, "the default");
    review.keys("secondary-shift-h");
    assert_eq!(review.read(|app| app.noise), Level::Off);
    assert!(review.diff_lines("src/helpers.rs").starts_with(&[
        "- use std::fmt;".to_string(),
        "+ use std::fmt::{self, Display};".to_string()
    ]));
    assert!(!review.diff_lines("tests/it.rs").is_empty());
    assert!(
        review
            .diff_lines("src/lib.rs")
            .contains(&"+ use std::io;".to_string())
    );
    assert!(folds(&review).is_empty());

    review.keys("secondary-shift-h");
    assert_eq!(
        review.read(|app| app.noise),
        Level::Tests,
        "⌘⇧H goes back to the last level"
    );
    review.finish_animations();
    assert!(review.diff_lines("src/helpers.rs").is_empty());
}

#[test]
fn a_change_made_only_of_noise_is_shown() {
    let repo = TestRepo::new();
    repo.write("tests/it.rs", "#[test]\nfn one() {}\n");
    repo.commit("base");
    repo.branch("feature").write(
        "tests/it.rs",
        "#[test]\nfn one() {}\n\n#[test]\nfn two() {}\n",
    );
    repo.commit("another test");

    let review = Review::open(&repo, "main", "feature");
    assert_eq!(category(&review, "tests/it.rs"), Category::Tests);
    assert!(
        review
            .diff_lines("tests/it.rs")
            .contains(&"+ fn two() {}".to_string()),
        "nothing else to read, so the tests show"
    );
}

#[test]
fn a_block_moved_with_an_edit_shows_the_edit_where_it_went() {
    let body = "fn pause(&self) -> Option<Duration> {\n    let until = (*self.lock())?;\n    let now = Instant::now(); // checked once per request\n    Some(until.saturating_duration_since(now()))\n}\n\nfn lock(&self) -> MutexGuard<'_, Option<Instant>> {\n    self.until.lock().unwrap_or_else(|p| p.into_inner())\n}\n";
    let repo = TestRepo::new();
    repo.write("src/client.rs", &format!("pub fn keep() {{}}\n\n{body}"));
    repo.commit("base");
    let edited = body.replace(
        "    Some(until.saturating_duration_since(now()))\n",
        "    Some(until.saturating_duration_since(now())).filter(|left| !left.is_zero())\n",
    );
    repo.branch("feature")
        .write("src/client.rs", "pub fn keep() {}\n")
        .write("src/transport.rs", &edited);
    repo.commit("move the rate limit into the transport");

    let mut review = Review::open(&repo, "main", "feature");
    assert_eq!(category(&review, "src/client.rs"), Category::Mechanical);
    let files = review.changed_files();
    let (client, transport) = (
        files.iter().position(|p| p == "src/client.rs").unwrap(),
        files.iter().position(|p| p == "src/transport.rs").unwrap(),
    );
    // In transport.rs: the old line from client.rs right above the line it became.
    let rows: Vec<(usize, bool, String)> = review.read_view(|v| {
        v.rows
            .iter()
            .filter_map(|r| {
                if let Row::Line(l) = r {
                    Some((l.file, l.moved_from, l.text.as_str().to_string()))
                } else {
                    None
                }
            })
            .collect()
    });
    let at = rows
        .iter()
        .position(|(f, moved, t)| {
            *f == client && *moved && t.contains("saturating_duration_since(now()))")
        })
        .expect("the old line, shown in transport.rs");
    assert_eq!(
        rows[at + 1].0,
        transport,
        "{:#?}",
        &rows[at.saturating_sub(2)..(at + 3).min(rows.len())]
    );
    assert!(rows[at + 1].2.contains(".filter(|left| !left.is_zero())"));
    assert_eq!(
        review.changed_words(),
        ["+ .filter(|left| !left.is_zero())"],
        "only the edit made on the way is marked"
    );
    assert!(
        folds(&review)
            .iter()
            .any(|l| l == "moved from src/client.rs"),
        "{:?}",
        folds(&review)
    );

    review.keys("secondary-shift-h");
    assert!(
        review.read_view(|v| !v
            .rows
            .iter()
            .any(|r| matches!(r, Row::Line(l) if l.moved_from))),
        "no borrowed lines with noise shown"
    );
    assert_eq!(
        review.changed_words(),
        [""; 0],
        "without the old line there is nothing to compare with"
    );
}

#[test]
fn the_sidebar_leaves_out_noise_files_while_hiding_them() {
    let repo = noisy_repo();
    let mut review = Review::open(&repo, "main", "feature");
    assert!(review.bounds("sidebar-changed:src/lib.rs").is_some());
    assert!(
        review.bounds("sidebar-changed:src/helpers.rs").is_none(),
        "mechanical file left out"
    );
    assert!(
        review.bounds("sidebar-changed:tests/it.rs").is_none(),
        "test file left out"
    );

    let fade = |review: &mut Review| {
        review.advance(300);
    };
    review.click("noise-level");
    review.click("noise-step-0");
    assert_eq!(review.read(|app| app.noise), Level::Off);
    // They come back after a short fade.
    fade(&mut review);
    assert!(review.bounds("sidebar-changed:src/helpers.rs").is_some());
    assert!(review.bounds("sidebar-changed:tests/it.rs").is_some());

    // Mechanical: the imports-only file goes, the tests stay.
    review.click("noise-step-2");
    fade(&mut review);
    assert!(review.bounds("sidebar-changed:src/helpers.rs").is_none());
    assert!(review.bounds("sidebar-changed:tests/it.rs").is_some());
    assert!(
        !review.diff_lines("tests/it.rs").is_empty(),
        "tests open below the Tests level"
    );
}

#[test]
fn the_slider_popover_shows_what_each_level_hides() {
    let repo = noisy_repo();
    let mut review = Review::open(&repo, "main", "feature");
    assert!(review.bounds("noise-popover").is_none());
    review.click("noise-level");
    assert!(
        review.bounds("noise-popover").is_some(),
        "the button opens the slider"
    );

    // Off, then each step up hides more: 3 files, then 3 still listed (nothing generated),
    // then the imports-only file goes, then the test file.
    let listed = |review: &Review, level: Level| {
        review.read(|app| bikeshedder::ui::noise::stats(app, level).0)
    };
    assert_eq!(listed(&review, Level::Off), 3);
    assert_eq!(listed(&review, Level::Generated), 3);
    assert_eq!(listed(&review, Level::Mechanical), 2);
    assert_eq!(listed(&review, Level::Tests), 1);
    let hidden_lines = review.read(|app| bikeshedder::ui::noise::stats(app, Level::Tests).2);
    assert!(
        hidden_lines >= 5,
        "the imports-only file, the test file and the folded imports: {hidden_lines}"
    );

    review.click("noise-step-4");
    assert_eq!(review.read(|app| app.noise), Level::Focus);
    review.click("noise-reset");
    assert_eq!(
        review.read(|app| app.noise),
        Level::Tests,
        "reset goes back to the default"
    );
    review.keys("left");
    assert_eq!(
        review.read(|app| app.noise),
        Level::Mechanical,
        "arrow keys move the knob"
    );
    review.keys("escape");
    assert!(review.bounds("noise-popover").is_none(), "escape closes it");
}

#[test]
fn focus_hides_docs_changelogs_and_ci_config() {
    let repo = TestRepo::new();
    repo.write("src/lib.rs", "pub fn price() -> u32 {\n    1\n}\n")
        .write("docs/guide.md", "# Guide\n\nPrices are whole numbers.\n")
        .write("CHANGELOG.md", "# Changes\n")
        .write(".github/workflows/ci.yml", "on: push\njobs:\n  test:\n    runs-on: ubuntu-latest\n")
        .write("Cargo.toml", "[package]\nname = \"shop\"\nversion = \"0.1.0\"\n\n[dependencies]\nserde = \"1.0.100\"\n");
    repo.commit("base");
    repo.branch("feature")
        .write("src/lib.rs", "pub fn price() -> u32 {\n    2\n}\n")
        .write("docs/guide.md", "# Guide\n\nPrices are whole numbers, now two.\n")
        .write("CHANGELOG.md", "# Changes\n\n- Price is two.\n")
        .write(".github/workflows/ci.yml", "on: push\njobs:\n  test:\n    runs-on: ubuntu-24.04\n")
        .write("Cargo.toml", "[package]\nname = \"shop\"\nversion = \"0.1.0\"\n\n[dependencies]\nserde = \"1.0.200\"\n");
    repo.commit("price two");
    let mut review = Review::open(&repo, "main", "feature");
    for path in [
        "docs/guide.md",
        "CHANGELOG.md",
        ".github/workflows/ci.yml",
        "Cargo.toml",
    ] {
        assert_eq!(category(&review, path), Category::Peripheral, "{path}");
        assert!(
            !review.diff_lines(path).is_empty(),
            "{path} is shown below Focus"
        );
    }
    review.click("noise-level");
    review.click("noise-step-4");
    review.finish_animations();
    for path in [
        "docs/guide.md",
        "CHANGELOG.md",
        ".github/workflows/ci.yml",
        "Cargo.toml",
    ] {
        assert!(
            review.diff_lines(path).is_empty(),
            "{path} is collapsed at Focus"
        );
    }
    assert!(!review.diff_lines("src/lib.rs").is_empty());
}

#[test]
fn the_changed_header_stays_while_the_sidebar_scrolls() {
    let repo = TestRepo::new();
    repo.write("README.md", "# Demo\n");
    repo.commit("base");
    let branch = repo.branch("feature");
    for i in 0..80 {
        branch.write(
            &format!("src/file_{i:02}.rs"),
            &format!("pub fn f{i}() -> u32 {{ {i} }}\n"),
        );
    }
    repo.commit("many files");

    let mut review = Review::open(&repo, "main", "feature");
    let header = review
        .bounds("noise-level")
        .expect("the level button is shown")
        .origin
        .y;
    let row = review
        .bounds("sidebar-changed:src/file_05.rs")
        .expect("an early file is shown")
        .origin
        .y;
    review.scroll_over("sidebar-changed:src/file_05.rs", 300.);
    assert_eq!(
        review.bounds("noise-level").unwrap().origin.y,
        header,
        "the header stays put"
    );
    let moved = review
        .bounds("sidebar-changed:src/file_05.rs")
        .map(|b| b.origin.y);
    assert!(
        moved.is_none_or(|y| y < row),
        "the files scroll: {row:?} -> {moved:?}"
    );
}

#[test]
fn gitattributes_decide_what_is_generated() {
    let repo = TestRepo::new();
    repo.write(
        ".gitattributes",
        "api/openapi.json linguist-generated\nsrc/schema.rs -linguist-generated\n",
    )
    .write("src/lib.rs", "pub fn price() -> u32 {\n    1\n}\n")
    .write(
        "src/schema.rs",
        "// @generated by the schema tool\npub const V: u32 = 1;\n",
    )
    .write("api/openapi.json", "{\n  \"paths\": {}\n}\n")
    .write("web/swagger.yaml", "paths: {}\n");
    repo.commit("base");
    repo.branch("feature")
        .write("src/lib.rs", "pub fn price() -> u32 {\n    2\n}\n")
        .write(
            "src/schema.rs",
            "// @generated by the schema tool\npub const V: u32 = 2;\n",
        )
        .write("api/openapi.json", "{\n  \"paths\": {\"/price\": {}}\n}\n")
        .write("web/swagger.yaml", "paths:\n  /price: {}\n");
    repo.commit("price endpoint");
    let review = Review::open(&repo, "main", "feature");

    assert_eq!(
        category(&review, "api/openapi.json"),
        Category::Generated,
        "marked generated"
    );
    assert!(review.diff_lines("api/openapi.json").is_empty());
    assert_eq!(
        category(&review, "web/swagger.yaml"),
        Category::Core,
        "an unmarked spec may be hand-written"
    );
    assert!(!review.diff_lines("web/swagger.yaml").is_empty());
    assert_eq!(
        category(&review, "src/schema.rs"),
        Category::Core,
        "-linguist-generated beats the @generated header"
    );
}

#[test]
fn hide_noise_is_remembered() {
    let repo = noisy_repo();
    let mut review = Review::open(&repo, "main", "feature");
    assert_eq!(review.read(|app| app.noise), Level::Tests, "the default");
    review.click("noise-level");
    review.click("noise-step-2");
    let mut review = review.reopen(&repo, "main", "feature");
    assert_eq!(
        review.read(|app| app.noise),
        Level::Mechanical,
        "a new window keeps the level"
    );
    assert!(
        !review.diff_lines("tests/it.rs").is_empty(),
        "tests open at Mechanical"
    );
    assert!(
        review.changed_files().contains(&"tests/it.rs".to_string()),
        "and listed"
    );
    review.keys("secondary-shift-h");
    review.keys("secondary-shift-h");
    assert_eq!(
        review.read(|app| app.noise),
        Level::Mechanical,
        "⌘⇧H twice comes back to it"
    );
}

#[test]
fn the_slider_card_stays_put_from_step_to_step() {
    let repo = noisy_repo();
    let mut review = Review::open(&repo, "main", "feature");
    review.click("noise-level");
    let at = |review: &mut Review| review.bounds("noise-popover").expect("the card is open");
    let first = at(&mut review);
    // The level button's width follows the step's name, so it moves; the card must not.
    review.click("noise-step-0");
    let off = review.bounds("noise-level").unwrap().size.width;
    review.click("noise-step-2");
    assert_ne!(
        review.bounds("noise-level").unwrap().size.width,
        off,
        "\"Off\" and \"Medium\" differ in width"
    );
    for step in [
        "noise-step-0",
        "noise-step-2",
        "noise-step-4",
        "noise-step-1",
        "noise-step-3",
    ] {
        review.click(step);
        assert_eq!(
            at(&mut review),
            first,
            "after {step}: same place, same size"
        );
    }
}

#[test]
fn a_file_slides_shut_and_open_again() {
    let repo = noisy_repo();
    let mut review = Review::open(&repo, "main", "feature");
    review.animate();
    review.keys("secondary-shift-h");
    review.finish_animations();
    let lines = review.diff_lines("src/lib.rs");
    let below = |review: &mut Review| review.bounds("file-header:tests/it.rs").unwrap().origin.y;
    let open_at = below(&mut review);

    review.click("file-header:src/lib.rs");
    // The lines stay while they slide away under the header, and the file below follows.
    assert_eq!(
        review.diff_lines("src/lib.rs"),
        lines,
        "lines stay while sliding"
    );
    assert!(
        below(&mut review) > open_at - gpui::px(20.),
        "the file below has barely moved yet"
    );
    review.finish_animations();
    assert!(
        review.diff_lines("src/lib.rs").is_empty(),
        "the slide ends with the file closed"
    );
    let closed_at = below(&mut review);
    assert!(
        closed_at < open_at - gpui::px(100.),
        "the file below moved up: {open_at:?} → {closed_at:?}"
    );

    review.click("file-header:src/lib.rs");
    review.advance(100);
    let midway = below(&mut review);
    assert!(
        midway > closed_at && midway < open_at,
        "halfway open: {closed_at:?} < {midway:?} < {open_at:?}"
    );
    review.advance(200);
    review.settle();
    assert_eq!(review.diff_lines("src/lib.rs"), lines, "every line is back");
    assert_eq!(below(&mut review), open_at);
}

#[test]
fn files_slide_together_when_the_level_changes() {
    let repo = noisy_repo();
    let mut review = Review::open(&repo, "main", "feature");
    review.animate();
    review.keys("secondary-shift-h");
    review.finish_animations();
    let helpers = review.diff_lines("src/helpers.rs");
    let tests = review.diff_lines("tests/it.rs");
    assert!(
        !helpers.is_empty() && !tests.is_empty(),
        "everything is open at Off"
    );

    // Back to High: the imports-only file and the test file both slide shut at once.
    review.keys("secondary-shift-h");
    assert_eq!(
        review.diff_lines("src/helpers.rs"),
        helpers,
        "still sliding"
    );
    assert_eq!(review.diff_lines("tests/it.rs"), tests, "still sliding");
    review.finish_animations();
    assert!(review.diff_lines("src/helpers.rs").is_empty());
    assert!(review.diff_lines("tests/it.rs").is_empty());

    // And open together again.
    review.keys("secondary-shift-h");
    review.finish_animations();
    assert_eq!(review.diff_lines("src/helpers.rs"), helpers);
    assert_eq!(review.diff_lines("tests/it.rs"), tests);
}
