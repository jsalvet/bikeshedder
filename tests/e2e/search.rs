use crate::feature_repo;
use crate::harness::Review;

#[test]
fn find_in_view_counts_matches() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");

    review.keys("secondary-f");
    assert_eq!(
        review.read_view(|v| v.find_matches()),
        Some((0, 0)),
        "cmd-f opens an empty find bar"
    );
    review.type_text("pub fn");
    let (count, _) = review.read_view(|v| v.find_matches()).unwrap();
    let expected = review.read_view(|v| {
        v.rows
            .iter()
            .filter_map(|r| match r {
                bikeshedder::ui::code_view::Row::Line(l) => {
                    Some(l.text.as_str().matches("pub fn").count())
                }
                _ => None,
            })
            .sum::<usize>()
    });
    assert!(expected > 0);
    assert_eq!(count, expected);

    review.type_text(" three");
    assert_eq!(review.read_view(|v| v.find_matches()), Some((1, 0)));
}

#[test]
fn repo_search_finds_text_in_the_branch() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");

    review.keys("secondary-shift-f");
    assert!(
        review.read(|app| app.panel_open),
        "cmd-shift-f opens the search panel"
    );
    review.type_text("NEW");
    let panel = review.read(|app| app.panel.clone());
    review.wait_until("search results", |r| {
        r.cx.read(|cx| !panel.read(cx).is_searching() && !panel.read(cx).search_hits().is_empty())
    });

    let hits = review.cx.read(|cx| panel.read(cx).search_hits());
    assert_eq!(hits, [("src/new.rs".to_string(), 1)]);
}
