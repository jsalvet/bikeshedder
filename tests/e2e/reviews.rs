//! The window `bs` opens without arguments, on stand-ins for GitHub and GitLab.

use crate::harness::{SERIAL, TestRepo, test_app_context};
use bikeshedder::cli::{ForgeKind, Target};
use bikeshedder::forge::Forge;
use bikeshedder::forge::listing::{Answer, List, Listed, Problem, Services};
use bikeshedder::forge::local::LocalForge;
use bikeshedder::instance;
use bikeshedder::ui::reviews::ReviewPicker;
use gpui::{AppContext as _, Entity, VisualTestContext};
use gpui_component::Root;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard};
use tempfile::TempDir;

const GITHUB: &str = "github.com";
const GITLAB: &str = "gitlab.example.com";

/// What the services answer, which a test can change.
#[derive(Clone, Default)]
struct Platforms {
    hosts: Arc<Mutex<HashMap<ForgeKind, Result<Vec<String>, Problem>>>>,
    lists: Arc<Mutex<HashMap<(String, List), Result<Answer, Problem>>>>,
    /// What they were asked: the list, the host and the projects of the clone.
    asked: Arc<Mutex<Vec<(List, String, Vec<String>)>>>,
    /// Where projects are cloned from.
    origin: Arc<Mutex<PathBuf>>,
}

impl Platforms {
    /// Signed in to GitHub and one GitLab, with nothing waiting.
    fn both() -> Self {
        let p = Self::default();
        p.signed_in(ForgeKind::GitHub, &[GITHUB]);
        p.signed_in(ForgeKind::GitLab, &[GITLAB]);
        p
    }
    fn signed_in(&self, kind: ForgeKind, hosts: &[&str]) {
        self.hosts
            .lock()
            .unwrap()
            .insert(kind, Ok(hosts.iter().map(|h| h.to_string()).collect()));
    }
    fn unusable(&self, kind: ForgeKind, problem: Problem) {
        self.hosts.lock().unwrap().insert(kind, Err(problem));
    }
    fn answer(&self, host: &str, reviews: &[Listed]) {
        self.answer_list(List::ForReview, host, reviews);
    }
    fn answer_list(&self, list: List, host: &str, reviews: &[Listed]) {
        self.lists.lock().unwrap().insert(
            (host.into(), list),
            Ok(Answer {
                reviews: reviews.to_vec(),
                ..Default::default()
            }),
        );
    }
    /// What was asked since the last time.
    fn take_asked(&self) -> Vec<(List, String, Vec<String>)> {
        std::mem::take(&mut *self.asked.lock().unwrap())
    }
    fn fail(&self, host: &str, problem: Problem) {
        self.lists
            .lock()
            .unwrap()
            .insert((host.into(), List::ForReview), Err(problem));
    }
}

impl Services for Platforms {
    fn hosts(&self, kind: ForgeKind) -> Result<Vec<String>, Problem> {
        self.hosts
            .lock()
            .unwrap()
            .get(&kind)
            .cloned()
            .unwrap_or(Err(Problem::NotInstalled))
    }
    fn list(
        &self,
        list: List,
        _: ForgeKind,
        host: &str,
        here: &[String],
    ) -> Result<Answer, Problem> {
        self.asked
            .lock()
            .unwrap()
            .push((list, host.into(), here.to_vec()));
        self.lists
            .lock()
            .unwrap()
            .get(&(host.into(), list))
            .cloned()
            .unwrap_or(Ok(Answer::default()))
    }
    fn connect(&self, target: &Target) -> Arc<dyn Forge> {
        Arc::new(LocalForge::new(
            target.clone(),
            self.origin.lock().unwrap().clone(),
            "main".into(),
            "main".into(),
        ))
    }
}

fn review(host: &str, project: &str, number: u64, title: &str, author: &str, days: i64) -> Listed {
    let kind = if host == GITHUB {
        ForgeKind::GitHub
    } else {
        ForgeKind::GitLab
    };
    Listed {
        target: Target {
            kind,
            host: host.into(),
            project: project.into(),
            number,
        },
        title: title.into(),
        author: author.into(),
        created_at: chrono::Utc::now() - chrono::Duration::days(days),
        draft: false,
    }
}

struct Picker {
    cx: VisualTestContext,
    picker: Entity<ReviewPicker>,
    /// The reviews it opened, each with its clone.
    opened: Rc<RefCell<Vec<(String, PathBuf)>>>,
    data: Arc<TempDir>,
    _serial: MutexGuard<'static, ()>,
}

impl Picker {
    fn open(platforms: &Platforms) -> Self {
        let data = Arc::new(tempfile::tempdir().unwrap());
        Self::open_in(platforms, &data.path().to_path_buf(), data)
    }

    /// Run `bs` in `cwd`, with the app's data from another run.
    fn open_in(platforms: &Platforms, cwd: &Path, data: Arc<TempDir>) -> Self {
        let mut picker = Self::launch(platforms, cwd, data);
        picker.settle();
        picker
    }

    /// Like `open_in`, before anything has answered.
    fn launch(platforms: &Platforms, cwd: &Path, data: Arc<TempDir>) -> Self {
        let serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: as in the harness, one test runs at a time and all its tasks on this thread.
        unsafe {
            std::env::set_var("BIKESHEDDER_DATA_DIR", data.path().canonicalize().unwrap());
            std::env::set_var("BIKESHEDDER_CONFIG_DIR", data.path().join("config"));
        }
        let cx = test_app_context();
        cx.update(|cx| {
            gpui_component::init(cx);
            bikeshedder::ui::init(cx);
        });
        let opened = Rc::new(RefCell::new(vec![]));
        let (services, cwd, log) = (
            Arc::new(platforms.clone()),
            cwd.to_path_buf(),
            opened.clone(),
        );
        let window = cx
            .clone()
            .add_window(|window, cx: &mut gpui::Context<Root>| {
                let open = Rc::new(
                    move |target: Target, _, clone, _: &mut gpui::Window, _: &mut gpui::App| {
                        log.borrow_mut().push((target.key(), clone))
                    },
                );
                let view = cx.new(|cx| ReviewPicker::new(services, cwd, open, window, cx));
                Root::new(view, window, cx)
            });
        let mut vcx = VisualTestContext::from_window(window.into(), &cx);
        let picker = window
            .update(&mut vcx, |root, _, _| {
                root.view().clone().downcast::<ReviewPicker>().ok()
            })
            .unwrap()
            .expect("root view is ReviewPicker");
        Self {
            cx: vcx,
            picker,
            opened,
            data,
            _serial: serial,
        }
    }

    fn settle(&mut self) {
        self.cx.run_until_parked();
        if !self.is_closed() {
            self.cx.update(|window, cx| window.draw(cx).clear(cx));
            self.cx.run_until_parked();
        }
    }
    fn keys(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.settle();
    }
    fn type_text(&mut self, text: &str) {
        self.cx.simulate_input(text);
        self.settle();
    }
    fn click(&mut self, selector: &str) {
        let selector: &'static str = Box::leak(selector.to_string().into_boxed_str());
        let bounds = self
            .cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("`{selector}` is not on screen"));
        self.cx
            .simulate_click(bounds.center(), gpui::Modifiers::none());
        self.settle();
    }
    fn is_closed(&self) -> bool {
        self.cx.read(|cx| cx.windows().is_empty())
    }
    fn read<R>(&self, f: impl FnOnce(&ReviewPicker) -> R) -> R {
        self.cx.read(|cx| f(self.picker.read(cx)))
    }
    fn lines(&self) -> Vec<String> {
        self.read(|p| p.lines())
    }
    fn selected(&self) -> String {
        self.read(|p| p.selected().map(|t| t.key()))
            .unwrap_or_default()
    }
    fn problems(&self) -> Vec<String> {
        self.read(|p| p.problems())
    }
    /// What stands in for an empty list.
    fn placeholder(&self) -> (String, String) {
        self.read(|p| p.placeholder())
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .unwrap_or_default()
    }
    fn opened(&self) -> Vec<(String, PathBuf)> {
        self.opened.borrow().clone()
    }
}

impl Drop for Picker {
    fn drop(&mut self) {
        self.cx.cx.update(|cx| cx.quit());
        self.cx.run_until_parked();
    }
}

/// Three reviews on two services.
fn busy() -> Platforms {
    let p = Platforms::both();
    p.answer(
        GITHUB,
        &[
            review(GITHUB, "acme/app", 128, "Show moved code", "ada", 1),
            review(GITHUB, "acme/lib", 7, "Fix the parser", "grace", 9),
        ],
    );
    let mut draft = review(GITLAB, "pay/core", 42, "Pay out in euros", "bob", 3);
    draft.draft = true;
    p.answer(GITLAB, &[draft]);
    p
}

/// A clone whose `origin` is `url`.
fn clone_of(url: &str) -> TestRepo {
    let repo = TestRepo::new();
    repo.write("a.txt", "a\n").commit("base");
    repo.git(&["remote", "add", "origin", url]);
    repo
}

#[test]
fn lists_every_service_newest_first() {
    let picker = Picker::open(&busy());
    assert_eq!(
        picker.lines(),
        [
            "acme/app#128 Show moved code",
            "pay/core!42 Pay out in euros (draft)",
            "acme/lib#7 Fix the parser"
        ]
    );
    assert_eq!(picker.selected(), "github.com/acme/app!128");
    assert!(picker.problems().is_empty());
}

#[test]
fn the_window_is_there_before_the_answers() {
    let data = Arc::new(tempfile::tempdir().unwrap());
    let mut picker = Picker::launch(&busy(), data.path(), data.clone());
    assert_eq!(
        picker.placeholder(),
        (
            "Looking for reviews…".into(),
            "Checking your gh and glab login…".into()
        )
    );
    picker.settle();
    assert_eq!(picker.lines().len(), 3);

    // The next time, the services are known and needn't be found first.
    drop(picker);
    let picker = Picker::launch(&busy(), data.path(), data.clone());
    assert_eq!(
        picker.placeholder().1,
        "Asking github.com, gitlab.example.com…"
    );
}

#[test]
fn the_project_of_this_clone_comes_first() {
    let repo = clone_of("git@github.com:acme/lib.git");
    let picker = Picker::open_in(&busy(), repo.path(), Arc::new(tempfile::tempdir().unwrap()));
    assert_eq!(picker.lines()[0], "acme/lib#7 Fix the parser");
    assert_eq!(picker.lines()[1], "acme/app#128 Show moved code");
}

#[test]
fn typing_filters_by_everything_a_row_shows() {
    let mut picker = Picker::open(&busy());
    for (query, found) in [
        ("parser", "acme/lib#7"),
        ("128", "acme/app#128"),
        ("!42", "pay/core!42"),
        ("grace", "acme/lib#7"),
        ("code acme", "acme/app#128"),
        ("PAY/CORE", "pay/core!42"),
    ] {
        picker.type_text(query);
        let lines = picker.lines();
        assert!(
            lines.len() == 1 && lines[0].starts_with(found),
            "{query}: {lines:?}"
        );
        picker.keys("secondary-a backspace");
        assert_eq!(picker.lines().len(), 3);
    }
    picker.type_text("nothing like it");
    assert_eq!(picker.placeholder().0, "No reviews match");
    picker.keys("enter");
    assert!(picker.opened().is_empty());
}

#[test]
fn arrows_and_enter_open_a_review() {
    let repo = clone_of("https://gitlab.example.com/pay/core.git");
    let data = Arc::new(tempfile::tempdir().unwrap());
    let mut picker = Picker::open_in(&busy(), repo.path(), data);
    assert_eq!(picker.selected(), "gitlab.example.com/pay/core!42");
    picker.keys("down down down down");
    assert_eq!(picker.selected(), "github.com/acme/lib!7");
    picker.keys("up up up up");
    picker.keys("enter");
    assert_eq!(
        picker.opened(),
        [(
            "gitlab.example.com/pay/core!42".to_string(),
            repo.path().canonicalize().unwrap()
        )]
    );
}

#[test]
fn a_click_opens_a_review() {
    let repo = clone_of("git@github.com:acme/app.git");
    let mut picker = Picker::open_in(&busy(), repo.path(), Arc::new(tempfile::tempdir().unwrap()));
    picker.click("review:github.com/acme/app!128");
    assert_eq!(picker.opened()[0].0, "github.com/acme/app!128");
}

#[test]
fn a_review_that_is_open_gets_the_focus() {
    let repo = clone_of("git@github.com:acme/app.git");
    let mut picker = Picker::open_in(&busy(), repo.path(), Arc::new(tempfile::tempdir().unwrap()));
    let window = instance::Listener::bind(&instance::address("github.com/acme/app!128")).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || window.listen(|| tx.send(()).unwrap()));
    picker.keys("enter");
    rx.recv_timeout(std::time::Duration::from_secs(5))
        .expect("its window is asked to come to the front");
    assert!(picker.opened().is_empty());
    assert!(picker.is_closed());
}

#[test]
fn without_a_clone_it_asks_before_making_one() {
    let origin = TestRepo::new();
    origin.write("a.txt", "a\n").commit("base");
    let platforms = busy();
    *platforms.origin.lock().unwrap() = origin.path().to_path_buf();
    let mut picker = Picker::open(&platforms);

    picker.keys("enter");
    assert!(picker.opened().is_empty());
    picker.keys("escape");
    assert!(!picker.is_closed(), "back to the list");
    picker.keys("enter");
    picker.click("clone-cancel");
    assert!(!picker.data.path().join("clones").exists());

    picker.keys("enter");
    picker.click("clone");
    let clone = picker
        .data
        .path()
        .canonicalize()
        .unwrap()
        .join("clones/github.com/acme/app");
    assert!(clone.join(".git").exists());
    assert_eq!(
        picker.opened(),
        [("github.com/acme/app!128".to_string(), clone)]
    );
}

#[test]
fn a_failed_clone_says_why() {
    let platforms = busy();
    *platforms.origin.lock().unwrap() = "/nonexistent/repo".into();
    let mut picker = Picker::open(&platforms);
    picker.keys("enter");
    picker.keys("enter");
    assert!(picker.opened().is_empty());
    let problems = picker.problems();
    assert!(
        problems[0].starts_with("Could not clone acme/app:"),
        "{problems:?}"
    );
    assert_eq!(picker.lines().len(), 3);
}

#[test]
fn escape_and_close_tab_close_the_window() {
    for key in ["escape", "secondary-w"] {
        let mut picker = Picker::open(&busy());
        picker.keys(key);
        assert!(picker.is_closed(), "{key}");
    }
}

#[test]
fn says_when_nothing_is_waiting() {
    let picker = Picker::open(&Platforms::both());
    assert_eq!(
        picker.placeholder(),
        (
            "Nothing is waiting for your review".into(),
            "On github.com and gitlab.example.com".into()
        )
    );
    assert!(picker.problems().is_empty());
}

#[test]
fn one_service_failing_leaves_the_others() {
    let platforms = busy();
    platforms.signed_in(
        ForgeKind::GitLab,
        &[GITLAB, "git.example.org", "gitlab.com"],
    );
    platforms.fail("git.example.org", Problem::Unreachable);
    platforms.fail("gitlab.com", Problem::SignedOut);
    platforms.fail(GITHUB, Problem::Other("HTTP 502".into()));
    let mut picker = Picker::open(&platforms);
    assert_eq!(picker.lines(), ["pay/core!42 Pay out in euros (draft)"]);
    assert_eq!(
        picker.problems(),
        [
            "github.com: HTTP 502",
            "Can’t reach git.example.org.",
            "gitlab.com refused your login. Sign in again with `glab auth login --hostname gitlab.com`."
        ]
    );

    // Looking again finds what works by now.
    platforms.answer(
        GITHUB,
        &[review(GITHUB, "acme/app", 128, "Show moved code", "ada", 1)],
    );
    platforms.signed_in(ForgeKind::GitLab, &[GITLAB]);
    picker.click("reviews-refresh");
    assert_eq!(picker.lines().len(), 2);
    assert!(picker.problems().is_empty());
}

#[test]
fn a_service_that_fails_later_keeps_what_it_listed() {
    let platforms = busy();
    let mut picker = Picker::open(&platforms);
    platforms.fail(GITHUB, Problem::Unreachable);
    picker.keys("secondary-r");
    assert_eq!(picker.lines().len(), 3);
    assert_eq!(picker.problems(), ["Can’t reach github.com."]);
}

#[test]
fn the_selection_stays_while_others_arrive() {
    let platforms = busy();
    let mut picker = Picker::open(&platforms);
    picker.keys("down");
    assert_eq!(picker.selected(), "gitlab.example.com/pay/core!42");
    platforms.answer(
        GITHUB,
        &[
            review(GITHUB, "acme/app", 130, "Newer", "ada", 0),
            review(GITHUB, "acme/app", 128, "Show moved code", "ada", 1),
        ],
    );
    picker.keys("secondary-r");
    assert_eq!(picker.lines()[0], "acme/app#130 Newer");
    assert_eq!(picker.selected(), "gitlab.example.com/pay/core!42");
}

#[test]
fn a_missing_cli_matters_only_without_the_other() {
    let platforms = Platforms::both();
    platforms.unusable(ForgeKind::GitLab, Problem::NotInstalled);
    assert!(
        Picker::open(&platforms).problems().is_empty(),
        "GitHub is all they use"
    );

    let glab = "For GitLab merge requests, install glab and sign in with `glab auth login`.";
    let repo = clone_of("git@gitlab.example.com:pay/core.git");
    let picker = Picker::open_in(
        &platforms,
        repo.path(),
        Arc::new(tempfile::tempdir().unwrap()),
    );
    assert_eq!(picker.problems(), [glab], "this clone is from GitLab");
    drop(picker);

    platforms.signed_in(ForgeKind::GitHub, &[]);
    let picker = Picker::open(&platforms);
    assert_eq!(picker.placeholder().0, "Couldn’t look for reviews");
    assert_eq!(
        picker.problems(),
        [
            "For GitHub pull requests, sign in with `gh auth login`.",
            glab
        ]
    );
}

#[test]
fn says_when_a_list_is_incomplete() {
    let platforms = Platforms::both();
    let reviews = vec![review(GITHUB, "acme/app", 1, "One", "ada", 1)];
    platforms.lists.lock().unwrap().insert(
        (GITHUB.into(), List::ForReview),
        Ok(Answer {
            reviews,
            more: true,
            partial: Some("SAML enforcement".into()),
        }),
    );
    assert_eq!(
        Picker::open(&platforms).problems(),
        [
            "github.com left some out: SAML enforcement",
            "github.com has more than these: the list has the newest 100."
        ]
    );
}

/// `busy`, with one review of the user's own and everything in their projects.
fn busy_lists() -> Platforms {
    let p = busy();
    let mine = review(GITHUB, "acme/app", 140, "My change", "me", 2);
    let other = review(GITHUB, "acme/app", 99, "Someone's change", "eve", 20);
    p.answer_list(List::Mine, GITHUB, &[mine.clone()]);
    p.answer_list(List::All, GITHUB, &[mine, other]);
    p
}

#[test]
fn switches_to_the_users_own_and_all() {
    let platforms = busy_lists();
    let mut picker = Picker::open(&platforms);
    assert!(
        platforms
            .take_asked()
            .iter()
            .all(|(list, ..)| *list == List::ForReview),
        "the others only once they show"
    );

    picker.click("list-mine");
    assert_eq!(picker.lines(), ["acme/app#140 My change"]);
    picker.click("list-all");
    assert_eq!(
        picker.lines(),
        ["acme/app#140 My change", "acme/app#99 Someone's change"]
    );
    assert_eq!(platforms.take_asked().len(), 4);

    picker.click("list-for-review");
    assert_eq!(picker.lines().len(), 3);
    picker.click("list-mine");
    assert_eq!(picker.lines().len(), 1);
    assert!(
        platforms.take_asked().is_empty(),
        "lists already there aren't asked for again"
    );
}

#[test]
fn shortcuts_switch_and_keep_the_filter() {
    let mut picker = Picker::open(&busy_lists());
    picker.type_text("someone");
    assert_eq!(picker.placeholder().0, "No reviews match");
    picker.keys("secondary-3");
    assert_eq!(picker.lines(), ["acme/app#99 Someone's change"]);
    picker.keys("secondary-2");
    assert_eq!(picker.placeholder().0, "No reviews match");
    picker.keys("secondary-1 secondary-a backspace");
    assert_eq!(picker.lines().len(), 3);
}

#[test]
fn refreshing_brings_the_other_lists_up_to_date_once_they_show() {
    let platforms = busy_lists();
    let mut picker = Picker::open(&platforms);
    picker.keys("secondary-2 secondary-1");
    platforms.take_asked();
    platforms.answer_list(List::Mine, GITHUB, &[]);
    picker.keys("secondary-r");
    assert!(
        platforms
            .take_asked()
            .iter()
            .all(|(list, ..)| *list == List::ForReview)
    );
    picker.keys("secondary-2");
    assert_eq!(
        picker.placeholder(),
        (
            "You have nothing open".into(),
            "On github.com and gitlab.example.com".into()
        )
    );
}

#[test]
fn all_includes_the_project_of_this_clone() {
    let repo = clone_of("git@github.com:rust-lang/rust.git");
    let platforms = busy_lists();
    let mut picker = Picker::open_in(
        &platforms,
        repo.path(),
        Arc::new(tempfile::tempdir().unwrap()),
    );
    platforms.take_asked();
    picker.keys("secondary-3");
    assert_eq!(
        platforms.take_asked(),
        [
            (List::All, GITHUB.into(), vec!["rust-lang/rust".into()]),
            (List::All, GITLAB.into(), vec![])
        ]
    );
}
