use crate::feature_repo;
use crate::harness::{Review, TestRepo};
use bikeshedder::diff_model::FileStatus;
use bikeshedder::ui::app::LoadState;

#[test]
fn shows_changed_files_and_their_lines() {
    let repo = feature_repo();
    let review = Review::open(&repo, "main", "feature");

    assert_eq!(
        review.changed_files(),
        ["old.txt", "src/lib.rs", "src/new.rs"]
    );
    let lib = review.diff_lines("src/lib.rs");
    for expected in [
        "-     2",
        "+     20",
        "+ pub fn three() -> u32 {",
        "+     3",
    ] {
        assert!(
            lib.iter().any(|l| l == expected),
            "missing {expected:?} in {lib:#?}"
        );
    }
    assert_eq!(
        review.diff_lines("src/new.rs"),
        ["+ pub const NEW: bool = true;"]
    );
    assert_eq!(review.diff_lines("old.txt"), ["- going away"]);
}

#[test]
fn the_words_that_changed_are_marked() {
    let repo = TestRepo::new();
    repo.write("src/client.rs", "fn connect() {\n    let client = Client::new(url, 30);\n    client.open();\n    log(client);\n}\n");
    repo.commit("base");
    repo.branch("feature").write("src/client.rs", "fn connect() {\n    let client = Client::new(url, 60);\n    client.open();\n    return Ok(());\n}\n");
    repo.commit("wait longer");

    let mut review = Review::open(&repo, "main", "feature");
    assert_eq!(
        review.changed_words(),
        ["- 30", "+ 60"],
        "the rewritten last line stays plain"
    );

    // Searching for a marked word draws the match over the mark.
    review.keys("secondary-f");
    review.type_text("60");
    assert_eq!(review.read_view(|v| v.find_matches()), Some((1, 0)));
    assert_eq!(review.changed_words(), ["- 30", "+ 60"]);
}

#[test]
fn title_and_description_come_from_the_commits() {
    let repo = feature_repo();
    let review = Review::open(&repo, "main", "feature");
    let (title, description) = review.read(|app| {
        let info = &app.snap.as_ref().unwrap().info;
        (info.title.clone(), info.description.clone())
    });
    assert_eq!(title, "feature work");
    assert_eq!(description.trim(), "- feature work");
}

#[test]
fn renames_are_shown_as_renames() {
    let repo = TestRepo::new();
    repo.write(
        "docs/guide.md",
        "# Guide\n\nSome text that stays the same.\n",
    );
    repo.commit("base");
    repo.branch("feature")
        .rename("docs/guide.md", "docs/handbook.md");
    repo.commit("rename guide");

    let review = Review::open(&repo, "main", "feature");
    assert_eq!(review.changed_files(), ["docs/handbook.md"]);
    let (status, old_path) = review.read(|app| {
        let f = &app.diff().unwrap().files[0].diff;
        (f.status, f.old_path.clone())
    });
    assert_eq!(status, FileStatus::Renamed);
    assert_eq!(old_path, "docs/guide.md");
}

#[test]
fn a_range_with_a_missing_branch_shows_the_error() {
    let repo = feature_repo();
    let review = Review::open_unchecked(&repo, "main", "no-such-branch");
    let message = review.read(|app| match &app.state {
        LoadState::Failed(m) => m.to_string(),
        _ => panic!("expected the review to fail to load"),
    });
    assert!(message.contains("no-such-branch"), "{message}");
}
