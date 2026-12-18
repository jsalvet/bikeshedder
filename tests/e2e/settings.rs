use crate::feature_repo;
use crate::harness::Review;
use crate::lsp::{go_repo, gopls, status};
use crate::viewed::Platform;
use bikeshedder::lsp::Status;
use gpui_component::ActiveTheme as _;

fn open(review: &mut Review, section: &str) {
    review.click("open-settings");
    review.click(section);
}

fn is_dark(review: &Review) -> bool {
    review.cx.read(|cx| cx.theme().is_dark())
}

fn colours(review: &Review) -> String {
    review.read(|app| {
        format!(
            "{:?}",
            app.highlights_for(&app.diff().unwrap().to, "src/lib.rs")
                .unwrap()
        )
    })
}

/// How far apart two lines of code are.
fn line(review: &mut Review) -> gpui::Pixels {
    let (a, b) = (
        review.line_row("src/lib.rs", 9),
        review.line_row("src/lib.rs", 10),
    );
    review.bounds(&format!("add-comment:{b}")).unwrap().top()
        - review.bounds(&format!("add-comment:{a}")).unwrap().top()
}

#[test]
fn the_theme_changes_at_once_with_the_colours_of_the_code() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");
    open(&mut review, "section-general");
    review.click("theme-dark");
    assert!(is_dark(&review));
    assert_eq!(review.config("settings.toml"), "theme = \"dark\"\n");
    let dark = colours(&review);
    review.click("theme-light");
    assert!(!is_dark(&review));
    assert_ne!(colours(&review), dark);

    review.click("theme-dark");
    let review = review.reopen(&repo, "main", "feature");
    assert!(is_dark(&review), "it stays the next time");
    assert_eq!(colours(&review), dark);
}

#[test]
fn the_code_size_sets_the_height_of_lines() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");
    assert_eq!(line(&mut review), gpui::px(20.));
    open(&mut review, "section-general");
    for _ in 0..5 {
        review.click("size-larger");
    }
    assert_eq!(review.config("settings.toml"), "code-size = 15.0\n");
    assert_eq!(line(&mut review), gpui::px(24.));
    review.click("size-reset");
    assert_eq!(review.config("settings.toml"), "");
    assert_eq!(line(&mut review), gpui::px(20.));
}

#[test]
fn a_font_is_chosen_from_those_installed() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");
    let font = |review: &Review| review.cx.read(|cx| cx.theme().mono_font_family.to_string());
    let before = font(&review);
    let wanted = if cfg!(target_os = "macos") {
        "Menlo"
    } else if cfg!(windows) {
        "Consolas"
    } else {
        "DejaVu Sans Mono"
    };
    if !review
        .cx
        .read(|cx| bikeshedder::ui::font_installed(wanted, cx))
    {
        return;
    }
    open(&mut review, "section-general");
    assert!(review.bounds("font-reset").is_none());
    review.click("code-font");
    review.type_text(wanted);
    review.keys("enter");
    assert_eq!(font(&review), wanted);
    assert_eq!(
        review.config("settings.toml"),
        format!("code-font = \"{wanted}\"\n")
    );

    // Esc closes the list, not the settings.
    review.click("code-font");
    review.keys("escape");
    assert!(review.bounds("settings").is_some());
    assert_eq!(font(&review), wanted);
    review.click("font-reset");
    assert_eq!(font(&review), before);

    // Those that aren't monospaced are there, too.
    let other = if cfg!(any(target_os = "macos", windows)) {
        "Georgia"
    } else {
        "DejaVu Serif"
    };
    if review
        .cx
        .read(|cx| bikeshedder::ui::font_installed(other, cx))
    {
        review.click("code-font");
        review.type_text(other);
        review.keys("enter");
        assert_eq!(font(&review), other);
        review.click("font-reset");
    }
    assert_eq!(review.config("settings.toml"), "");
}

#[test]
fn a_font_that_is_not_installed_is_pointed_out() {
    let repo = feature_repo();
    let mut review = Review::open_with_config(
        &repo,
        "main",
        "feature",
        "settings.toml",
        "code-font = 'No Such Font'",
        |f| std::sync::Arc::new(f),
    );
    open(&mut review, "section-general");
    assert!(review.bounds("font-missing").is_some());
    review.click("font-reset");
    assert!(review.bounds("font-missing").is_none());
}

#[test]
fn every_setting_has_a_reset_once_it_is_changed() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");
    for (section, change, reset) in [
        ("section-general", "theme-dark", "theme-reset"),
        ("section-general", "size-larger", "size-reset"),
        ("section-keyboard", "layout-vim", "layout-reset"),
        ("section-servers", "start-never", "start-reset"),
        ("section-servers", "server-on:rust", "server-reset:rust"),
    ] {
        open(&mut review, section);
        assert!(review.bounds(reset).is_none(), "{reset}");
        review.click(change);
        review.click(reset);
        assert!(review.bounds(reset).is_none(), "{reset}");
        review.click("settings-done");
    }
}

#[test]
fn language_servers_stop_and_start_with_their_settings() {
    let repo = go_repo();
    let mut review = Review::open(&repo, "main", "feature");
    let ready = |r: &mut Review| status(r, "gopls") == Some(Status::Ready);
    review.wait_until("gopls to be ready", ready);
    open(&mut review, "section-servers");
    review.click("server-on:go");
    assert_eq!(status(&review, "gopls"), None);
    assert_eq!(
        review.config("settings.toml"),
        "[language-servers.go]\nenabled = false\n"
    );
    review.click("server-on:go");
    review.wait_until("gopls to be ready again", ready);
    assert_eq!(review.config("settings.toml"), "");

    review.click("start-never");
    assert_eq!(status(&review, "gopls"), None);
    // What has nothing to do with it leaves a server running.
    review.click("start-always");
    review.wait_until("gopls to be ready again", ready);
    review.click("section-general");
    review.click("theme-dark");
    assert!(ready(&mut review));
}

#[test]
fn a_language_server_runs_from_the_path_in_the_settings() {
    let mut repo = go_repo();
    repo.gopls = None;
    // So that Rust is listed too, whether or not its server is installed.
    repo.write("tool.rs", "fn main() {}\n").commit("tool");
    let mut review = Review::open(&repo, "main", "feature");
    open(&mut review, "section-servers");
    assert!(
        review.bounds("server-path:go").is_none(),
        "only when it is asked for"
    );
    review.wait_until("it to be looked for", |r| {
        r.bounds("server-missing:go")
            .or_else(|| r.bounds("server-found:go"))
            .is_some()
    });
    review.click("server-set-path:go");
    let about = review
        .bounds("server-missing:go")
        .or_else(|| review.bounds("server-found:go"))
        .unwrap();
    assert!(
        review.bounds("server-path:go").unwrap().top() >= about.bottom(),
        "below the text, so it doesn't squeeze it"
    );
    review.click("server-set-path:go");
    assert!(
        review.bounds("server-path:go").is_none(),
        "the same button hides it"
    );
    review.click("server-set-path:go");
    // Another one takes its place, though its row moves.
    review.click("server-set-path:rust");
    assert!(
        review.bounds("server-path:go").is_none() && review.bounds("server-path:rust").is_some()
    );
    review.click("server-set-path:go");
    review.type_text("/nonexistent/gopls");
    review.keys("enter");
    review.wait_until("it to fail", |r| matches!(status(r, "gopls"), Some(Status::Failed(e)) if e.contains("/nonexistent/gopls")));
    review.wait_until("it to be missed", |r| {
        r.bounds("server-missing:go").is_some()
    });

    review.keys("secondary-a backspace");
    review.type_text(gopls().to_str().unwrap());
    assert!(
        matches!(status(&review, "gopls"), Some(Status::Failed(_))),
        "not while it is typed"
    );
    // Closing the dialog saves it.
    review.keys("escape");
    assert!(review.bounds("settings").is_none());
    review.wait_until("gopls to be ready", |r| {
        status(r, "gopls") == Some(Status::Ready)
    });

    open(&mut review, "section-servers");
    review.wait_until("it to be found", |r| r.bounds("server-found:go").is_some());
    review.click("server-reset:go");
    assert_eq!(review.config("settings.toml"), "");
}

#[test]
fn clicking_an_install_command_copies_it() {
    let repo = feature_repo();
    let mut review = Review::open(&repo, "main", "feature");
    open(&mut review, "section-servers");
    // The repository has Rust files, so that is listed whether or not its server is installed.
    assert!(review.bounds("server-row:rust").is_some());
    let servers = bikeshedder::lsp::SERVERS;
    // Those that aren't installed here are listed once asked for, after looking for all.
    let mut done = false;
    for _ in 0..500 {
        done = review.bounds("servers-missing").is_some();
        if done {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
        review.advance(20);
    }
    if !done {
        return; // all of them are
    }
    let missing = |r: &mut Review| {
        servers
            .iter()
            .find(|s| s.key != "rust" && r.bounds(&format!("server-missing:{}", s.key)).is_some())
    };
    assert!(missing(&mut review).is_none());
    review.click("servers-missing");
    let server = missing(&mut review).unwrap();
    review.click(&format!("server-missing:{}", server.key));
    let copied = review.cx.read_from_clipboard().and_then(|c| c.text());
    assert_eq!(copied.as_deref(), Some(server.install()));
}

#[test]
fn servers_wait_for_the_users_word_on_a_fork() {
    let repo = go_repo();
    let ask = "[language-servers]\nstart = 'ask-for-forks'";
    let fork = Platform::fork_of("someone");
    let mut review =
        Review::open_with_config(&repo, "main", "feature", "settings.toml", ask, fork.forge());
    assert_eq!(status(&review, "gopls"), None);
    review.click("allow-servers");
    assert!(review.bounds("servers-held").is_none());
    review.wait_until("gopls to be ready", |r| {
        status(r, "gopls") == Some(Status::Ready)
    });
    drop(review);

    // Not for a branch of the repository, nor by default.
    let review = Review::open_with_config(&repo, "main", "feature", "settings.toml", ask, |f| {
        std::sync::Arc::new(f)
    });
    assert!(status(&review, "gopls").is_some());
    drop(review);
    let mut review = Review::open_with(&repo, "main", "feature", fork.forge());
    assert!(status(&review, "gopls").is_some() && review.bounds("servers-held").is_none());
}

#[test]
fn edits_to_the_settings_apply_when_the_window_gets_the_focus() {
    let repo = feature_repo();
    let mut review = Review::open_with_config(
        &repo,
        "main",
        "feature",
        "settings.toml",
        "theme = 'light'",
        |f| std::sync::Arc::new(f),
    );
    assert!(!is_dark(&review));
    std::fs::write(
        review.data.path().join("config/settings.toml"),
        "theme = 'dark'",
    )
    .unwrap();
    review.cx.deactivate_window();
    review.cx.update(|window, _| window.activate_window());
    review.settle();
    assert!(is_dark(&review));
}
