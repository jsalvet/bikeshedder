use anyhow::{Context as _, Result, anyhow};
use bikeshedder::cli::{self, Arg, Target};
use bikeshedder::ui::app::ReviewApp;
use bikeshedder::ui::reviews::ReviewPicker;
use bikeshedder::{forge, git, instance, session, util};
use gpui::*;
use gpui_component::Root;
use std::path::PathBuf;
use std::sync::Arc;

const USAGE: &str =
    "usage: bs                   list the MRs and PRs waiting for your review, yours or all
       bs <MR/PR number | URL>
       bs --cleanup         remove worktrees of merged or closed MRs
       bs --local <base>..<head>
                            review a local commit range offline (comments stay local)
       bs --keys            print the keyboard shortcuts, as a file to change them with
       bs --version         print the version

Run without arguments to pick a review from a list, with a number from inside a
clone of the project, or with a GitLab MR / GitHub PR URL from anywhere. Uses
your existing `glab` / `gh` login.";

/// Host name `--local` reviews are keyed under (also the first part of their worktree path).
const LOCAL_HOST: &str = "local";

fn main() {
    // gpui warns about each font that isn't installed, which is how we find out which ones are.
    env_logger::Builder::from_env(
        env_logger::Env::default().default_filter_or("warn,gpui::text_system=error"),
    )
    .init();
    if let Err(e) = run() {
        eprintln!("bs: {e:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("-h") | Some("--help") => {
            println!("{USAGE}");
            return Ok(());
        }
        Some("-V") | Some("--version") => {
            println!("bs {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        Some("--cleanup") => return cleanup(),
        Some("--keys") => {
            let keys = bikeshedder::ui::keys::Keymap::load();
            for problem in &keys.problems {
                eprintln!("bs: {problem}");
            }
            print!("{}", keys.to_toml());
            return Ok(());
        }
        _ => {}
    }
    let cwd = std::env::current_dir()?;
    let Some(arg) = args.first() else {
        launch(|cx| open_picker(cwd, cx));
        return Ok(());
    };
    if arg == "--local" {
        let range = args
            .get(1)
            .ok_or_else(|| anyhow!("usage: bs --local <base>..<head>"))?;
        let (base, head) = range
            .split_once("..")
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .unwrap_or((range.clone(), "HEAD".into()));
        let head = if head.is_empty() {
            "HEAD".to_string()
        } else {
            head
        };
        let root = git::repo_root(&cwd).ok_or_else(|| anyhow!("not inside a git repository"))?;
        let main = git::common_repo_root(&root).unwrap_or(root);
        let name = main
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "repo".into());
        let number = u64::from_str_radix(
            &util::short_hash(&format!("{}:{range}", main.display()))[..6],
            16,
        )
        .unwrap_or(0);
        let target = Target {
            kind: cli::ForgeKind::GitLab,
            host: LOCAL_HOST.into(),
            project: name,
            number,
        };
        let forge = Arc::new(forge::local::LocalForge::new(
            target.clone(),
            main.clone(),
            base,
            head,
        ));
        launch(|cx| open_first_review(target, forge, main, None, cx));
        return Ok(());
    }
    let target = match cli::parse_arg(arg)? {
        Arg::Url(t) => t,
        Arg::Number(n) => target_from_repo(&cwd, n)?,
    };

    // One window per MR: if it is already open, focus it instead.
    let address = instance::address(&target.key());
    if instance::focus(&address) {
        eprintln!("{} is already open; focused its window.", target.key());
        return Ok(());
    }
    let listener = listen(&address);

    let forge = forge::connect(&target);
    let clone = session::resolve_clone(&target, &cwd, forge.as_ref())?;
    launch(|cx| open_first_review(target, forge, clone, listener, cx));
    Ok(())
}

fn target_from_repo(cwd: &std::path::Path, number: u64) -> Result<Target> {
    let root = git::repo_root(cwd)
        .ok_or_else(|| anyhow!("not inside a git repository; pass the MR/PR URL instead"))?;
    let remotes = git::remotes(&root);
    let (host, project) = remotes
        .iter()
        .find_map(|(_, url)| cli::parse_remote(url))
        .ok_or_else(|| anyhow!("no usable git remote in {}", root.display()))?;
    Ok(Target {
        kind: cli::kind_for_host(&host),
        host,
        project,
        number,
    })
}

/// Whether to run without showing anything: the `dev` feature's script runner
/// (`BIKESHEDDER_SCRIPT`) works offscreen, so its runs stay out of sight unless
/// `BIKESHEDDER_SHOW=1` asks to watch them.
fn headless() -> bool {
    cfg!(feature = "dev")
        && std::env::var_os("BIKESHEDDER_SCRIPT").is_some()
        && std::env::var_os("BIKESHEDDER_SHOW").is_none_or(|v| v == "0")
}

/// Give the Dock and the app switcher our icon. A bare binary has no bundle to
/// take one from, so macOS would show its generic executable icon.
#[cfg(target_os = "macos")]
fn set_dock_icon() {
    use objc2::{AllocAnyThread, MainThreadMarker};
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let data = objc2_foundation::NSData::with_bytes(include_bytes!("../assets/icon.png"));
    let Some(image) = objc2_app_kit::NSImage::initWithData(objc2_app_kit::NSImage::alloc(), &data)
    else {
        return;
    };
    // SAFETY: called on the main thread with a valid image.
    unsafe {
        objc2_app_kit::NSApplication::sharedApplication(mtm).setApplicationIconImage(Some(&image))
    };
}

/// Run the app, whose first window `open` opens.
fn launch(open: impl FnOnce(&mut App) + 'static) {
    let headless = headless();
    let mut app = gpui_platform::application().with_assets(bikeshedder::ui::icons::Assets);
    if headless {
        // No Dock icon or menu bar on macOS; the window below stays hidden.
        app = app.with_windowing(WindowingRequest::Headless);
    }
    app.run(move |cx: &mut App| {
        gpui_component::init(cx);
        bikeshedder::ui::init(cx);
        open(cx);
        if !headless {
            #[cfg(target_os = "macos")]
            set_dock_icon();
            cx.activate(true);
        }
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
    });
}

fn window_options(title: String, size: Size<Pixels>, cx: &mut App) -> WindowOptions {
    let headless = headless();
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size, cx))),
        // Claude-desktop-style chrome: content runs under a transparent title bar, and the
        // traffic lights sit in the top strip.
        titlebar: Some(TitlebarOptions {
            title: Some(title.into()),
            appears_transparent: true,
            traffic_light_position: Some(point(px(16.), px(16.))),
        }),
        show: !headless,
        focus: !headless,
        // The top strips move the window themselves (`WindowDrag`), so AppKit doesn't delay
        // clicks on header buttons to detect title bar double-clicks.
        app_owns_titlebar_drag: true,
        ..Default::default()
    }
}

/// Open the window that lists reviews to pick one from.
fn open_picker(cwd: PathBuf, cx: &mut App) {
    let opts = window_options("Bikeshedder".into(), size(px(720.), px(520.)), cx);
    let open = cx.open_window(opts, move |window, cx| {
        bikeshedder::ui::sync_theme(window, cx);
        let view = cx.new(|cx| {
            let picker: WeakEntity<ReviewPicker> = cx.entity().downgrade();
            let open = move |target: Target, forge, clone, window: &mut Window, cx: &mut App| {
                let listener = listen(&instance::address(&target.key()));
                let review = open_review(target, forge, clone, listener, cx);
                let (this, picker) = (window.window_handle(), picker.clone());
                cx.spawn(async move |cx| match review.await {
                    // Only now: the app quits with its last window.
                    Ok(_) => {
                        let _ = this.update(cx, |_, window, _| window.remove_window());
                    }
                    Err(e) => {
                        let _ = picker.update(cx, |p, cx| {
                            p.open_failed(format!("Could not open a window: {e:#}"), cx)
                        });
                    }
                })
                .detach();
            };
            ReviewPicker::new(
                Arc::new(forge::listing::Cli),
                cwd,
                std::rc::Rc::new(open),
                window,
                cx,
            )
        });
        cx.new(|cx| Root::new(view, window, cx))
    });
    cx.spawn(async move |_cx| {
        let _window = open.await.unwrap_or_else(|e| no_window(e));
        // Script commands for a review do nothing here.
        #[cfg(feature = "dev")]
        _cx.update(|cx| {
            bikeshedder::ui::dev::run_script(_window.into(), WeakEntity::new_invalid(), cx)
        });
    })
    .detach();
}

/// Let later runs of `bs` reach the window for the review at `address`.
fn listen(address: &std::path::Path) -> Option<instance::Listener> {
    std::fs::create_dir_all(address.parent()?).ok()?;
    instance::Listener::bind(address).ok()
}

/// Open the review that `bs` was run for.
fn open_first_review(
    target: Target,
    forge: Arc<dyn forge::Forge>,
    clone: PathBuf,
    listener: Option<instance::Listener>,
    cx: &mut App,
) {
    let review = open_review(target, forge, clone, listener, cx);
    cx.spawn(async move |_| review.await.unwrap_or_else(|e| no_window(e)))
        .detach();
}

/// Such as over SSH, where there is no desktop to show it on.
fn no_window(e: anyhow::Error) -> ! {
    eprintln!("bs: could not open a window: {e:#}");
    std::process::exit(1);
}

/// Open a review's window. Later runs of `bs` for the same review reach it through `listener`.
fn open_review(
    target: Target,
    forge: Arc<dyn forge::Forge>,
    clone: PathBuf,
    listener: Option<instance::Listener>,
    cx: &mut App,
) -> Task<Result<()>> {
    let title = format!(
        "{} {} — Bikeshedder",
        target.project.rsplit('/').next().unwrap_or(&target.project),
        target.label()
    );
    let address = instance::address(&target.key());
    let opts = WindowOptions {
        // A blur of what's behind the window, which the translucent sidebar lets through.
        window_background: WindowBackgroundAppearance::Blurred,
        ..window_options(title, size(px(1440.), px(920.)), cx)
    };
    // gpui 0.3 opens windows asynchronously: everything that needs the
    // handle runs once the open task resolves.
    let open = cx.open_window(opts, move |window, cx| {
        bikeshedder::ui::sync_theme(window, cx);
        let view = cx.new(|cx| ReviewApp::new(target, forge, clone, window, cx));
        cx.new(|cx| Root::new(view, window, cx).bg(transparent_black()))
    });
    if listener.is_some() {
        cx.on_app_quit(move |_| {
            let _ = std::fs::remove_file(&address);
            async {}
        })
        .detach();
    }
    cx.spawn(async move |cx| {
        let window = open.await?;
        #[cfg(feature = "dev")]
        {
            let _ = cx.update(|cx| {
                let app = window
                    .update(cx, |root, _, _| {
                        root.view()
                            .clone()
                            .downcast::<ReviewApp>()
                            .ok()
                            .map(|e| e.downgrade())
                    })
                    .ok()
                    .flatten();
                if let Some(app) = app {
                    bikeshedder::ui::dev::run_script(window.into(), app, cx);
                }
            });
        }

        // Focus requests from later `bs` invocations for the same MR.
        if let Some(listener) = listener {
            let (tx, mut rx) = futures::channel::mpsc::unbounded::<()>();
            std::thread::spawn(move || {
                listener.listen(|| {
                    let _ = tx.unbounded_send(());
                })
            });
            cx.spawn(async move |cx| {
                use futures::StreamExt as _;
                while rx.next().await.is_some() {
                    cx.update(|cx| {
                        cx.activate(true);
                        let _ = window.update(cx, |_, window, _| window.activate_window());
                    });
                }
            })
            .detach();
        }
        Ok(())
    })
}

/// Remove worktrees whose MR is merged or closed.
fn cleanup() -> Result<()> {
    let root = util::data_dir().join("worktrees");
    let mut removed = 0;
    let mut local = vec![];
    let mut dirs = vec![];
    collect_worktrees(&root, &mut dirs);
    for dir in dirs {
        let rel = util::slashes(dir.strip_prefix(&root).unwrap_or(&dir));
        let mut parts: Vec<&str> = rel.split('/').collect();
        let Some(number) = parts.pop().and_then(|n| n.parse::<u64>().ok()) else {
            continue;
        };
        if parts.len() < 2 {
            continue;
        }
        // `--local` reviews have no server to ask whether they are finished.
        if parts[0] == LOCAL_HOST {
            local.push(dir);
            continue;
        }
        let host = parts[0].replace('_', ":");
        let project = parts[1..].join("/");
        let target = Target {
            kind: cli::kind_for_host(&host),
            host,
            project,
            number,
        };
        let state = forge::connect(&target)
            .mr_state()
            .with_context(|| format!("checking {}", target.key()));
        let result = match state {
            Ok(s) if s == "merged" || s == "closed" => git::common_repo_root(&dir)
                .context("worktree has no repository")
                .and_then(|main| git::remove_worktree(&main, &dir))
                .map(|_| Some(s)),
            Ok(_) => Ok(None),
            Err(e) => Err(e),
        };
        match result {
            Ok(Some(s)) => {
                println!("removed {} ({s})", target.key());
                removed += 1;
            }
            Ok(None) => {}
            Err(e) => eprintln!("skipping {}: {e:#}", dir.display()),
        }
    }
    if removed == 0 {
        println!("nothing to clean up");
    }
    if !local.is_empty() {
        println!(
            "kept {} local review worktree(s); remove one with `git worktree remove <path>`:",
            local.len()
        );
        for dir in local {
            println!("  {}", dir.display());
        }
    }
    Ok(())
}

fn collect_worktrees(dir: &std::path::Path, out: &mut Vec<PathBuf>) {
    if dir.join(".git").exists() {
        out.push(dir.to_path_buf());
        return;
    }
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                collect_worktrees(&e.path(), out);
            }
        }
    }
}
