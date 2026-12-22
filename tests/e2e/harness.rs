//! Headless end-to-end harness: a real git repository on disk, the real `ReviewApp`
//! in a gpui test window, and the platform's real text system, driven through
//! keystrokes and the same entry points the UI uses.

use bikeshedder::cli::{ForgeKind, Target};
use bikeshedder::forge::Forge;
use bikeshedder::forge::local::LocalForge;
use bikeshedder::ui::app::{LoadState, ReviewApp};
use bikeshedder::ui::code_view::{CodeView, Row};
use gpui::{AppContext as _, Entity, TestAppContext, TestDispatcher, VisualTestContext};
use gpui_component::Root;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, MutexGuard};
use tempfile::TempDir;

// ------------------------------------------------------------------ git repo

/// A throwaway git repository with a `main` branch.
pub struct TestRepo {
    dir: TempDir,
    /// The gopls that reviews of this repository run.
    pub gopls: Option<PathBuf>,
}

impl TestRepo {
    pub fn new() -> Self {
        let repo = Self {
            dir: tempfile::tempdir().unwrap(),
            gopls: None,
        };
        repo.git(&["init", "-q", "-b", "main"]);
        repo.git(&["config", "user.email", "e2e@example.com"]);
        repo.git(&["config", "user.name", "e2e"]);
        repo.git(&["config", "commit.gpgsign", "false"]);
        repo
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    pub fn git(&self, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(args)
            .current_dir(self.path())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    pub fn write(&self, rel: &str, contents: &str) -> &Self {
        let p = self.path().join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, contents).unwrap();
        self
    }

    pub fn remove(&self, rel: &str) -> &Self {
        self.git(&["rm", "-q", rel]);
        self
    }

    pub fn rename(&self, from: &str, to: &str) -> &Self {
        self.git(&["mv", from, to]);
        self
    }

    /// Stage everything and commit; returns the new commit's sha.
    pub fn commit(&self, msg: &str) -> String {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", msg]);
        self.git(&["rev-parse", "HEAD"]).trim().to_string()
    }

    pub fn branch(&self, name: &str) -> &Self {
        self.git(&["checkout", "-q", "-b", name]);
        self
    }
}

// ------------------------------------------------------------------ session

/// A gpui test app that shapes text with the platform's real text system and the
/// installed fonts, so layout, wrapping and hit-testing behave as in the app.
pub fn test_app_context() -> TestAppContext {
    #[cfg(target_os = "macos")]
    let text_system = Arc::new(gpui_platform_apple::AppleTextSystem::new());
    // The same text system and fallback font gpui's Linux platform uses.
    #[cfg(target_os = "linux")]
    let text_system = Arc::new(gpui_renderer_wgpu::CosmicTextSystem::new("IBM Plex Sans"));
    // Only the whole platform hands out its text system. It has to outlive the app.
    #[cfg(windows)]
    let text_system = {
        use gpui::Platform as _;
        std::mem::ManuallyDrop::new(gpui_platform_windows::WindowsPlatform::new(false).unwrap())
            .text_system()
    };
    TestAppContext::build_with_text_system(TestDispatcher::new(0), None, text_system)
}

/// Tests share process-wide state (`BIKESHEDDER_DATA_DIR`, gpui thread-locals), so they
/// run one at a time within a process. nextest runs each test in its own process, so
/// there they still run in parallel.
pub static SERIAL: Mutex<()> = Mutex::new(());

/// The review app open on a local commit range.
pub struct Review {
    pub cx: VisualTestContext,
    pub app: Entity<ReviewApp>,
    pub data: Arc<TempDir>,
    _serial: MutexGuard<'static, ()>,
}

impl Review {
    /// Open `bs --local <base>..<head>` on `repo` and wait until it has loaded.
    pub fn open(repo: &TestRepo, base: &str, head: &str) -> Self {
        let review = Self::open_unchecked(repo, base, head);
        review.assert_ready();
        review
    }

    /// Like `open`, with the local forge wrapped by `wrap`, to stand in for a platform.
    pub fn open_with(
        repo: &TestRepo,
        base: &str,
        head: &str,
        wrap: impl FnOnce(LocalForge) -> Arc<dyn Forge>,
    ) -> Self {
        let review = Self::launch_with(
            repo,
            base,
            head,
            Arc::new(tempfile::tempdir().unwrap()),
            wrap,
        );
        review.assert_ready();
        review
    }

    /// Like `open`, but without asserting that loading succeeded.
    pub fn open_unchecked(repo: &TestRepo, base: &str, head: &str) -> Self {
        Self::launch(repo, base, head, Arc::new(tempfile::tempdir().unwrap()))
    }

    /// Like `open`, with `keys` as the user's `keys.toml`.
    pub fn open_with_keys(repo: &TestRepo, base: &str, head: &str, keys: &str) -> Self {
        Self::open_with_config(repo, base, head, "keys.toml", keys, |f| Arc::new(f))
    }

    /// Like `open_with`, with `text` as the user's `file`.
    pub fn open_with_config(
        repo: &TestRepo,
        base: &str,
        head: &str,
        file: &str,
        text: &str,
        wrap: impl FnOnce(LocalForge) -> Arc<dyn Forge>,
    ) -> Self {
        let data = Arc::new(tempfile::tempdir().unwrap());
        std::fs::create_dir(data.path().join("config")).unwrap();
        std::fs::write(data.path().join("config").join(file), text).unwrap();
        let review = Self::launch_with(repo, base, head, data, wrap);
        review.assert_ready();
        review
    }

    /// The user's `file`, as the app wrote it.
    pub fn config(&self, file: &str) -> String {
        std::fs::read_to_string(self.data.path().join("config").join(file)).unwrap_or_default()
    }

    /// Close this window and open the review again with the same app data, as if the
    /// user quit and ran `bs --local` once more.
    pub fn reopen(self, repo: &TestRepo, base: &str, head: &str) -> Self {
        let data = self.data.clone();
        drop(self);
        let review = Self::launch(repo, base, head, data);
        review.assert_ready();
        review
    }

    fn assert_ready(&self) {
        self.read(|app| match &app.state {
            LoadState::Ready => {}
            LoadState::Loading(m) => panic!("review still loading: {m}"),
            LoadState::Failed(m) => panic!("review failed to load: {m}"),
        });
    }

    fn launch(repo: &TestRepo, base: &str, head: &str, data: Arc<TempDir>) -> Self {
        Self::launch_with(repo, base, head, data, |f| Arc::new(f))
    }

    fn launch_with(
        repo: &TestRepo,
        base: &str,
        head: &str,
        data: Arc<TempDir>,
        wrap: impl FnOnce(LocalForge) -> Arc<dyn Forge>,
    ) -> Self {
        let serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: tests are serialized by `SERIAL`, and gpui's test dispatcher runs
        // all tasks on this thread, so nothing reads the environment concurrently.
        unsafe {
            // The real path, as in use: macOS reaches its temporary folder through a symlink.
            std::env::set_var(
                "BIKESHEDDER_DATA_DIR",
                bikeshedder::util::canonicalize(data.path()).unwrap(),
            );
            // Never the developer's own shortcuts.
            std::env::set_var("BIKESHEDDER_CONFIG_DIR", data.path().join("config"));
            std::env::set_var(
                "BIKESHEDDER_GOPLS",
                repo.gopls.as_deref().unwrap_or(Path::new("")),
            );
        }

        let cx = test_app_context();
        cx.update(|cx| {
            gpui_component::init(cx);
            bikeshedder::ui::init(cx);
        });

        let target = Target {
            kind: ForgeKind::GitLab,
            host: "local".into(),
            project: "e2e".into(),
            number: 1,
        };
        let forge = wrap(LocalForge::new(
            target.clone(),
            repo.path().to_path_buf(),
            base.into(),
            head.into(),
        ));
        let clone: PathBuf = repo.path().to_path_buf();
        let mut app_cx = cx.clone();
        let window = app_cx.add_window(|window, cx: &mut gpui::Context<Root>| {
            let view = cx.new(|cx| ReviewApp::new(target, forge, clone, window, cx));
            Root::new(view, window, cx)
        });
        let mut vcx = VisualTestContext::from_window(window.into(), &cx);
        // The size the app opens at (see `launch` in main.rs).
        vcx.simulate_resize(gpui::size(gpui::px(1440.), gpui::px(920.)));
        vcx.run_until_parked();
        let app = window
            .update(&mut vcx, |root, _, _| {
                root.view().clone().downcast::<ReviewApp>().ok()
            })
            .unwrap()
            .expect("root view is ReviewApp");
        let mut review = Self {
            cx: vcx,
            app,
            data,
            _serial: serial,
        };
        // Changes take effect at once; the tests of the motion turn it back on.
        review.app.update(&mut review.cx, |a, _| a.animate = false);
        review.settle();
        review
    }

    /// Let files, threads and the comment box slide, as in the app.
    pub fn animate(&mut self) {
        self.app.update(&mut self.cx, |a, _| a.animate = true);
    }

    /// Run all pending work and draw a frame, as the real window would.
    pub fn settle(&mut self) {
        self.cx.run_until_parked();
        self.cx.update(|window, cx| window.draw(cx).clear(cx));
        self.cx.run_until_parked();
    }

    /// Let time pass (debounces, polling) and run whatever became due.
    pub fn advance(&mut self, ms: u64) {
        self.cx
            .executor()
            .advance_clock(std::time::Duration::from_millis(ms));
        self.settle();
    }

    /// Let animations run to their end.
    pub fn finish_animations(&mut self) {
        self.advance(250);
        self.settle();
    }

    /// Keep the app running until `done` holds. Some work (repo search) runs on real
    /// threads, so this also gives them wall-clock time.
    pub fn wait_until(&mut self, what: &str, mut done: impl FnMut(&mut Self) -> bool) {
        for _ in 0..200 {
            if done(self) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
            self.advance(50);
        }
        panic!("timed out waiting for {what}");
    }

    /// Where the element tagged with `debug_selector(selector)` was drawn in the last
    /// frame, or `None` if it is not on screen.
    pub fn bounds(&mut self, selector: &str) -> Option<gpui::Bounds<gpui::Pixels>> {
        let selector: &'static str = Box::leak(selector.to_string().into_boxed_str());
        self.cx.debug_bounds(selector)
    }

    /// Click the centre of the element tagged with `debug_selector(selector)`.
    pub fn click(&mut self, selector: &str) {
        let bounds = self
            .bounds(selector)
            .unwrap_or_else(|| panic!("`{selector}` is not on screen"));
        self.cx
            .simulate_click(bounds.center(), gpui::Modifiers::none());
        self.settle();
    }

    /// Move the mouse over the element tagged `selector` and wait `ms` (hover delays).
    pub fn hover(&mut self, selector: &str, ms: u64) {
        let bounds = self
            .bounds(selector)
            .unwrap_or_else(|| panic!("`{selector}` is not on screen"));
        self.cx
            .simulate_mouse_move(bounds.center(), None, gpui::Modifiers::none());
        self.advance(ms);
    }

    /// Press the left button on the element tagged `selector`, move by `dx`, release.
    pub fn drag(&mut self, selector: &str, dx: gpui::Pixels) {
        self.drag_by(selector, dx, gpui::px(0.));
    }

    /// Like [`Self::drag`], in both directions.
    pub fn drag_by(&mut self, selector: &str, dx: gpui::Pixels, dy: gpui::Pixels) {
        let bounds = self
            .bounds(selector)
            .unwrap_or_else(|| panic!("`{selector}` is not on screen"));
        let (from, to) = (
            bounds.center(),
            gpui::point(bounds.center().x + dx, bounds.center().y + dy),
        );
        let left = Some(gpui::MouseButton::Left);
        self.cx
            .simulate_mouse_down(from, gpui::MouseButton::Left, gpui::Modifiers::none());
        self.cx
            .simulate_mouse_move(to, left, gpui::Modifiers::none());
        self.cx
            .simulate_mouse_up(to, gpui::MouseButton::Left, gpui::Modifiers::none());
        self.settle();
    }

    /// Turn the mouse wheel over the element tagged `selector`, by `dy` pixels (positive scrolls down).
    pub fn scroll_over(&mut self, selector: &str, dy: f32) {
        let bounds = self
            .bounds(selector)
            .unwrap_or_else(|| panic!("`{selector}` is not on screen"));
        self.cx.simulate_event(gpui::ScrollEvent {
            position: bounds.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(-dy))),
            ..Default::default()
        });
        self.settle();
    }

    /// Type keystrokes into the focused element, e.g. `"alt-down"` or `"secondary-shift-f"`
    /// (`secondary` is ⌘ on macOS and Ctrl elsewhere).
    pub fn keys(&mut self, keystrokes: &str) {
        self.cx.simulate_keystrokes(keystrokes);
        self.settle();
    }

    /// Insert text into the focused input.
    pub fn type_text(&mut self, text: &str) {
        self.cx.simulate_input(text);
        self.settle();
    }

    pub fn read<R>(&self, f: impl FnOnce(&ReviewApp) -> R) -> R {
        let app = self.app.clone();
        self.cx.read(|cx| f(app.read(cx)))
    }

    pub fn view(&self) -> Entity<CodeView> {
        self.read(|app| app.active_view()).expect("an active view")
    }

    pub fn read_view<R>(&self, f: impl FnOnce(&CodeView) -> R) -> R {
        let view = self.view();
        self.cx.read(|cx| f(view.read(cx)))
    }

    /// Paths of the changed files, in display order.
    pub fn changed_files(&self) -> Vec<String> {
        self.read(|app| {
            app.diff()
                .map(|d| d.files.iter().map(|f| f.diff.path().to_string()).collect())
                .unwrap_or_default()
        })
    }

    /// Diff lines of the active view as `"+ text"`, `"- text"` or `"  text"`.
    pub fn diff_lines(&self, path: &str) -> Vec<String> {
        let file = self
            .changed_files()
            .iter()
            .position(|p| p == path)
            .unwrap_or_else(|| panic!("{path} is not in the diff"));
        self.read_view(|v| {
            v.rows
                .iter()
                .filter_map(|r| match r {
                    Row::Line(l) if l.file == file => {
                        let sign = match (l.old, l.new) {
                            (None, Some(_)) => '+',
                            (Some(_), None) => '-',
                            _ => ' ',
                        };
                        Some(format!("{sign} {}", l.text.as_str().trim_end_matches('\n')))
                    }
                    _ => None,
                })
                .collect()
        })
    }

    /// The marked words of each changed line in the active view, as `"+ word"` or `"- word"`.
    pub fn changed_words(&self) -> Vec<String> {
        self.read_view(|v| {
            let lines = v
                .rows
                .iter()
                .filter_map(|r| if let Row::Line(l) = r { Some(l) } else { None });
            lines
                .flat_map(|l| {
                    let sign = if l.new.is_some() { '+' } else { '-' };
                    l.changed
                        .iter()
                        .flat_map(|c| c.iter())
                        .map(move |r| format!("{sign} {}", &l.text.as_str()[r.clone()]))
                })
                .collect()
        })
    }

    /// Index of the first row of the view that is the header of `path`.
    pub fn header_row(&self, path: &str) -> usize {
        let file = self.changed_files().iter().position(|p| p == path).unwrap();
        self.read_view(|v| {
            v.rows
                .iter()
                .position(|r| matches!(r, Row::FileHeader(f) if *f == file))
        })
        .unwrap()
    }

    /// Index of the row showing the given new-side line of `path`.
    pub fn line_row(&self, path: &str, new_line: u32) -> usize {
        let file = self.changed_files().iter().position(|p| p == path).unwrap();
        self.read_view(|v| {
            v.rows.iter().position(
                |r| matches!(r, Row::Line(l) if l.file == file && l.new == Some(new_line)),
            )
        })
        .unwrap_or_else(|| panic!("{path}:{new_line} is not shown"))
    }

    /// Re-fetch comments and MR state now, as ⌘R does.
    pub fn refresh(&mut self) {
        self.app
            .update(&mut self.cx, |app, cx| app.refresh(true, cx));
        self.settle();
    }

    /// The local forge's comment database, as written to disk.
    pub fn local_db(&self) -> serde_json::Value {
        let dir = self.data.path().join("local");
        let file = std::fs::read_dir(&dir)
            .ok()
            .and_then(|mut d| d.next())
            .map(|e| e.unwrap().path());
        file.map(|f| serde_json::from_slice(&std::fs::read(f).unwrap()).unwrap())
            .unwrap_or(serde_json::Value::Null)
    }
}

impl Drop for Review {
    fn drop(&mut self) {
        self.cx.update(|_, cx| cx.quit());
        self.cx.run_until_parked();
    }
}
