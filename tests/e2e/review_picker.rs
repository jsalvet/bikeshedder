//! The window `bs` opens without arguments, on stand-ins for GitHub and GitLab.

use crate::harness::{SERIAL, TestRepo, test_app_context};
use bikeshedder::cli::{ForgeKind, Target};
use bikeshedder::forge::Forge;
use bikeshedder::forge::local::LocalForge;
use bikeshedder::forge::source::{
    Limit, ListResult, Renamed, ReviewList, ReviewSource, ReviewSummary, SourceError,
};
use bikeshedder::instance;
use bikeshedder::store::Store;
use bikeshedder::ui::review_picker::ReviewPicker;
use bikeshedder::util::canonicalize;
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
struct FakeSource {
    hosts: Arc<Mutex<HashMap<ForgeKind, Result<Vec<String>, SourceError>>>>,
    /// By host and list, that of projects without saying which.
    lists: Arc<Mutex<HashMap<(String, ReviewList), Result<ListResult, SourceError>>>>,
    /// What they were asked: the list and the host.
    asked: Arc<Mutex<Vec<(ReviewList, String)>>>,
    /// What becomes of acme/app's reviews, by number.
    states: Arc<Mutex<HashMap<u64, Result<&'static str, &'static str>>>>,
    /// Where projects are cloned from.
    origin: Arc<Mutex<PathBuf>>,
    /// Projects on GitHub that were renamed.
    renamed: Arc<Mutex<Vec<Renamed>>>,
}

impl FakeSource {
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
    fn unusable(&self, kind: ForgeKind, problem: SourceError) {
        self.hosts.lock().unwrap().insert(kind, Err(problem));
    }
    fn answer(&self, host: &str, reviews: &[ReviewSummary]) {
        self.answer_list(ReviewList::ForReview, host, reviews);
    }
    fn answer_list(&self, list: ReviewList, host: &str, reviews: &[ReviewSummary]) {
        self.lists.lock().unwrap().insert(
            (host.into(), list),
            Ok(ListResult {
                reviews: reviews.to_vec(),
                ..Default::default()
            }),
        );
    }
    /// What was asked since the last time.
    fn take_asked(&self) -> Vec<(ReviewList, String)> {
        let mut asked = std::mem::take(&mut *self.asked.lock().unwrap());
        // They are asked at the same time.
        asked.sort_by_key(|(list, host)| {
            let rank = match list {
                ReviewList::ForReview => 0,
                ReviewList::Mine => 1,
                ReviewList::Projects(_) => 2,
                ReviewList::Member => 3,
            };
            (rank, host.clone())
        });
        asked
    }
    fn fail(&self, host: &str, problem: SourceError) {
        self.lists
            .lock()
            .unwrap()
            .insert((host.into(), ReviewList::ForReview), Err(problem));
    }
}

impl ReviewSource for FakeSource {
    fn hosts(&self, kind: ForgeKind) -> Result<Vec<String>, SourceError> {
        self.hosts
            .lock()
            .unwrap()
            .get(&kind)
            .cloned()
            .unwrap_or(Err(SourceError::NotInstalled))
    }
    fn list(&self, _: ForgeKind, host: &str, list: &ReviewList) -> Result<ListResult, SourceError> {
        self.asked.lock().unwrap().push((list.clone(), host.into()));
        let list = match list {
            ReviewList::Projects(_) => ReviewList::Projects(vec![]),
            list => list.clone(),
        };
        self.lists
            .lock()
            .unwrap()
            .get(&(host.into(), list))
            .cloned()
            .unwrap_or(Ok(ListResult::default()))
    }
    fn renamed(&self, kind: ForgeKind, _: &str, projects: &[String]) -> Vec<Renamed> {
        let renamed = self.renamed.lock().unwrap();
        renamed
            .iter()
            .filter(|r| kind == ForgeKind::GitHub && projects.contains(&r.old))
            .cloned()
            .collect()
    }
    fn connect(&self, target: &Target) -> Arc<dyn Forge> {
        let local = LocalForge::new(
            target.clone(),
            self.origin.lock().unwrap().clone(),
            "main".into(),
            "main".into(),
        );
        match self.states.lock().unwrap().get(&target.number) {
            Some(state) => crate::viewed::Platform::in_state(*state).forge()(local),
            None => Arc::new(local),
        }
    }
}

fn review(
    host: &str,
    project: &str,
    number: u64,
    title: &str,
    author: &str,
    days: i64,
) -> ReviewSummary {
    let kind = if host == GITHUB {
        ForgeKind::GitHub
    } else {
        ForgeKind::GitLab
    };
    ReviewSummary {
        target: Target {
            kind,
            host: host.into(),
            project: project.into(),
            number,
        },
        title: title.into(),
        author: author.into(),
        source_branch: format!("branch-{number}"),
        target_branch: "main".into(),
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
    fn open(source: &FakeSource) -> Self {
        let data = Arc::new(tempfile::tempdir().unwrap());
        let dir = data.path().to_path_buf();
        Self::open_in(source, &dir, data)
    }

    /// Run `bs` in `cwd`, with the app's data from another run.
    fn open_in(source: &FakeSource, cwd: &Path, data: Arc<TempDir>) -> Self {
        let mut picker = Self::launch(source, cwd, data);
        picker.settle();
        picker
    }

    /// Like `open_in`, before anything has answered.
    fn launch(source: &FakeSource, cwd: &Path, data: Arc<TempDir>) -> Self {
        let serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: as in the harness, one test runs at a time and all its tasks on this thread.
        unsafe {
            std::env::set_var("BIKESHEDDER_DATA_DIR", canonicalize(data.path()).unwrap());
            std::env::set_var("BIKESHEDDER_CONFIG_DIR", data.path().join("config"));
        }
        let cx = test_app_context();
        cx.update(|cx| {
            gpui_component::init(cx);
            bikeshedder::ui::init(cx);
        });
        let opened = Rc::new(RefCell::new(vec![]));
        let (services, cwd, log) = (Arc::new(source.clone()), cwd.to_path_buf(), opened.clone());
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
    /// Press a key and draw, before anything in the background gets to run.
    fn press(&mut self, key: &'static str) {
        let key = gpui::Keystroke::parse(key).unwrap();
        self.cx.update(|window, cx| {
            window.dispatch_keystroke(key, cx);
        });
        self.cx.update(|window, cx| window.draw(cx).clear(cx));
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
    /// What the list shows, but for which projects have no clone.
    fn lines(&self) -> Vec<String> {
        self.notes()
            .into_iter()
            .map(|l| l.replace(" (not cloned)", ""))
            .collect()
    }
    fn notes(&self) -> Vec<String> {
        self.cx.read(|cx| self.picker.read(cx).lines(cx))
    }
    fn has(&mut self, selector: &'static str) -> bool {
        self.cx.debug_bounds(selector).is_some()
    }
    /// ListResult the dialog that asks for a folder.
    fn choose(&mut self, folder: &Path) {
        assert!(self.cx.did_prompt_for_paths());
        let folder = folder.to_path_buf();
        self.cx
            .simulate_path_prompt_response(|_| Some(vec![folder]));
        self.settle();
    }
    fn projects(&self) -> Vec<String> {
        Store::load()
            .clones
            .into_keys()
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect()
    }
    fn selected(&self) -> String {
        self.read(|p| p.selected().map(|t| t.key()))
            .unwrap_or_default()
    }
    fn problems(&self) -> Vec<String> {
        self.cx.read(|cx| self.picker.read(cx).problems(cx))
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
fn busy() -> FakeSource {
    let p = FakeSource::both();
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
    let mut picker = Picker::open_in(&busy(), repo.path(), Arc::new(tempfile::tempdir().unwrap()));
    picker.click("list-for-review");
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
        ("branch-7", "acme/lib#7"),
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
    picker.click("list-for-review");
    assert_eq!(picker.selected(), "gitlab.example.com/pay/core!42");
    picker.keys("down down down down");
    assert_eq!(picker.selected(), "github.com/acme/lib!7");
    picker.keys("up up up up");
    picker.keys("enter");
    assert_eq!(
        picker.opened(),
        [(
            "gitlab.example.com/pay/core!42".to_string(),
            canonicalize(repo.path()).unwrap()
        )]
    );
}

#[test]
fn rows_say_the_project_unless_all_have_the_same() {
    let source = busy_lists();
    let details = |picker: &Picker| {
        picker.cx.read(|cx| {
            let picker = picker.picker.read(cx);
            let reviews = picker.reviews();
            reviews.map(|r| picker.details(r, cx)).collect::<Vec<_>>()
        })
    };
    let status = |picker: &Picker| picker.read(|p| p.status(None).to_string());
    let repo = clone_of("git@github.com:acme/app.git");
    let data = || Arc::new(tempfile::tempdir().unwrap());
    let mut picker = Picker::open_in(&source, repo.path(), data());
    assert_eq!(details(&picker), ["#140  ·  me", "#99  ·  eve"]);
    assert_eq!(status(&picker), "2 reviews in acme/app");
    picker.keys("secondary-2");
    assert_eq!(
        details(&picker)[..2],
        ["acme/app#128  ·  ada", "pay/core!42  ·  bob  ·  not cloned"]
    );
    assert_eq!(status(&picker), "3 reviews");
    drop(picker);

    // The list has the reviews of the fork and of what it was forked from.
    let fork = clone_of("git@github.com:me/app.git");
    fork.git(&["remote", "add", "upstream", "https://github.com/acme/app"]);
    let picker = Picker::open_in(&source, fork.path(), data());
    assert_eq!(details(&picker)[0], "acme/app#140  ·  me");
    assert_eq!(status(&picker), "2 reviews");
}

#[test]
fn a_pasted_url_opens_its_review() {
    let repo = clone_of("git@github.com:acme/app.git");
    let open = || Picker::open_in(&busy(), repo.path(), Arc::new(tempfile::tempdir().unwrap()));
    let url = "https://github.com/acme/app/pull/12";
    let mut picker = open();
    picker
        .cx
        .write_to_clipboard(gpui::ClipboardItem::new_string(format!("{url}/files\n")));
    picker.keys("secondary-v");
    assert_eq!(picker.opened()[0].0, "github.com/acme/app!12");
    drop(picker);

    // Typed, there may be more of the number to come.
    let mut picker = open();
    for c in url.chars() {
        picker.type_text(&c.to_string());
    }
    assert!(picker.opened().is_empty());
    assert_eq!(
        picker.placeholder(),
        ("acme/app#12".into(), "Press Enter to open it".into())
    );
    picker.keys("enter");
    assert_eq!(picker.opened()[0].0, "github.com/acme/app!12");
}

#[test]
fn says_which_keys_do_something() {
    let mut picker = Picker::open(&busy());
    let hints = |picker: &Picker| {
        let hints = picker.read(|p| p.key_hints());
        hints
            .into_iter()
            .map(|(key, what)| format!("{key} {what}"))
            .collect::<Vec<_>>()
    };
    assert_eq!(hints(&picker), ["↑ ↓ Select", "Enter Open", "Esc Close"]);
    picker.type_text("nothing like it");
    assert_eq!(hints(&picker), ["Esc Clear"]);
    picker.keys("escape enter");
    assert_eq!(hints(&picker), ["Enter Clone", "Esc Cancel"]);
}

#[test]
fn a_click_opens_a_review() {
    let repo = clone_of("git@github.com:acme/app.git");
    let mut picker = Picker::open_in(&busy(), repo.path(), Arc::new(tempfile::tempdir().unwrap()));
    picker.click("list-for-review");
    picker.click("review:github.com/acme/app!128");
    assert_eq!(picker.opened()[0].0, "github.com/acme/app!128");
}

#[test]
fn a_review_that_is_open_gets_the_focus() {
    let repo = clone_of("git@github.com:acme/app.git");
    let mut picker = Picker::open_in(&busy(), repo.path(), Arc::new(tempfile::tempdir().unwrap()));
    picker.click("list-for-review");
    let address = instance::address("github.com/acme/app!128");
    std::fs::create_dir_all(address.parent().unwrap()).unwrap();
    let window = instance::Listener::bind(&address).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || window.listen(|| tx.send(()).unwrap()));
    picker.keys("enter");
    rx.recv_timeout(std::time::Duration::from_secs(5))
        .expect("its window is asked to come to the front");
    assert!(picker.opened().is_empty());
    assert!(picker.is_closed());
}

/// Stand in for the window of a review, and say when it is asked to come to the front.
fn window_of(key: &str) -> std::sync::mpsc::Receiver<()> {
    let address = instance::address(key);
    std::fs::create_dir_all(address.parent().unwrap()).unwrap();
    let window = instance::Listener::bind(&address).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || window.listen(|| tx.send(()).unwrap()));
    rx
}

#[test]
fn a_review_that_was_opened_while_its_clone_was_made_gets_the_focus() {
    let origin = TestRepo::new();
    origin.write("a.txt", "a\n").commit("base");
    let clone = clone_of("git@github.com:acme/app.git");
    let source = busy();
    *source.origin.lock().unwrap() = origin.path().to_path_buf();
    for choose in [false, true] {
        let mut picker = Picker::open(&source);
        picker.keys("enter");
        assert!(picker.has("clone"));
        let focused = window_of("github.com/acme/app!128");
        if choose {
            picker.click("clone-choose");
            picker.choose(clone.path());
        } else {
            picker.click("clone");
        }
        focused
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("its window is asked to come to the front");
        assert!(picker.opened().is_empty(), "it gets no second one");
        assert!(picker.is_closed());
    }
}

#[test]
fn a_clone_from_before_its_project_was_renamed_is_used() {
    let source = busy_lists();
    *source.renamed.lock().unwrap() = vec![Renamed {
        old: "initech/app".into(),
        new: "acme/app".into(),
    }];
    let repo = clone_of("git@github.com:initech/app.git");
    let path = canonicalize(repo.path()).unwrap();
    let data = || Arc::new(tempfile::tempdir().unwrap());

    let mut picker = Picker::open_in(&source, repo.path(), data());
    assert_eq!(
        picker.notes(),
        [
            "initech/app#140 My change",
            "initech/app#99 Someone's change"
        ]
    );
    picker.keys("secondary-4");
    assert_eq!(
        picker.lines(),
        [
            "On this computer",
            "initech/app#140 My change",
            "initech/app#99 Someone's change",
            "Not cloned: 1 (closed)"
        ],
        "each once, though the lists have it under its new name"
    );
    picker.keys("enter");
    let opened = |key: &str| [(key.to_string(), path.clone())];
    assert_eq!(picker.opened(), opened("github.com/initech/app!140"));
    drop(picker);

    // One the app doesn't know of until the user chooses it.
    let mut picker = Picker::open(&source);
    picker.keys("enter");
    picker.click("clone-choose");
    picker.choose(repo.path());
    assert_eq!(picker.opened(), opened("github.com/initech/app!128"));
    assert_eq!(picker.projects(), ["github.com/initech/app"]);
}

#[test]
fn changes_saved_at_the_same_time_are_all_kept() {
    // For its data folder.
    let _picker = Picker::open(&FakeSource::both());
    std::thread::scope(|sc| {
        for thread in 0..8 {
            sc.spawn(move || {
                for n in 0..20 {
                    Store::update(|s| {
                        s.mrs.entry(format!("h/{thread}!{n}")).or_default();
                    });
                }
            });
        }
    });
    assert_eq!(Store::load().mrs.len(), 160);
}

#[test]
fn services_stay_when_their_program_does_not_answer() {
    let source = busy();
    let data = Arc::new(tempfile::tempdir().unwrap());
    drop(Picker::open_in(&source, data.path(), data.clone()));
    source.unusable(ForgeKind::GitLab, SourceError::Unreachable);
    let picker = Picker::open_in(&source, data.path(), data.clone());
    assert_eq!(picker.lines().len(), 3);
    assert!(picker.problems().is_empty());
    assert_eq!(Store::load().services.len(), 2);
}

#[test]
fn without_a_clone_it_asks_before_making_one() {
    let origin = TestRepo::new();
    origin.write("a.txt", "a\n").commit("base");
    let source = busy();
    *source.origin.lock().unwrap() = origin.path().to_path_buf();
    let mut picker = Picker::open(&source);

    picker.keys("enter");
    assert!(picker.opened().is_empty());
    picker.keys("escape");
    assert!(!picker.is_closed(), "back to the list");
    picker.keys("enter");
    picker.click("clone-cancel");
    assert!(!picker.data.path().join("clones").exists());

    picker.keys("enter");
    picker.click("clone");
    let clone = canonicalize(picker.data.path())
        .unwrap()
        .join("clones/github.com/acme/app");
    assert!(clone.join(".git").exists());
    assert_eq!(
        picker.opened(),
        [("github.com/acme/app!128".to_string(), clone)]
    );
}

#[test]
fn escape_stops_a_clone_and_goes_back_to_the_list() {
    let origin = TestRepo::new();
    origin.write("a.txt", "a\n").commit("base");
    let source = busy();
    *source.origin.lock().unwrap() = origin.path().to_path_buf();
    let mut picker = Picker::open(&source);
    picker.keys("enter");
    // Without letting the clone run yet.
    picker.press("enter");
    assert!(picker.has("cloning") && picker.has("cloning-cancel"));
    picker.press("x");
    picker.press(if cfg!(target_os = "macos") {
        "cmd-2"
    } else {
        "ctrl-2"
    });
    picker.keys("escape");
    assert!(!picker.is_closed());
    assert!(!picker.has("cloning"));
    assert_eq!(picker.lines().len(), 3, "the list and filter are as before");
    assert!(picker.opened().is_empty() && picker.projects().is_empty());

    // Nothing is in the way of another try.
    picker.keys("enter");
    picker.keys("enter");
    assert_eq!(picker.opened().len(), 1, "{:?}", picker.problems());
}

#[test]
fn escape_clears_the_filter_before_it_closes_the_window() {
    let mut picker = Picker::open(&busy());
    picker.type_text("parser");
    assert_eq!(picker.lines().len(), 1);
    picker.keys("escape");
    assert!(!picker.is_closed());
    assert_eq!(picker.lines().len(), 3);
    picker.type_text("euros");
    assert_eq!(picker.lines().len(), 1, "the field is empty as well");
    picker.keys("escape escape");
    assert!(picker.is_closed());
}

#[test]
fn rows_say_the_host_only_if_several_of_a_kind_are_listed() {
    let source = busy();
    source.signed_in(ForgeKind::GitLab, &[GITLAB, "git.example.org"]);
    let same = review("git.example.org", "pay/core", 42, "Pay out again", "bob", 4);
    source.answer("git.example.org", &[same]);
    let mut picker = Picker::open(&source);
    assert_eq!(
        picker.lines(),
        [
            "acme/app#128 Show moved code",
            "pay/core!42 Pay out in euros (gitlab.example.com) (draft)",
            "pay/core!42 Pay out again (git.example.org)",
            "acme/lib#7 Fix the parser"
        ]
    );
    picker.type_text("example.org");
    assert_eq!(picker.lines().len(), 1, "the filter looks at it too");
}

#[test]
fn a_failed_clone_says_why() {
    let source = busy();
    *source.origin.lock().unwrap() = "/nonexistent/repo".into();
    let mut picker = Picker::open(&source);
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
    let picker = Picker::open(&FakeSource::both());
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
    let source = busy();
    source.signed_in(
        ForgeKind::GitLab,
        &[GITLAB, "git.example.org", "gitlab.com"],
    );
    source.fail("git.example.org", SourceError::Unreachable);
    source.fail("gitlab.com", SourceError::SignedOut);
    source.fail(GITHUB, SourceError::Other("HTTP 502".into()));
    let mut picker = Picker::open(&source);
    assert_eq!(
        picker.lines(),
        ["pay/core!42 Pay out in euros (gitlab.example.com) (draft)"]
    );
    assert_eq!(
        picker.problems(),
        [
            "github.com: HTTP 502",
            "Can’t reach git.example.org.",
            "gitlab.com refused your login. Sign in again with `glab auth login --hostname gitlab.com`."
        ]
    );

    // Looking again finds what works by now.
    source.answer(
        GITHUB,
        &[review(GITHUB, "acme/app", 128, "Show moved code", "ada", 1)],
    );
    source.signed_in(ForgeKind::GitLab, &[GITLAB]);
    picker.click("reviews-refresh");
    assert_eq!(picker.lines().len(), 2);
    assert!(picker.problems().is_empty());
}

#[test]
fn a_service_that_fails_later_keeps_what_it_listed() {
    let source = busy();
    let mut picker = Picker::open(&source);
    source.fail(GITHUB, SourceError::Unreachable);
    picker.keys("secondary-r");
    assert_eq!(picker.lines().len(), 3);
    assert_eq!(picker.problems(), ["Can’t reach github.com."]);
}

#[test]
fn the_selection_stays_while_others_arrive() {
    let source = busy();
    let mut picker = Picker::open(&source);
    picker.keys("down");
    assert_eq!(picker.selected(), "gitlab.example.com/pay/core!42");
    source.answer(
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
    let source = FakeSource::both();
    source.unusable(ForgeKind::GitLab, SourceError::NotInstalled);
    assert!(
        Picker::open(&source).problems().is_empty(),
        "GitHub is all they use"
    );

    let glab = "For GitLab merge requests, install glab and sign in with `glab auth login`.";
    let repo = clone_of("git@gitlab.example.com:pay/core.git");
    let picker = Picker::open_in(&source, repo.path(), Arc::new(tempfile::tempdir().unwrap()));
    assert_eq!(picker.problems(), [glab], "this clone is from GitLab");
    drop(picker);

    source.signed_in(ForgeKind::GitHub, &[]);
    let picker = Picker::open(&source);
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
    let source = FakeSource::both();
    let reviews = vec![review(GITHUB, "acme/app", 1, "One", "ada", 1)];
    source.lists.lock().unwrap().insert(
        (GITHUB.into(), ReviewList::ForReview),
        Ok(ListResult {
            reviews,
            more_than: Some(Limit::Newest(100)),
            partial: Some("SAML enforcement".into()),
        }),
    );
    let picker = Picker::open(&source);
    assert_eq!(
        picker.problems(),
        ["github.com left some out: SAML enforcement"]
    );
    assert_eq!(
        picker.read(|p| p.limits()),
        ["github.com has more than these: the list has the newest 100."],
        "no problem, so not among them"
    );
}

/// `busy`, with one review of the user's own, two in acme/app and one in acme/infra.
fn busy_lists() -> FakeSource {
    let p = busy();
    let mine = review(GITHUB, "acme/app", 140, "My change", "me", 2);
    let other = review(GITHUB, "acme/app", 99, "Someone's change", "eve", 20);
    p.answer_list(ReviewList::Mine, GITHUB, std::slice::from_ref(&mine));
    p.answer_list(
        ReviewList::Projects(vec![]),
        GITHUB,
        &[mine.clone(), other.clone()],
    );
    p.answer_list(
        ReviewList::Member,
        GITHUB,
        &[
            review(GITHUB, "acme/infra", 5, "Bump images", "bot", 4),
            mine,
            other,
        ],
    );
    p
}

/// App data in which `project` is on the user's list, with a clone that is at `path`.
fn data_with(project: &str, path: &Path) -> Arc<TempDir> {
    let data = Arc::new(tempfile::tempdir().unwrap());
    let state = serde_json::json!({ "clones": { project: path } });
    std::fs::write(data.path().join("state.json"), state.to_string()).unwrap();
    data
}

/// The app with the clone of acme/app among the user's projects.
fn with_project(source: &FakeSource) -> (TestRepo, Picker) {
    let repo = clone_of("git@github.com:acme/app.git");
    let data = data_with("github.com/acme/app", repo.path());
    let dir = data.path().to_path_buf();
    let picker = Picker::open_in(source, &dir, data);
    (repo, picker)
}

#[test]
fn switches_to_the_users_own_and_all() {
    let source = busy_lists();
    let (_repo, mut picker) = with_project(&source);
    assert!(
        source
            .take_asked()
            .iter()
            .all(|(list, ..)| *list == ReviewList::ForReview),
        "the others only once they show"
    );

    picker.click("list-mine");
    assert_eq!(picker.lines(), ["acme/app#140 My change"]);
    picker.click("list-all");
    assert_eq!(
        picker.lines(),
        [
            "On this computer",
            "acme/app#140 My change",
            "acme/app#99 Someone's change",
            "Not cloned: 1 (closed)"
        ]
    );
    // Mine from both, then of All the projects from GitHub, where there are any, and the rest from both.
    assert_eq!(source.take_asked().len(), 5);

    picker.click("list-for-review");
    assert_eq!(picker.lines().len(), 3);
    picker.click("list-mine");
    assert_eq!(picker.lines().len(), 1);
    assert!(
        source.take_asked().is_empty(),
        "lists already there aren't asked for again"
    );
}

#[test]
fn shortcuts_switch_and_keep_the_filter() {
    let (_repo, mut picker) = with_project(&busy_lists());
    picker.type_text("someone");
    assert_eq!(picker.placeholder().0, "No reviews match");
    picker.keys("secondary-3");
    assert_eq!(
        picker.lines(),
        ["On this computer", "acme/app#99 Someone's change"]
    );
    picker.keys("secondary-2");
    assert_eq!(picker.placeholder().0, "No reviews match");
    picker.keys("secondary-1 secondary-a backspace");
    assert_eq!(picker.lines().len(), 3);
}

#[test]
fn shortcuts_switch_with_every_layout_of_keys() {
    let source = busy_lists();
    for layout in ["vscode", "jetbrains", "vim"] {
        let data = Arc::new(tempfile::tempdir().unwrap());
        let config = data.path().join("config");
        std::fs::create_dir_all(&config).unwrap();
        // JetBrains has the first and the third for parts of a review's window.
        std::fs::write(config.join("keys.toml"), format!("layout = '{layout}'")).unwrap();
        let cwd = data.path().to_path_buf();
        let mut picker = Picker::open_in(&source, &cwd, data);
        for (keys, lines) in [("secondary-2", 1), ("secondary-3", 4), ("secondary-1", 3)] {
            picker.keys(keys);
            assert_eq!(picker.lines().len(), lines, "{layout}: {keys}");
        }
    }
}

#[test]
fn refreshing_brings_the_other_lists_up_to_date_once_they_show() {
    let source = busy_lists();
    let mut picker = Picker::open(&source);
    picker.keys("secondary-2 secondary-1");
    source.take_asked();
    source.answer_list(ReviewList::Mine, GITHUB, &[]);
    picker.keys("secondary-r");
    assert!(
        source
            .take_asked()
            .iter()
            .all(|(list, ..)| *list == ReviewList::ForReview)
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
    let source = busy_lists();
    let mut picker = Picker::open_in(&source, repo.path(), Arc::new(tempfile::tempdir().unwrap()));
    source.take_asked();
    picker.keys("secondary-4");
    assert_eq!(
        source.take_asked(),
        [
            (
                ReviewList::Projects(vec!["rust-lang/rust".into()]),
                GITHUB.into()
            ),
            (ReviewList::Member, GITHUB.into()),
            (ReviewList::Member, GITLAB.into())
        ]
    );
}

#[test]
fn the_repository_tab_is_there_only_inside_a_clone() {
    let source = busy();
    let mut picker = Picker::open(&source);
    assert!(!picker.has("list-here"));
    picker.keys("secondary-4");
    assert_eq!(picker.lines().len(), 3, "there is no fourth list");
    // Each holds the lock that keeps tests apart.
    drop(picker);

    let open = |url| {
        let repo = clone_of(url);
        let data = Arc::new(tempfile::tempdir().unwrap());
        (Picker::open_in(&source, repo.path(), data), repo)
    };
    let (mut picker, _repo) = open("git@github.com:acme/app.git");
    assert!(picker.has("list-here"));
    assert_eq!(
        picker.placeholder(),
        ("Nothing is open in acme/app".into(), "On github.com".into()),
        "only the service of its project is asked"
    );
    drop(picker);

    let (mut picker, _repo) = open("git@bitbucket.org:acme/app.git");
    assert!(!picker.has("list-here"), "no service has its project");
    assert_eq!(picker.lines().len(), 3, "it starts with those for review");
}

#[test]
fn inside_a_clone_it_starts_with_the_reviews_of_its_project() {
    // A clone of a fork, whose reviews are in the project it was forked from.
    let repo = clone_of("git@github.com:me/app.git");
    repo.git(&["remote", "add", "upstream", "https://github.com/acme/app"]);
    let source = busy_lists();
    source.answer_list(
        ReviewList::Projects(vec![]),
        GITHUB,
        &[
            review(GITHUB, "acme/app", 99, "Someone's change", "eve", 20),
            review(GITHUB, "acme/app", 140, "My change", "me", 2),
        ],
    );
    let data = Arc::new(tempfile::tempdir().unwrap());
    let mut picker = Picker::open_in(&source, repo.path(), data.clone());
    let asked = [(
        ReviewList::Projects(vec!["acme/app".into(), "me/app".into()]),
        GITHUB.to_string(),
    )];
    assert_eq!(source.take_asked(), asked, "and nothing else");
    assert_eq!(
        picker.notes(),
        ["acme/app#140 My change", "acme/app#99 Someone's change"],
        "newest first, and cloned"
    );
    picker.keys("secondary-2");
    assert_eq!(picker.lines().len(), 3, "for review comes second");
    source.take_asked();
    picker.keys("secondary-r");
    assert_eq!(picker.lines().len(), 3, "refreshing stays on the list");
    picker.keys("secondary-1");
    picker.type_text("someone");
    picker.keys("enter");
    assert_eq!(picker.opened()[0].0, "github.com/acme/app!99");
    drop(picker);

    // The next time, with the services known from the start.
    source.take_asked();
    let picker = Picker::open_in(&source, repo.path(), data);
    assert_eq!(source.take_asked(), asked);
    assert_eq!(picker.lines().len(), 2);
}

#[test]
fn all_puts_what_is_cloned_first() {
    let source = busy_lists();
    let (_repo, mut picker) = with_project(&source);
    source.take_asked();
    picker.click("list-all");
    assert_eq!(
        source.take_asked(),
        [
            (ReviewList::Projects(vec!["acme/app".into()]), GITHUB.into()),
            (ReviewList::Member, GITHUB.into()),
            (ReviewList::Member, GITLAB.into())
        ]
    );
    let closed = [
        "On this computer",
        "acme/app#140 My change",
        "acme/app#99 Someone's change",
        "Not cloned: 1 (closed)",
    ];
    assert_eq!(
        picker.lines(),
        closed,
        "each once, though both lists have them"
    );
    assert_eq!(picker.selected(), "github.com/acme/app!140");

    picker.click("not-cloned");
    assert_eq!(
        picker.lines()[3..],
        ["Not cloned: 1", "acme/infra#5 Bump images"]
    );
    // With the keyboard: from the heading down to the review and back up to close it.
    picker.keys("down");
    assert_eq!(picker.selected(), "github.com/acme/infra!5");
    picker.keys("up enter");
    assert_eq!(picker.lines(), closed);
    picker.keys("enter down");
    assert_eq!(
        picker.selected(),
        "github.com/acme/infra!5",
        "the heading stays selected"
    );
    picker.keys("up enter");
    picker.type_text("images");
    assert_eq!(
        picker.lines(),
        ["Not cloned: 1", "acme/infra#5 Bump images"],
        "the filter looks in both"
    );
    picker.keys("enter");
    assert!(
        picker.has("clone-choose"),
        "it opens the one that was found"
    );
}

/// A folder with clones of acme/app and pay/core, and a repository of no project.
fn work() -> TempDir {
    let work = tempfile::tempdir().unwrap();
    for (folder, url) in [
        ("app", "git@github.com:acme/app.git"),
        ("pay/core", "https://gitlab.example.com/pay/core.git"),
        ("notes", "/somewhere/else"),
    ] {
        clone_at(&work.path().join(folder), url);
    }
    work
}

fn clone_at(folder: &Path, url: &str) {
    std::fs::create_dir_all(folder).unwrap();
    bikeshedder::git::git(folder, &["init", "-q"]).unwrap();
    bikeshedder::git::git(folder, &["remote", "add", "origin", url]).unwrap();
}

#[test]
fn without_projects_all_still_lists_everything() {
    let mut picker = Picker::open(&busy_lists());
    picker.click("list-all");
    assert_eq!(
        picker.lines(),
        [
            "Not cloned: 3",
            "acme/app#140 My change",
            "acme/infra#5 Bump images",
            "acme/app#99 Someone's change"
        ]
    );

    let work = work();
    picker.click("reviews-projects");
    picker.click("projects-add");
    picker.choose(work.path());
    assert_eq!(
        picker.projects(),
        ["github.com/acme/app", "gitlab.example.com/pay/core"]
    );
    assert!(
        picker.has("project:github.com/acme/app"),
        "the settings list them"
    );
    picker.keys("escape");
    assert!(!picker.is_closed(), "only the settings close");
    assert_eq!(
        picker.lines(),
        [
            "On this computer",
            "acme/app#140 My change",
            "acme/app#99 Someone's change",
            "Not cloned: 1 (closed)"
        ]
    );
}

#[test]
fn folders_are_watched() {
    let work = work();
    let source = busy_lists();
    let mut picker = Picker::open(&source);
    picker.click("list-all");
    picker.click("reviews-projects");
    picker.click("projects-add");
    picker.choose(work.path());
    picker.click("project-remove:gitlab.example.com/pay/core");
    let data = picker.data.clone();
    drop(picker);

    clone_at(&work.path().join("infra"), "git@github.com:acme/infra.git");
    std::fs::remove_dir_all(work.path().join("app")).unwrap();
    let cwd = data.path().to_path_buf();
    let mut picker = Picker::open_in(&source, &cwd, data);
    assert_eq!(
        picker.projects(),
        ["github.com/acme/infra"],
        "what is new joins, what is gone goes, and what was removed stays so"
    );

    picker.click("reviews-projects");
    picker.click("projects-removed");
    picker.click("project-restore:gitlab.example.com/pay/core");
    assert_eq!(
        picker.projects(),
        ["github.com/acme/infra", "gitlab.example.com/pay/core"]
    );
    let folder = bikeshedder::config::shorten(&canonicalize(work.path()).unwrap());
    picker.click(&format!("folder-remove:{folder}"));
    assert!(picker.projects().is_empty());
    assert!(work.path().join("infra/.git").exists());
}

#[test]
fn a_removed_project_leaves_all_until_it_is_reviewed() {
    let source = busy_lists();
    let (repo, mut picker) = with_project(&source);
    picker.click("list-all");
    picker.click("reviews-projects");
    picker.click("project-remove:github.com/acme/app");
    picker.click("settings-done");
    assert_eq!(
        picker.lines(),
        ["Not cloned: 1", "acme/infra#5 Bump images"]
    );

    // What waits for the user still shows, and opens with the clone it had.
    picker.click("list-for-review");
    assert_eq!(picker.notes()[0], "acme/app#128 Show moved code");
    picker.keys("enter");
    assert_eq!(
        picker.opened(),
        [(
            "github.com/acme/app!128".to_string(),
            repo.path().to_path_buf()
        )]
    );
    assert_eq!(picker.projects(), ["github.com/acme/app"]);
}

/// Put worktrees for these reviews of acme/app where the app keeps them. The first one is merged.
fn with_worktrees(repo: &TestRepo, data: &Path, numbers: &[u64]) -> Vec<PathBuf> {
    let at = |n: &u64| {
        let dir = data.join(format!("worktrees/github.com/acme/app/{n}"));
        bikeshedder::git::ensure_worktree(repo.path(), &dir, "HEAD").unwrap();
        std::fs::write(dir.join("build"), vec![7; 3_000_000]).unwrap();
        dir
    };
    numbers.iter().map(at).collect()
}

#[test]
fn the_settings_list_worktrees_and_clean_up_the_finished_ones() {
    let source = busy();
    source.states.lock().unwrap().extend([
        (1, Ok("merged")),
        (2, Ok("opened")),
        (3, Ok("closed")),
        (4, Err("offline")),
        (5, Ok("closed")),
    ]);
    let (repo, mut picker) = with_project(&source);
    let dirs = with_worktrees(&repo, picker.data.path(), &[1, 2, 3, 4, 5]);
    let exist = || dirs.iter().map(|d| d.exists()).collect::<Vec<_>>();
    // The largest is on top.
    std::fs::write(dirs[1].join("build"), vec![7; 9_000_000]).unwrap();
    let _window = window_of("github.com/acme/app!3");

    picker.click("reviews-projects");
    picker.click("section-disk");
    let mut row = |number| {
        let row = format!("disk:github.com/acme/app!{number}").leak();
        let remove = format!("disk-remove:github.com/acme/app!{number}").leak();
        let top = picker.cx.debug_bounds(row).map(|b| b.origin.y);
        (top, picker.has(remove))
    };
    let (top, _) = row(2);
    for number in [1, 3, 4, 5] {
        let (below, can_remove) = row(number);
        assert!(below > top, "{number}");
        assert_eq!(can_remove, number != 3, "not while its window is open");
    }

    picker.click("disk-clean");
    assert_eq!(
        exist(),
        [false, true, true, true, false],
        "without a question"
    );
    assert!(!picker.has("disk:github.com/acme/app!1") && picker.has("disk:github.com/acme/app!2"));
    picker.click("disk-clean");
    assert_eq!(exist(), [false, true, true, true, false], "none is left");

    // The second click of a double-click, which the row that moved up would get.
    let bin = picker.cx.debug_bounds("disk-remove:github.com/acme/app!2");
    let position = bin.unwrap().center();
    let (button, click_count) = (gpui::MouseButton::Left, 2);
    picker.cx.simulate_event(gpui::MouseDownEvent {
        button,
        position,
        click_count,
        ..Default::default()
    });
    picker.cx.simulate_event(gpui::MouseUpEvent {
        button,
        position,
        click_count,
        ..Default::default()
    });
    picker.settle();
    assert!(dirs[1].exists());

    picker.click("disk-remove:github.com/acme/app!2");
    assert_eq!(exist(), [false, false, true, true, false]);
    assert!(!picker.has("disk:github.com/acme/app!2"));
    assert!(repo.path().join("a.txt").exists());
    assert_eq!(
        repo.git(&["worktree", "list"]).lines().count(),
        3,
        "Git knows that they are gone"
    );
}

#[test]
fn a_worktree_stays_if_its_window_opened_since() {
    let source = busy();
    source.states.lock().unwrap().insert(1, Ok("merged"));
    let (repo, mut picker) = with_project(&source);
    let dirs = with_worktrees(&repo, picker.data.path(), &[1]);
    picker.click("reviews-projects");
    picker.click("section-disk");
    assert!(picker.has("disk-remove:github.com/acme/app!1"));
    let _window = window_of("github.com/acme/app!1");
    picker.click("disk-clean");
    assert!(dirs[0].exists());
    assert!(picker.has("disk:github.com/acme/app!1") && picker.has("settings-note"));
}

#[test]
fn cleaning_up_keeps_a_review_that_is_open_under_another_spelling() {
    let source = busy();
    source.states.lock().unwrap().insert(1, Ok("merged"));
    let (repo, mut picker) = with_project(&source);
    let dirs = with_worktrees(&repo, picker.data.path(), &[1]);
    // Opened from the list, which has the name as GitHub spells it.
    let mut opened = review(GITHUB, "Acme/App", 1, "One", "ada", 1);
    opened.target.host = "GitHub.com".into();
    let _window = window_of(&opened.target.key());
    picker.click("reviews-projects");
    picker.click("section-disk");
    picker.click("disk-clean");
    assert!(!picker.has("disk-remove:github.com/acme/app!1"));
    assert!(dirs[0].exists());
}

#[test]
fn rows_say_which_projects_have_no_clone() {
    let (_repo, picker) = with_project(&busy());
    assert_eq!(
        picker.notes(),
        [
            "acme/app#128 Show moved code",
            "pay/core!42 Pay out in euros (draft) (not cloned)",
            "acme/lib#7 Fix the parser (not cloned)"
        ]
    );
}

#[test]
fn a_clone_from_elsewhere_can_be_chosen_to_open_a_review() {
    let (clone, other) = (
        clone_of("git@github.com:acme/app.git"),
        clone_of("git@github.com:acme/other.git"),
    );
    let mut picker = Picker::open(&busy());
    picker.keys("enter");
    picker.click("clone-choose");
    picker.choose(other.path());
    assert!(picker.has("clone-error"));
    assert!(picker.opened().is_empty() && picker.projects().is_empty());

    picker.click("clone-choose");
    picker.choose(clone.path());
    let path = canonicalize(clone.path()).unwrap();
    assert_eq!(
        picker.opened(),
        [("github.com/acme/app!128".to_string(), path)]
    );
    assert_eq!(
        picker.projects(),
        ["github.com/acme/app"],
        "it is one of their projects now"
    );
}

#[test]
fn says_where_to_sign_in_for_the_projects() {
    let repo = clone_of("git@git.example.org:a/b.git");
    let data = data_with("git.example.org/a/b", repo.path());
    let dir = data.path().to_path_buf();
    let mut picker = Picker::open_in(&busy(), &dir, data);
    assert!(picker.problems().is_empty());
    picker.click("list-all");
    assert_eq!(
        picker.problems(),
        [
            "Some of your projects are on git.example.org. Sign in there with `glab auth login --hostname git.example.org`."
        ]
    );
}

#[test]
fn keys_stay_in_the_settings_while_they_are_open() {
    let mut picker = Picker::open(&busy());
    let before = picker.selected();
    picker.keys("secondary-,");
    picker.click("section-projects");
    picker.keys("down enter");
    assert!(picker.opened().is_empty());
    picker.keys("escape");
    assert_eq!(picker.selected(), before);
    picker.type_text("parser");
    assert_eq!(picker.lines().len(), 1, "the filter has the focus again");
}
