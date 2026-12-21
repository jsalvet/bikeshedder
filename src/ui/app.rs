//! The review window: owns MR data, navigation state and all child views.

use super::code_view::{CodeView, Scroll, ViewKind};
use super::finish::FinishReviewModal;
use super::motion::{Ease, Tween, mix};
use super::panel::{Panel, ResultItem};
use super::picker::{Picker, PickerKind};
use super::settings::Settings;
use super::sidebar::Sidebar;
use super::window_controls::{Side, window_controls};
use super::*;
use crate::classify::Level;
use crate::cli::Target;
use crate::forge::{
    Anchor, Discussion, Forge, NewComment, Note, Profile, ReviewOutcome, Snapshot, User,
};
use crate::highlight::{self, LineHighlights};
use crate::lsp::{self, LspClient, Server};
use crate::session::{self, DiffSet, Repo, TextFile};
use crate::settings::{self, StartServers};
use crate::store::Store;
use futures::FutureExt as _;
use futures::future::Shared;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::avatar::Avatar;
use gpui_component::button::ButtonVariants as _;
use gpui_component::hover_card::HoverCard;
use gpui_component::{
    ActiveTheme as _, Sizable as _, WindowExt as _, h_flex, notification::Notification, v_flex,
};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffMode {
    All,
    Since,
}

#[derive(Clone, Debug, PartialEq)]
pub enum LocKind {
    Changes,
    File(PathBuf),
}

#[derive(Clone, Debug)]
pub struct Loc {
    pub kind: LocKind,
    pub line: Option<u32>,
    pub col: Option<usize>,
    pub label: SharedString,
    pub scroll: Option<ListOffset>,
    /// Results list that produced this step: clicking another result from it replaces the step.
    pub source: Option<u64>,
    /// Which page shows this step. Like a browser's history, every step in a file is a page of
    /// its own, so two places in one file can slide side by side; 0 until it is navigated to.
    pub page: u64,
}

impl Loc {
    pub fn changes() -> Self {
        Loc {
            kind: LocKind::Changes,
            line: None,
            col: None,
            label: "Changes".into(),
            scroll: None,
            source: None,
            page: 0,
        }
    }
}

pub struct Tab {
    pub trail: Vec<Loc>,
    pub cursor: usize,
}

impl Tab {
    fn current(&self) -> &Loc {
        &self.trail[self.cursor]
    }
    fn title(&self) -> SharedString {
        self.trail
            .iter()
            .rev()
            .find(|l| l.kind != LocKind::Changes)
            .map(|l| l.label.clone())
            .unwrap_or_else(|| "Changes".into())
    }
}

pub enum LoadState {
    Loading(SharedString),
    Failed(SharedString),
    Ready,
}

/// A forge action on one thread or note that hasn't landed on screen yet.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum PendingOp {
    /// Deleting the note with this id.
    Delete(String),
    /// Resolving or reopening the thread with this id.
    Resolve(String),
}

pub struct ReviewApp {
    pub target: Target,
    pub forge: Arc<dyn Forge>,
    clone_path: PathBuf,
    pub state: LoadState,
    pub repo: Option<Arc<Repo>>,
    /// Outdated threads followed to the current version: id -> (on the new side, line).
    pub outdated_at: Arc<HashMap<String, (bool, u32)>>,
    pub snap: Option<Arc<Snapshot>>,
    pub full: Option<Arc<DiffSet>>,
    pub since: Option<Arc<DiffSet>>,
    /// The head at the user's last review, if any; see `since_baseline`.
    pub baseline: Option<String>,
    /// Counts what makes a running since-last-review comparison outdated, so its result is dropped.
    since_job: u64,
    pub mode: DiffMode,
    /// How much to hide: files of the categories this level covers collapse (and leave the
    /// sidebar), and lines it covers fold in the rest.
    pub noise: Level,
    /// Whether files, threads and the comment box slide open and shut. Tests turn it off
    /// unless they check the motion itself.
    pub animate: bool,
    /// The last level other than Off, for ⌘⇧H to switch back to.
    pub last_noise: Level,
    pub highlights: HashMap<(String, String), Option<LineHighlights>>,
    pub file_texts: HashMap<PathBuf, Arc<TextFile>>,
    pub viewed: HashMap<String, String>,
    /// Viewed toggles waiting to be saved on the platform, in order.
    viewed_tx: futures::channel::mpsc::UnboundedSender<(String, bool)>,
    /// Paths with a toggle still being saved, and how many.
    viewed_saving: HashMap<String, usize>,
    /// Counts finished saves; `viewed_saved[path]` is the count when `path`'s last one finished.
    /// A snapshot fetched before that may still show the old state, so it is ignored for `path`.
    viewed_seq: u64,
    viewed_saved: HashMap<String, u64>,
    /// The language servers for the repository's projects, running or not.
    pub servers: Vec<NavServer>,
    /// Counts reloads, so that news from a server of the previous load is ignored.
    server_runs: u64,
    /// Whether the servers wait for the user to agree, as the code comes from a fork.
    pub servers_held: bool,
    /// Whether they did.
    servers_allowed: bool,
    /// Whether the code is highlighted for a dark theme.
    dark: bool,
    pub repo_files: Arc<Vec<String>>,
    pub tabs: Vec<Tab>,
    pub active_tab: usize,
    pub changes_view: Option<Entity<CodeView>>,
    /// File pages by (path, page): one per history step showing that file.
    file_views: HashMap<(PathBuf, u64), Entity<CodeView>>,
    next_page: u64,
    pub sidebar: Entity<Sidebar>,
    pub panel: Entity<Panel>,
    pub panel_open: bool,
    pub sidebar_open: bool,
    pub sidebar_width: Pixels,
    /// The sidebar's edge is being dragged.
    sidebar_resizing: bool,
    /// The search panel's height, dragged from its top edge.
    pub panel_height: Pixels,
    /// While dragging the panel's edge: where the drag started and the height then.
    panel_resizing: Option<(Pixels, Pixels)>,
    /// A left press on the window-drag area that has not moved yet.
    drag_armed: bool,
    picker: Option<Entity<Picker>>,
    settings: Option<Entity<Settings>>,
    finish: Option<Entity<FinishReviewModal>>,
    pub busy: Option<SharedString>,
    pub new_head: Option<String>,
    /// Bumped whenever data that child views derive rows from changes.
    pub generation: u64,
    /// Wakes the window when a comment image finishes downloading.
    pub image_loaded: Arc<dyn Fn() + Send + Sync>,
    /// More about the MR author, for the header's hover card; fetched once after the MR opens.
    author_profile: Option<Profile>,
    next_source: u64,
    focus: FocusHandle,
    refreshing: bool,
    /// Bumped as each full refresh starts; a refresh older than the last one applied is dropped.
    refresh_seq: u64,
    applied_refresh_seq: u64,
    /// Threads and notes with a forge action in flight (see [`PendingOp`]), shown with a spinner
    /// until the refresh after it lands.
    pub pending_ops: HashSet<PendingOp>,
    /// Wakes the polling loop early (the window became active).
    poll_wake: Option<futures::channel::mpsc::UnboundedSender<()>>,
    /// The forge's cheap fingerprint as of the last check (see `Forge::change_marker`).
    change_marker: Option<String>,
    last_full_refresh: Option<std::time::Instant>,
    /// When comments and MR state were last fetched successfully.
    last_synced: Option<chrono::DateTime<chrono::Utc>>,
    /// Why background updates are failing, shown in the status bar until one succeeds.
    sync_error: Option<SharedString>,
    window_handle: Option<AnyWindowHandle>,
    window_active: bool,
    /// The two-finger trackpad gesture in progress, or the momentum after it.
    swipe: Option<Swipe>,
    swipe_id: u64,
    _tasks: Vec<Task<()>>,
}

impl ReviewApp {
    pub fn new(
        target: Target,
        forge: Arc<dyn Forge>,
        clone_path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let this = cx.entity().downgrade();
        let sidebar = cx.new(|cx| Sidebar::new(this.clone(), cx));
        let panel = cx.new(|cx| Panel::new(this.clone(), window, cx));
        let focus = cx.focus_handle();
        let viewed = Store::mr(&target.key()).viewed;
        let (img_tx, mut img_rx) = futures::channel::mpsc::unbounded::<()>();
        let image_task = cx.spawn(async move |this, cx| {
            use futures::StreamExt as _;
            while img_rx.next().await.is_some() {
                if this
                    .update(cx, |app, cx| {
                        app.rebuild_views(cx);
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        // Saves viewed toggles one at a time, so quick re-clicks land in order.
        let (viewed_tx, mut viewed_rx) = futures::channel::mpsc::unbounded::<(String, bool)>();
        let f = forge.clone();
        let viewed_task = cx.spawn(async move |this, cx| {
            use futures::StreamExt as _;
            while let Some((path, viewed)) = viewed_rx.next().await {
                let (f, p) = (f.clone(), path.clone());
                let res = cx
                    .background_executor()
                    .spawn(async move { f.set_viewed(&p, viewed) })
                    .await;
                if this
                    .update(cx, |app, cx| app.viewed_saved(path, res, cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        let mut app = Self {
            target,
            forge,
            clone_path,
            state: LoadState::Loading("Loading merge request…".into()),
            repo: None,
            outdated_at: Arc::default(),
            snap: None,
            full: None,
            since: None,
            baseline: None,
            since_job: 0,
            mode: DiffMode::All,
            noise: Store::load().noise().0,
            animate: true,
            last_noise: Store::load().noise().1,
            highlights: HashMap::new(),
            file_texts: HashMap::new(),
            viewed,
            viewed_tx,
            viewed_saving: HashMap::new(),
            viewed_seq: 0,
            viewed_saved: HashMap::new(),
            servers: vec![],
            server_runs: 0,
            servers_held: false,
            servers_allowed: false,
            dark: cx.theme().is_dark(),
            repo_files: Arc::new(vec![]),
            tabs: vec![Tab {
                trail: vec![Loc::changes()],
                cursor: 0,
            }],
            active_tab: 0,
            changes_view: None,
            file_views: HashMap::new(),
            next_page: 0,
            sidebar,
            panel,
            panel_open: false,
            sidebar_open: true,
            sidebar_width: Store::load()
                .sidebar_width
                .map(px)
                .unwrap_or(SIDEBAR_WIDTH)
                .clamp(SIDEBAR_MIN, SIDEBAR_MAX),
            sidebar_resizing: false,
            panel_height: Store::load()
                .panel_height
                .map(px)
                .unwrap_or(PANEL_HEIGHT)
                .max(PANEL_MIN),
            panel_resizing: None,
            drag_armed: false,
            picker: None,
            settings: None,
            finish: None,
            busy: None,
            new_head: None,
            generation: 1,
            image_loaded: Arc::new(move || {
                let _ = img_tx.unbounded_send(());
            }),
            author_profile: None,
            next_source: 1,
            focus,
            refreshing: false,
            refresh_seq: 0,
            applied_refresh_seq: 0,
            pending_ops: HashSet::new(),
            poll_wake: None,
            change_marker: None,
            last_full_refresh: None,
            last_synced: None,
            sync_error: None,
            window_handle: None,
            window_active: true,
            swipe: None,
            swipe_id: 0,
            _tasks: vec![image_task, viewed_task],
        };
        app.load(window, cx);
        app.start_polling(cx);
        // Coming back to the window shows what changed meanwhile, without waiting a tick.
        cx.observe_window_activation(window, |app, window, cx| {
            app.window_active = window.is_window_active();
            if app.window_active {
                app.wake_poll();
                // The settings may have been edited meanwhile, also by another window's settings.
                if super::keys::reload(cx) {
                    app.show_config_problems(super::keys::problems(cx), window, cx);
                }
                if settings::reload(cx) {
                    app.show_config_problems(settings::problems(cx), window, cx);
                }
            }
            cx.notify();
        })
        .detach();
        // The shortcuts need the focus inside the app: take it back when the input that had it
        // closes (the search panel, the find bar, a comment box).
        cx.on_focus_lost(window, |app, window, cx| app.focus.focus(window, cx))
            .detach();
        window
            .observe_window_appearance(|window, cx| {
                super::sync_theme(window, cx);
            })
            .detach();
        cx.observe_global_in::<crate::settings::Settings>(window, |app, window, cx| {
            app.settings_changed(window, cx)
        })
        .detach();
        cx.observe_global::<gpui_component::Theme>(|app, cx| app.theme_changed(cx))
            .detach();
        app.show_config_problems(super::keys::problems(cx), window, cx);
        app.show_config_problems(settings::problems(cx), window, cx);
        // The desktop's settings say where the window buttons go, and arrive after the window opens.
        cx.observe_button_layout_changed(window, |_, _, cx| cx.notify())
            .detach();
        app
    }

    fn show_config_problems(
        &self,
        problems: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(problems) = problems {
            log::error!("{problems}");
            // Once the window has its root view, which shows the notifications.
            window.defer(cx, move |window, cx| {
                window.push_notification(Notification::error(problems).autohide(false), cx)
            });
        }
    }

    fn settings_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        super::sync_theme(window, cx);
        // Other lines of code are as tall as before, until the views lay them out again.
        self.generation += 1;
        self.sync_servers(cx);
        cx.notify();
    }

    /// Highlight the code in the new colours, if they are others.
    fn theme_changed(&mut self, cx: &mut Context<Self>) {
        let dark = cx.theme().is_dark();
        if std::mem::replace(&mut self.dark, dark) == dark {
            return;
        }
        self.highlights.clear();
        self.request_diff_highlights(cx);
        for (path, text) in self.file_texts.clone() {
            self.request_highlight("fs".into(), crate::util::slashes(&path), text, cx);
        }
        cx.notify();
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    // ---------------------------------------------------------------- loading

    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let forge = self.forge.clone();
        let target = self.target.clone();
        let clone_path = self.clone_path.clone();
        let local = self.forge.is_local();
        let viewed_seq = self.viewed_seq;
        let task = cx.spawn_in(window, async move |this, cx| {
            let set_status = |cx: &mut AsyncWindowContext, msg: &str| {
                let msg: SharedString = msg.to_string().into();
                let _ = this.update(cx, |app, cx| {
                    app.state = LoadState::Loading(msg);
                    cx.notify();
                });
            };
            set_status(cx, "Loading merge request…");
            // Fetch the MR head while the API calls run.
            let prefetch = (!local).then(|| {
                let (t, cp) = (target.clone(), clone_path.clone());
                cx.background_executor()
                    .spawn(async move { session::prefetch_head(&cp, &t) })
            });
            let f = forge.clone();
            let snap = cx
                .background_executor()
                .spawn(async move { f.load() })
                .await;
            // The change marker too, so the first poll has something to compare against. After
            // the load, which tells the forge the head commit and CI state the marker watches;
            // it runs alongside the git work below.
            let f = forge.clone();
            let marker = cx
                .background_executor()
                .spawn(async move { f.change_marker().ok().flatten() });
            let mut snap = match snap {
                Ok(s) => s,
                Err(e) => return this.update(cx, |app, cx| app.fail(e, cx)).unwrap_or(()),
            };
            set_status(cx, "Fetching commits and preparing worktree…");
            let prefetched = match prefetch {
                Some(task) => task
                    .await
                    .inspect_err(|e| log::info!("prefetching the MR head failed: {e:#}"))
                    .is_ok(),
                None => false,
            };
            let (t2, cp) = (target.clone(), clone_path.clone());
            let res = cx
                .background_executor()
                .spawn(async move {
                    let repo = session::prepare_repo(&cp, &t2, &mut snap, local, prefetched)?;
                    let diff = session::build_diff(
                        &repo,
                        &snap.info.base_sha,
                        &snap.info.head_sha,
                        &snap.generated,
                    )?;
                    let files = crate::git::ls_files(&repo.worktree).unwrap_or_default();
                    let baseline = session::review_baseline(&snap, &t2);
                    anyhow::Ok((repo, snap, diff, files, baseline))
                })
                .await;
            let marker = marker.await;
            let _ = this.update_in(cx, |app, window, cx| match res {
                Ok((repo, snap, diff, files, baseline)) => {
                    app.change_marker = marker;
                    app.loaded(repo, snap, diff, files, baseline, viewed_seq, window, cx)
                }
                Err(e) => app.fail(e, cx),
            });
        });
        self._tasks.push(task);
    }

    /// The author's profile is not needed to review, so it loads after the MR, once.
    fn load_author_profile(&mut self, author: User, cx: &mut Context<Self>) {
        if self.author_profile.is_some() {
            return;
        }
        let forge = self.forge.clone();
        let task = cx.spawn(async move |this, cx| {
            let profile = cx
                .background_executor()
                .spawn(async move { forge.author_profile(&author) })
                .await;
            this.update(cx, |app, cx| match profile {
                Ok(p) => {
                    app.author_profile = Some(p);
                    cx.notify();
                }
                Err(e) => log::warn!("author profile: {e:#}"),
            })
            .ok();
        });
        self._tasks.push(task);
    }

    /// A user's avatar: their picture once downloaded, else their initials.
    pub fn avatar(&self, user: &User, size: f32) -> Avatar {
        avatar_of(user, self.avatar_image(user), size)
    }

    fn avatar_image(&self, user: &User) -> Option<Arc<Image>> {
        super::images::get(&self.forge, &user.avatar_url, &self.image_loaded)
    }

    /// The author's avatar and username; hovering shows their profile.
    fn author_chip(&self, author: &User, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let small = self.avatar(author, 16.);
        let image = self.avatar_image(author);
        let trigger = h_flex()
            .id("author")
            .debug_selector(|| "author".into())
            .flex_none()
            .gap_1()
            .cursor_pointer()
            .child(small)
            .child(
                div()
                    .text_size(LABEL_SIZE)
                    .text_color(p.muted)
                    .child(author.username.clone()),
            );
        let author = author.clone();
        let profile = self.author_profile.clone().unwrap_or_default();
        HoverCard::new("author-card")
            .open_delay(Duration::from_millis(300))
            .trigger(trigger)
            .content(move |_, _, cx| {
                let p = palette(cx);
                let name = profile.name.clone().unwrap_or_else(|| author.name.clone());
                let web_url = author.web_url.clone();
                let joined = profile
                    .joined
                    .as_deref()
                    .and_then(|d| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
                    .map(|d| format!("Joined {}", d.format("%b %Y")));
                v_flex()
                    .debug_selector(|| "author-card".into())
                    .w(px(300.))
                    .gap_2()
                    .text_size(UI_SIZE)
                    .child(
                        h_flex()
                            .gap_3()
                            .child(avatar_of(&author, image.clone(), 40.))
                            .child(
                                v_flex()
                                    .min_w_0()
                                    .flex_1()
                                    .child(
                                        h_flex()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .truncate()
                                                    .child(name),
                                            )
                                            .when_some(profile.role.clone(), |d, role| {
                                                d.child(
                                                    div()
                                                        .flex_none()
                                                        .px_1p5()
                                                        .rounded_sm()
                                                        .border_1()
                                                        .border_color(p.border)
                                                        .text_size(LABEL_SIZE)
                                                        .text_color(p.muted)
                                                        .child(role),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_color(p.muted)
                                            .child(format!("@{}", author.username)),
                                    ),
                            ),
                    )
                    .when_some(profile.status.clone(), |d, status| {
                        d.child(div().text_color(p.pending).child(status))
                    })
                    .when(!profile.details.is_empty(), |d| {
                        d.child(div().child(profile.details.join(" · ")))
                    })
                    .when_some(profile.bio.clone(), |d, bio| {
                        d.child(div().text_color(p.muted).line_clamp(3).child(bio))
                    })
                    .child(
                        h_flex()
                            .gap_2()
                            .text_size(LABEL_SIZE)
                            .text_color(p.muted)
                            .when_some(joined, |d, j| d.child(j))
                            .when(!web_url.is_empty(), |d| {
                                d.child(
                                    div()
                                        .id("author-profile")
                                        .text_color(p.accent)
                                        .cursor_pointer()
                                        .child("Open profile ↗")
                                        .on_click(move |_, _, cx| cx.open_url(&web_url)),
                                )
                            }),
                    )
            })
    }

    fn fail(&mut self, e: anyhow::Error, cx: &mut Context<Self>) {
        self.state = LoadState::Failed(format!("{e:#}").into());
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    fn loaded(
        &mut self,
        repo: Repo,
        snap: Snapshot,
        diff: DiffSet,
        files: Vec<String>,
        baseline: Option<String>,
        viewed_seq: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let repo = Arc::new(repo);
        self.baseline = baseline;
        self.repo = Some(repo.clone());
        let author = snap.info.author.clone();
        self.full = Some(Arc::new(diff));
        self.apply_remote_viewed(snap.viewed.as_ref(), viewed_seq);
        self.snap = Some(Arc::new(snap));
        self.follow_outdated(cx);
        self.repo_files = Arc::new(files);
        self.state = LoadState::Ready;
        self.load_author_profile(author, cx);
        self.last_full_refresh = Some(cx.background_executor().now());
        self.last_synced = Some(chrono::Utc::now());
        let this = cx.entity().downgrade();
        let view = cx.new(|cx| CodeView::new(this, ViewKind::Changes, window, cx));
        self.changes_view = Some(view);
        self.request_diff_highlights(cx);
        self.generation += 1;
        self.servers.clear();
        self.sync_servers(cx);
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// Find the language servers the repository has projects for and the settings want. Those
    /// the change needs start right away, others when first asked something. One that runs
    /// already keeps running, unless the settings now name another program.
    fn sync_servers(&mut self, cx: &mut Context<Self>) {
        let (Some(repo), Some(snap)) = (self.repo.clone(), self.snap.clone()) else {
            return;
        };
        let settings = settings::get(cx).clone();
        let start = settings.start_servers;
        let project = Arc::new(lsp::Project {
            root: repo.worktree.clone(),
            main: repo.main.clone(),
            files: self.repo_files.clone(),
            changed: self
                .full
                .iter()
                .flat_map(|d| &d.files)
                .map(|f| f.diff.new_path.clone())
                .collect(),
            programs: settings
                .server_paths
                .iter()
                .map(|(key, path)| (*key, crate::config::expand(path)))
                .collect(),
        });
        let mut running = std::mem::take(&mut self.servers);
        let wanted: Vec<NavServer> = lsp::SERVERS
            .iter()
            .filter(|server| {
                start != StartServers::Never && !settings.servers_off.contains(server.key)
            })
            .map(|server| {
                let program = project.programs.get(server.key);
                let same = |s: &NavServer| {
                    std::ptr::eq(s.server, server) && s.project.programs.get(server.key) == program
                };
                match running.iter().position(same) {
                    Some(ix) => running.swap_remove(ix),
                    None => NavServer {
                        server,
                        project: project.clone(),
                        folders: server.folders(&project),
                        client: None,
                        run: 0,
                        status: lsp::Status::Idle,
                        warned: false,
                        restarts: 0,
                    },
                }
            })
            .filter(|s| !s.folders.is_empty())
            .collect();
        self.servers_held = start == StartServers::AskForForks
            && snap.from_anothers_fork()
            && !self.servers_allowed
            && !wanted.is_empty();
        if self.servers_held {
            return;
        }
        self.servers = wanted;
        for ix in 0..self.servers.len() {
            let server = self.servers[ix].server;
            if server.eager || server.is_touched(&project) {
                drop(self.client(ix, cx)); // the background task runs on its own
            }
        }
    }

    /// Start the servers for the code of a fork, as the user agreed to.
    pub fn allow_servers(&mut self, cx: &mut Context<Self>) {
        self.servers_allowed = true;
        self.sync_servers(cx);
        cx.notify();
    }

    /// The client of `self.servers[ix]`, starting the server if it isn't running yet.
    fn client(&mut self, ix: usize, cx: &mut Context<Self>) -> ClientTask {
        if let Some(client) = &self.servers[ix].client {
            return client.clone();
        }
        self.server_runs += 1;
        let run = self.server_runs;
        let s = &mut self.servers[ix];
        s.run = run;
        let (server, project, folders) = (s.server, s.project.clone(), s.folders.clone());
        // One of those files may be what it crashed on.
        let prime = s.restarts == 0;
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<lsp::Status>();
        // In the background: finding a server runs the candidates.
        let client = cx
            .background_executor()
            .spawn(async move {
                let on_status = tx.clone();
                LspClient::start(
                    server,
                    &project,
                    &folders,
                    prime,
                    Arc::new(move |s| {
                        let _ = on_status.unbounded_send(s);
                    }),
                )
                .map_err(|e| {
                    let e = format!("{e:#}");
                    let _ = tx.unbounded_send(lsp::Status::Failed(e.clone()));
                    e
                })
            })
            .shared();
        s.status = lsp::Status::Starting;
        s.client = Some(client.clone());
        let started = client.clone();
        let task = cx.spawn(async move |this, cx| {
            use futures::StreamExt as _;
            let _ = started.await; // from here on, its name is known
            while let Some(status) = rx.next().await {
                let current = this.update(cx, |app, cx| {
                    // Not there if the server was stopped, or started again.
                    let Some(s) = app.servers.iter_mut().find(|s| s.run == run) else {
                        return false;
                    };
                    s.status = status;
                    cx.notify();
                    true
                });
                if !current.unwrap_or(false) {
                    break;
                }
            }
        });
        self._tasks.push(task);
        client
    }

    /// Live updates without hammering the API: every tick asks the forge for a cheap change
    /// marker and refreshes only when it moved, plus a full refresh now and then to catch
    /// what the marker can't see (pipeline status).
    fn start_polling(&mut self, cx: &mut Context<Self>) {
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<()>();
        self.poll_wake = Some(tx);
        let task = cx.spawn(async move |this, cx| {
            use futures::StreamExt as _;
            loop {
                let active = this.update(cx, |app, _| app.window_active).unwrap_or(false);
                let timer = cx.background_executor().timer(if active {
                    POLL_FOCUSED
                } else {
                    POLL_BACKGROUND
                });
                futures::future::select(timer, rx.next()).await;
                if this.update(cx, |app, cx| app.poll(cx)).is_err() {
                    break;
                }
            }
        });
        self._tasks.push(task);
    }

    fn wake_poll(&self) {
        if let Some(tx) = &self.poll_wake {
            let _ = tx.unbounded_send(());
        }
    }

    fn poll(&mut self, cx: &mut Context<Self>) {
        if self.refreshing || !matches!(self.state, LoadState::Ready) {
            return;
        }
        // The executor's clock, not `Instant::now`, so tests can fast-forward it.
        let now = cx.background_executor().now();
        let full_every = if self.window_active {
            FULL_REFRESH_FOCUSED
        } else {
            FULL_REFRESH_BACKGROUND
        };
        if self.last_full_refresh.is_none_or(|t| now - t >= full_every) {
            return self.refresh(false, cx);
        }
        self.refreshing = true;
        let forge = self.forge.clone();
        let task = cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { forge.change_marker() })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.refreshing = false;
                match res {
                    Ok(Some(marker)) => {
                        if app.change_marker.as_ref() == Some(&marker) {
                            app.synced(cx);
                        } else {
                            log::info!("change marker moved to {marker}; refreshing");
                            app.refresh(false, cx);
                        }
                    }
                    // No cheap check (local reviews): refresh on a timer as before.
                    Ok(None) => {
                        let every = if app.window_active {
                            REFRESH_WITHOUT_MARKER
                        } else {
                            POLL_BACKGROUND
                        };
                        let now = cx.background_executor().now();
                        if app.last_full_refresh.is_none_or(|t| now - t >= every) {
                            app.refresh(false, cx);
                        }
                    }
                    Err(e) => app.sync_failed(&e, cx),
                }
            });
        });
        self._tasks.push(task);
    }

    /// Re-fetch discussions and MR state. `user` refreshes (⌘R, after the user's own
    /// actions) show a toast on failure.
    pub fn refresh(&mut self, user: bool, cx: &mut Context<Self>) {
        if self.refreshing {
            return;
        }
        self.refresh_then(user, |_, _| {}, cx);
    }

    /// Start a refresh even if one is in flight, and run `then` once it has landed (or failed):
    /// what the user just did is on screen by then.
    fn refresh_then(
        &mut self,
        user: bool,
        then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        if !matches!(self.state, LoadState::Ready) {
            return then(self, cx);
        }
        self.refreshing = true;
        self.refresh_seq += 1;
        let seq = self.refresh_seq;
        self.last_full_refresh = Some(cx.background_executor().now());
        let forge = self.forge.clone();
        let viewed_seq = self.viewed_seq;
        let task = cx.spawn(async move |this, cx| {
            // The marker first: anything that changes after it is in the snapshot anyway,
            // and the next check then compares against a marker no newer than the data.
            let res = cx
                .background_executor()
                .spawn(async move {
                    let marker = forge.change_marker().ok().flatten();
                    forge.refresh().map(|snap| (snap, marker))
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                if seq == app.refresh_seq {
                    app.refreshing = false;
                }
                match res {
                    // A refresh that started before one already applied may lack what that one
                    // shows (a comment just posted): drop it.
                    Ok(_) if seq < app.applied_refresh_seq => {}
                    Ok((snap, marker)) => {
                        app.applied_refresh_seq = seq;
                        app.change_marker = marker.or(app.change_marker.take());
                        app.apply_snapshot(snap, viewed_seq, cx);
                        app.synced(cx);
                    }
                    Err(e) => {
                        if user {
                            app.notify_error(&format!("Refresh failed: {e:#}"), cx);
                        }
                        app.sync_failed(&e, cx);
                    }
                }
                then(app, cx);
            });
        });
        self._tasks.push(task);
    }

    fn synced(&mut self, cx: &mut Context<Self>) {
        self.last_synced = Some(chrono::Utc::now());
        if self.sync_error.take().is_some() {
            cx.notify();
        }
    }

    fn sync_failed(&mut self, e: &anyhow::Error, cx: &mut Context<Self>) {
        let msg = format!("{e:#}");
        let first = msg.lines().next().unwrap_or("unknown error");
        let short: String = first.chars().take(90).collect();
        log::warn!("background update failed: {msg}");
        self.sync_error = Some(short.into());
        cx.notify();
    }

    /// `viewed_seq`: `self.viewed_seq` when the snapshot's fetch started.
    fn apply_snapshot(&mut self, mut snap: Snapshot, viewed_seq: u64, cx: &mut Context<Self>) {
        let Some(old) = self.snap.clone() else { return };
        // After new commits the platform's marks are for files not on screen yet; the
        // reload that shows them reads them again.
        if snap.info.head_sha == old.info.head_sha && self.new_head.is_none() {
            self.apply_remote_viewed(snap.viewed.as_ref(), viewed_seq);
        }
        if snap.info.head_sha != old.info.head_sha {
            self.new_head = Some(snap.info.head_sha.clone());
            // Keep showing the reviewed diff's refs until the user reloads.
            snap.info.head_sha = old.info.head_sha.clone();
            snap.info.base_sha = old.info.base_sha.clone();
            snap.info.start_sha = old.info.start_sha.clone();
        } else if self.target.kind == crate::cli::ForgeKind::GitHub {
            snap.info.base_sha = old.info.base_sha.clone();
        }
        self.snap = Some(Arc::new(snap));
        self.follow_outdated(cx);
        self.rebuild_views(cx);
        cx.notify();
    }

    /// Find where each outdated thread's line is now: follow it through the file's changes
    /// from the commit it was written on to the one under review, fetching that commit if
    /// needed. Threads that can't be followed stay in their file's "outdated" group.
    fn follow_outdated(&mut self, cx: &mut Context<Self>) {
        let (Some(repo), Some(snap)) = (self.repo.clone(), self.snap.clone()) else {
            return;
        };
        let jobs: Vec<(String, bool, String, String, String, u32)> = snap
            .discussions
            .iter()
            .filter(|d| d.outdated && !self.outdated_at.contains_key(&d.id))
            .filter_map(|d| {
                let a = d.anchor.as_ref()?;
                match (a.new_line, a.old_line) {
                    (Some(n), _) if !a.head_sha.is_empty() => Some((
                        d.id.clone(),
                        true,
                        a.head_sha.clone(),
                        snap.info.head_sha.clone(),
                        a.new_path.clone(),
                        n,
                    )),
                    (None, Some(o)) if !a.base_sha.is_empty() => Some((
                        d.id.clone(),
                        false,
                        a.base_sha.clone(),
                        snap.info.base_sha.clone(),
                        a.old_path.clone(),
                        o,
                    )),
                    _ => None,
                }
            })
            .collect();
        if jobs.is_empty() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_executor()
                .spawn(async move {
                    let mut changes: HashMap<
                        (String, String, String),
                        Option<Vec<(u32, u32, u32, u32)>>,
                    > = HashMap::new();
                    let mut found = vec![];
                    for (id, new_side, from, to, path, line) in jobs {
                        let ranges = changes
                            .entry((from.clone(), to.clone(), path.clone()))
                            .or_insert_with(|| {
                                if from == to {
                                    return Some(vec![]);
                                }
                                crate::git::ensure_commit(&repo.main, &repo.remote, &from).ok()?;
                                // A file gone from that path (moved or deleted) has no line to follow to.
                                crate::git::git(
                                    &repo.main,
                                    &["cat-file", "-e", &format!("{to}:{path}")],
                                )
                                .ok()?;
                                crate::git::changed_ranges(&repo.main, &from, &to, &path, &path)
                                    .ok()
                            });
                        if let Some(r) = ranges {
                            found.push((id, (new_side, crate::git::follow_line(r, line))));
                        }
                    }
                    found
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                let mut at = (*app.outdated_at).clone();
                at.extend(found);
                app.outdated_at = Arc::new(at);
                app.rebuild_views(cx);
            });
        })
        .detach();
    }

    /// Reload after new commits were pushed.
    pub fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // At once, not when the load first reports: nothing may start on the old version now.
        self.state = LoadState::Loading("Loading merge request…".into());
        self.new_head = None;
        self.outdated_at = Arc::default();
        self.since = None;
        self.since_job += 1;
        self.mode = DiffMode::All;
        self.highlights.clear();
        self.file_texts.clear();
        self.file_views.clear();
        self.tabs = vec![Tab {
            trail: vec![Loc::changes()],
            cursor: 0,
        }];
        self.active_tab = 0;
        self.load(window, cx);
    }

    /// ⌘⇧H: Off, or back to the last level.
    pub fn toggle_noise(&mut self, cx: &mut Context<Self>) {
        self.set_noise(
            if self.noise == Level::Off {
                self.last_noise
            } else {
                Level::Off
            },
            cx,
        );
    }

    pub fn set_noise(&mut self, level: Level, cx: &mut Context<Self>) {
        if self.noise == level {
            return;
        }
        if self.noise != Level::Off {
            self.last_noise = self.noise;
        }
        if level != Level::Off {
            self.last_noise = level;
        }
        self.noise = level;
        let last = self.last_noise;
        Store::update(|s| {
            s.noise_level = Some(level.index() as u8);
            s.last_noise_level = Some(last.index() as u8);
        });
        self.rebuild_views(cx);
    }

    /// Child views rebuild their rows lazily on their next render.
    pub fn rebuild_views(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        cx.notify();
    }

    /// Run `f` on a child view after the current update finishes, so it may read the app.
    pub fn defer_view(
        &self,
        view: Entity<CodeView>,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut CodeView, &mut Context<CodeView>) + 'static,
    ) {
        cx.defer(move |cx| {
            view.update(cx, |v, cx| f(v, cx));
        });
    }

    pub fn notify_error(&mut self, msg: &str, cx: &mut Context<Self>) {
        log::error!("{msg}");
        let msg = msg.to_string();
        self.with_window(cx, move |window, cx| {
            window.push_notification(Notification::error(msg), cx);
        });
    }

    pub fn notify_info(&mut self, msg: &str, cx: &mut Context<Self>) {
        let msg = msg.to_string();
        self.with_window(cx, move |window, cx| {
            window.push_notification(Notification::info(msg), cx);
        });
    }

    fn with_window(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Window, &mut App) + 'static,
    ) {
        if let Some(handle) = self.window_handle {
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, window, cx| f(window, cx));
            });
        }
    }

    // ---------------------------------------------------------------- data access

    pub fn diff(&self) -> Option<&Arc<DiffSet>> {
        match self.mode {
            DiffMode::All => self.full.as_ref(),
            DiffMode::Since => self.since.as_ref().or(self.full.as_ref()),
        }
    }

    pub fn discussions(&self) -> &[Discussion] {
        self.snap
            .as_ref()
            .map(|s| s.discussions.as_slice())
            .unwrap_or(&[])
    }

    pub fn discussion(&self, id: &str) -> Option<&Discussion> {
        self.discussions().iter().find(|d| d.id == id)
    }

    /// Threads still to resolve, and all that can be resolved.
    pub fn thread_counts(&self) -> (usize, usize) {
        let resolvable = self
            .discussions()
            .iter()
            .filter(|d| d.resolvable && !d.is_system());
        let total = resolvable.clone().count();
        let open = resolvable.filter(|d| !d.resolved).count();
        (open, total)
    }

    /// Show the next (`dir` 1) or previous (-1) unresolved thread in the changes.
    pub fn jump_thread(&mut self, dir: i32, window: &mut Window, cx: &mut Context<Self>) {
        self.go_to_changes(window, cx);
        if let Some(v) = self.changes_view.clone() {
            self.defer_view(v, cx, move |v, cx| v.jump_thread(dir, cx));
        }
    }

    pub fn pending_count(&self) -> usize {
        self.discussions()
            .iter()
            .flat_map(|d| &d.notes)
            .filter(|n| n.pending)
            .count()
    }

    pub fn worktree(&self) -> Option<&Path> {
        self.repo.as_ref().map(|r| r.worktree.as_path())
    }

    pub fn rel_path(&self, abs: &Path) -> Option<String> {
        let wt = self.worktree()?;
        abs.strip_prefix(wt).ok().map(crate::util::slashes)
    }

    pub fn me(&self) -> Option<&crate::forge::User> {
        self.snap.as_ref().map(|s| &s.me)
    }

    pub fn is_viewed(&self, path: &str, fingerprint: &str) -> bool {
        self.viewed.get(path).is_some_and(|f| f == fingerprint)
    }

    pub fn toggle_viewed(&mut self, path: &str, cx: &mut Context<Self>) {
        let find = |d: &Option<Arc<DiffSet>>| {
            d.as_ref()
                .and_then(|d| d.files.iter().find(|f| f.path() == path))
                .map(|f| f.fingerprint.clone())
        };
        // A file changed back to how the target branch has it is only in the since-last-review
        // diff. The platform doesn't know it as a changed file, so its mark stays local.
        let in_full = find(&self.full);
        let on_platform = in_full.is_some();
        let Some(fp) = in_full.or_else(|| find(&self.since)) else {
            return;
        };
        let now_viewed = !self.is_viewed(path, &fp);
        if now_viewed {
            self.viewed.insert(path.to_string(), fp.clone());
        } else {
            self.viewed.remove(path);
        }
        let key = self.target.key();
        let path = path.to_string();
        Store::update(|s| {
            let st = s.mrs.entry(key).or_default();
            if now_viewed {
                st.viewed.insert(path.clone(), fp);
            } else {
                st.viewed.remove(&path);
            }
        });
        if on_platform && self.snap.as_ref().is_some_and(|s| s.viewed.is_some()) {
            *self.viewed_saving.entry(path.clone()).or_default() += 1;
            let _ = self.viewed_tx.unbounded_send((path, now_viewed));
        }
        self.rebuild_views(cx);
        cx.notify();
    }

    fn viewed_saved(&mut self, path: String, res: anyhow::Result<()>, cx: &mut Context<Self>) {
        if let Some(n) = self.viewed_saving.get_mut(&path) {
            *n -= 1;
            if *n == 0 {
                self.viewed_saving.remove(&path);
            }
        }
        self.viewed_seq += 1;
        self.viewed_saved.insert(path.clone(), self.viewed_seq);
        if let Err(e) = res {
            self.notify_error(
                &format!("Couldn't save \"Viewed\" for {path} on the server: {e:#}"),
                cx,
            );
        }
    }

    /// Take the platform's viewed marks for the files on screen, except for files whose
    /// toggle was saved after the snapshot's fetch began (`viewed_seq`) or is still saving.
    fn apply_remote_viewed(&mut self, remote: Option<&HashMap<String, bool>>, viewed_seq: u64) {
        let (Some(remote), Some(full)) = (remote, &self.full) else {
            return;
        };
        let files = full
            .files
            .iter()
            .map(|f| (f.path(), f.fingerprint.as_str()));
        let changes = remote_viewed_changes(&self.viewed, files, remote, |p| {
            self.viewed_saving.contains_key(p)
                || self.viewed_saved.get(p).is_some_and(|&s| s > viewed_seq)
        });
        if changes.is_empty() {
            return;
        }
        for (path, fp) in &changes {
            match fp {
                Some(fp) => self.viewed.insert(path.clone(), fp.clone()),
                None => self.viewed.remove(path),
            };
        }
        let key = self.target.key();
        Store::update(|s| {
            let st = s.mrs.entry(key).or_default();
            for (path, fp) in changes {
                match fp {
                    Some(fp) => st.viewed.insert(path, fp),
                    None => st.viewed.remove(&path),
                };
            }
        });
        self.generation += 1;
    }

    // ---------------------------------------------------------------- highlighting

    pub fn highlights_for(&self, rev: &str, path: &str) -> Option<&LineHighlights> {
        self.highlights
            .get(&(rev.to_string(), path.to_string()))
            .and_then(|h| h.as_ref())
    }

    fn request_diff_highlights(&mut self, cx: &mut Context<Self>) {
        let Some(diff) = self.diff().cloned() else {
            return;
        };
        for f in &diff.files {
            if f.generated || f.diff.binary {
                continue;
            }
            if let Some(t) = &f.new_text {
                self.request_highlight(diff.to.clone(), f.diff.new_path.clone(), t.clone(), cx);
            }
            if let Some(t) = &f.old_text {
                self.request_highlight(diff.from.clone(), f.diff.old_path.clone(), t.clone(), cx);
            }
        }
    }

    pub fn request_highlight(
        &mut self,
        rev: String,
        path: String,
        text: Arc<TextFile>,
        cx: &mut Context<Self>,
    ) {
        let key = (rev, path.clone());
        if self.highlights.contains_key(&key) || highlight::language_for_path(&path).is_none() {
            return;
        }
        self.highlights.insert(key.clone(), None);
        let theme = cx.theme().highlight_theme.clone();
        let task = cx.spawn(async move |this, cx| {
            let h = cx
                .background_executor()
                .spawn(async move { highlight::highlight(&path, &text, &theme) })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.highlights.insert(key, h);
                cx.notify();
            });
        });
        self._tasks.push(task);
    }

    /// Content of any file (worktree or outside, e.g. dependency sources), cached.
    pub fn file_text(&mut self, abs: &Path, cx: &mut Context<Self>) -> Option<Arc<TextFile>> {
        if let Some(t) = self.file_texts.get(abs) {
            return Some(t.clone());
        }
        let bytes = std::fs::read(abs).ok()?;
        let t = Arc::new(TextFile::new(&bytes));
        self.file_texts.insert(abs.to_path_buf(), t.clone());
        let key_path = crate::util::slashes(abs);
        self.request_highlight("fs".into(), key_path, t.clone(), cx);
        Some(t)
    }

    // ---------------------------------------------------------------- modes

    /// The version "Since my last review" starts from: the one last reviewed, unless that is
    /// the version on screen.
    pub fn since_baseline(&self) -> Option<&String> {
        self.baseline
            .as_ref()
            .filter(|b| self.snap.as_ref().is_some_and(|s| **b != s.info.head_sha))
    }

    pub fn set_mode(&mut self, mode: DiffMode, window: &mut Window, cx: &mut Context<Self>) {
        if mode == self.mode || !matches!(self.state, LoadState::Ready) {
            return;
        }
        if mode == DiffMode::Since {
            let Some(baseline) = self.since_baseline().cloned() else {
                let msg = if self.baseline.is_some() {
                    "Nothing new since your last review."
                } else {
                    "No earlier review of yours found for this MR."
                };
                self.notify_info(msg, cx);
                return;
            };
            if self.since.is_none() {
                let (Some(repo), Some(snap)) = (self.repo.clone(), self.snap.clone()) else {
                    return;
                };
                self.since_job += 1;
                let job = self.since_job;
                self.busy = Some("Computing changes since your last review…".into());
                cx.notify();
                let task = cx.spawn_in(window, async move |this, cx| {
                    let res = cx
                        .background_executor()
                        .spawn(async move { session::build_since(&repo, &snap, &baseline) })
                        .await;
                    let _ = this.update_in(cx, |app, window, cx| {
                        app.busy = None;
                        cx.notify();
                        if job != app.since_job {
                            return;
                        }
                        match res {
                            Ok(mut d) => {
                                if let Some(full) = &app.full {
                                    d.share_fingerprints(full);
                                }
                                app.since = Some(Arc::new(d));
                                app.set_mode(DiffMode::Since, window, cx);
                            }
                            Err(e) => app.notify_error(
                                &format!("Could not compute changes since your last review: {e:#}"),
                                cx,
                            ),
                        }
                    });
                });
                self._tasks.push(task);
                return;
            }
        }
        self.mode = mode;
        self.request_diff_highlights(cx);
        self.go_to_changes(window, cx);
        self.rebuild_views(cx);
        cx.notify();
    }

    pub fn mark_reviewed(&mut self, cx: &mut Context<Self>) {
        let Some(snap) = &self.snap else { return };
        let head = snap.info.head_sha.clone();
        self.reviewed_up_to(head, cx);
        self.notify_info("Marked as reviewed up to the current version.", cx);
    }

    /// Remember `head` as the version last reviewed. A since-last-review diff from an earlier
    /// one is over.
    fn reviewed_up_to(&mut self, head: String, cx: &mut Context<Self>) {
        let key = self.target.key();
        Store::update(|s| {
            s.mrs.entry(key).or_default().reviewed = Some((head.clone(), chrono::Utc::now()));
        });
        self.baseline = Some(head);
        self.since = None;
        self.since_job += 1;
        if self.mode == DiffMode::Since {
            self.mode = DiffMode::All;
            self.request_diff_highlights(cx);
            self.rebuild_views(cx);
        }
        cx.notify();
    }

    // ---------------------------------------------------------------- navigation

    pub fn current_loc(&self) -> &Loc {
        self.tabs[self.active_tab].current()
    }

    pub fn view_for(
        &mut self,
        loc: &Loc,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<CodeView>> {
        match &loc.kind {
            LocKind::Changes => self.changes_view.clone(),
            LocKind::File(p) => {
                let key = (p.clone(), loc.page);
                if let Some(v) = self.file_views.get(&key) {
                    return Some(v.clone());
                }
                self.file_text(p, cx)?;
                let this = cx.entity().downgrade();
                let v = cx.new(|cx| CodeView::new(this, ViewKind::File(p.clone()), window, cx));
                self.file_views.insert(key, v.clone());
                Some(v)
            }
        }
    }

    /// The page already showing `loc`, if any.
    fn existing_view(&self, loc: &Loc) -> Option<Entity<CodeView>> {
        match &loc.kind {
            LocKind::Changes => self.changes_view.clone(),
            LocKind::File(p) => self.file_views.get(&(p.clone(), loc.page)).cloned(),
        }
    }

    /// Give `loc` a page of its own (Changes has just the one).
    fn new_page(&mut self, loc: &mut Loc) {
        if matches!(loc.kind, LocKind::File(_)) {
            self.next_page += 1;
            loc.page = self.next_page;
        }
    }

    /// Drop pages no tab's history leads to any more.
    fn prune_pages(&mut self) {
        let live: HashSet<(PathBuf, u64)> = self
            .tabs
            .iter()
            .flat_map(|t| t.trail.iter())
            .filter_map(|l| match &l.kind {
                LocKind::File(p) => Some((p.clone(), l.page)),
                LocKind::Changes => None,
            })
            .collect();
        self.file_views.retain(|k, _| live.contains(k));
    }

    fn save_scroll(&mut self, cx: &mut Context<Self>) {
        let view = self.existing_view(self.current_loc());
        if let Some(v) = view {
            let off = v.read(cx).scroll_top();
            let tab = &mut self.tabs[self.active_tab];
            let cur = tab.cursor;
            tab.trail[cur].scroll = Some(off);
        }
    }

    fn show_current(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let loc = self.current_loc().clone();
        if let Some(v) = self.view_for(&loc, window, cx) {
            self.defer_view(v, cx, move |v, cx| {
                if let Some(s) = loc.scroll {
                    v.scroll_to_offset(s);
                } else if let Some(line) = loc.line {
                    v.reveal_line(line, loc.col, cx);
                }
                cx.notify();
            });
        }
        cx.notify();
    }

    pub fn new_source_id(&mut self) -> u64 {
        self.next_source += 1;
        self.next_source
    }

    /// Move to `loc`: in the current tab (adding a trail step, or replacing it when browsing
    /// the same results list), or in a new tab.
    pub fn navigate(
        &mut self,
        mut loc: Loc,
        new_tab: bool,
        origin: Option<Loc>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.save_scroll(cx);
        loc.scroll = None;
        self.new_page(&mut loc);
        let origin = origin.map(|mut o| {
            self.new_page(&mut o);
            o
        });
        if new_tab {
            let mut trail = vec![];
            let origin = origin.or_else(|| {
                let mut here = self.current_loc().clone();
                self.new_page(&mut here);
                Some(here)
            });
            if let Some(o) = origin {
                trail.push(o);
            }
            trail.push(loc);
            let cursor = trail.len() - 1;
            self.tabs.push(Tab { trail, cursor });
            self.active_tab = self.tabs.len() - 1;
        } else {
            let tab = &mut self.tabs[self.active_tab];
            tab.trail.truncate(tab.cursor + 1);
            let same_list = loc.source.is_some() && tab.trail[tab.cursor].source == loc.source;
            if same_list {
                tab.trail[tab.cursor] = loc;
            } else {
                if let Some(o) = origin {
                    tab.trail.push(o);
                }
                tab.trail.push(loc);
                tab.cursor = tab.trail.len() - 1;
            }
        }
        self.prune_pages();
        self.show_current(window, cx);
    }

    pub fn go_to_trail(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.save_scroll(cx);
        let tab = &mut self.tabs[self.active_tab];
        if ix < tab.trail.len() {
            tab.cursor = ix;
        }
        self.show_current(window, cx);
    }

    /// Two-finger horizontal swipes go back and forward, as in Safari: the page follows the
    /// fingers, the one it would go to shows beside it, and on release it either slides the
    /// rest of the way (past a quarter of the width) or springs back. Fingers moving right go
    /// back. Like Safari, a gesture is locked to its axis once it has moved a little: a
    /// sideways one doesn't also scroll the text, nor does its momentum after the fingers
    /// lift. Returns whether to keep the event from the views below.
    fn track_swipe(
        &mut self,
        ev: &ScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        const DECIDE: Pixels = px(6.);
        const MOMENTUM: Duration = Duration::from_millis(1500);
        // Only trackpads report pixels; a mouse wheel's lines are never a swipe.
        let ScrollDelta::Pixels(delta) = ev.delta else {
            return false;
        };
        match ev.touch_phase {
            // The page behind a dialog stays.
            TouchPhase::Started
                if self.picker.is_some() || self.finish.is_some() || self.settings.is_some() =>
            {
                self.swipe = None;
                false
            }
            TouchPhase::Started => {
                self.swipe_id += 1;
                let width = window.viewport_size().width
                    - if self.sidebar_open {
                        self.sidebar_width
                    } else {
                        px(0.)
                    };
                self.swipe = Some(Swipe {
                    id: self.swipe_id,
                    width,
                    ..Default::default()
                });
                cx.notify();
                false
            }
            TouchPhase::Moved => {
                let (can_back, can_forward) = self.can_go();
                let (same_back, same_forward) = self.same_view_steps();
                let Some(sw) = &mut self.swipe else {
                    return false;
                };
                if let Some(ended) = sw.ended {
                    // Momentum: swallowed after a sideways gesture, for a while.
                    if ended.elapsed() > MOMENTUM {
                        sw.ended = None;
                        sw.sideways = None;
                        return false;
                    }
                    return sw.sideways == Some(true);
                }
                sw.moved += delta;
                if sw.sideways.is_none()
                    && (sw.moved.x.abs() >= DECIDE || sw.moved.y.abs() >= DECIDE)
                {
                    sw.sideways = Some(sw.moved.x.abs() > sw.moved.y.abs() * 1.5);
                }
                if sw.sideways != Some(true) {
                    return false;
                }
                let x = sw.moved.x;
                // A step showing the very same page (Changes twice) has nothing to slide in.
                let possible = if x > px(0.) {
                    can_back && !same_back
                } else {
                    can_forward && !same_forward
                };
                // Nothing that way: the page gives a little and resists, as in Safari.
                sw.offset = if possible {
                    x.clamp(-sw.width, sw.width)
                } else {
                    (x * 0.15).clamp(px(-40.), px(40.))
                };
                cx.notify();
                true
            }
            _ => {
                let (can_back, can_forward) = self.can_go();
                let (same_back, same_forward) = self.same_view_steps();
                let Some(sw) = &mut self.swipe else {
                    return false;
                };
                if sw.sideways != Some(true) || sw.ended.is_some() {
                    return false;
                }
                sw.ended = Some(std::time::Instant::now());
                let back = sw.offset > px(0.);
                let possible = if back {
                    can_back && !same_back
                } else {
                    can_forward && !same_forward
                };
                let complete = possible && sw.offset.abs() > sw.width * 0.25;
                let to = if !complete {
                    px(0.)
                } else if back {
                    sw.width
                } else {
                    -sw.width
                };
                sw.settle = Some((
                    sw.offset,
                    to,
                    Tween::new(cx.background_executor().now(), SWIPE_SETTLE, Ease::Out),
                ));
                let id = sw.id;
                let task = cx.spawn_in(window, async move |this, cx| {
                    cx.background_executor().timer(SWIPE_SETTLE).await;
                    let _ = this.update_in(cx, |app, window, cx| {
                        if app.swipe.as_ref().is_none_or(|sw| sw.id != id) {
                            return;
                        }
                        if complete {
                            if back {
                                app.go_back(window, cx);
                            } else {
                                app.go_forward(window, cx);
                            }
                        }
                        if let Some(sw) = &mut app.swipe {
                            sw.offset = px(0.);
                            sw.settle = None;
                            sw.prepared = None;
                        }
                        cx.notify();
                    });
                });
                self._tasks.push(task);
                cx.notify();
                true
            }
        }
    }

    /// Whether going back, and going forward, shows the very same page, which can't be drawn
    /// beside itself: only Changes, which has one page, when it is in the history twice.
    fn same_view_steps(&self) -> (bool, bool) {
        let tab = &self.tabs[self.active_tab];
        let here = &tab.trail[tab.cursor];
        let same = |ix: Option<usize>| {
            ix.and_then(|i| tab.trail.get(i))
                .is_some_and(|l| l.kind == here.kind && l.page == here.page)
        };
        (same(tab.cursor.checked_sub(1)), same(Some(tab.cursor + 1)))
    }

    /// Whether there is somewhere to go back to, and forward to.
    fn can_go(&self) -> (bool, bool) {
        let tab = &self.tabs[self.active_tab];
        (tab.cursor > 0, tab.cursor + 1 < tab.trail.len())
    }

    /// While a swipe is shown: how far the page is shifted, and the view it would go to (none
    /// when it's the same view, or there is nowhere to go). Requests frames while settling.
    fn swipe_slide(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Slide> {
        let now = cx.background_executor().now();
        let sw = self.swipe.as_ref()?;
        let shift = match sw.settle {
            Some((from, to, tween)) => {
                if !tween.done(now) {
                    window.request_animation_frame();
                }
                mix(from, to, tween.at(now))
            }
            None => sw.offset,
        };
        if shift == px(0.) {
            return None;
        }
        let width = sw.width;
        let back = shift > px(0.);
        let tab = &self.tabs[self.active_tab];
        let target_ix = if back {
            tab.cursor.checked_sub(1)
        } else {
            Some(tab.cursor + 1).filter(|i| *i < tab.trail.len())
        };
        let target = target_ix.and_then(|ix| {
            let loc = self.tabs[self.active_tab].trail[ix].clone();
            let current = self.active_view();
            let view = self.view_for(&loc, window, cx)?;
            if Some(&view) == current.as_ref() {
                return None;
            }
            // Show it where it will be once there.
            if self
                .swipe
                .as_ref()
                .is_some_and(|sw| sw.prepared != Some(back))
            {
                if let Some(sw) = &mut self.swipe {
                    sw.prepared = Some(back);
                }
                self.defer_view(view.clone(), cx, move |v, cx| {
                    if let Some(s) = loc.scroll {
                        v.scroll_to_offset(s);
                    } else if let Some(line) = loc.line {
                        v.reveal_line(line, loc.col, cx);
                    }
                    cx.notify();
                });
            }
            Some(view)
        });
        Some(Slide::Pages {
            shift,
            width,
            target,
        })
    }

    pub fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let c = self.tabs[self.active_tab].cursor;
        if c > 0 {
            self.go_to_trail(c - 1, window, cx);
        }
    }

    pub fn go_forward(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tab = &self.tabs[self.active_tab];
        if tab.cursor + 1 < tab.trail.len() {
            self.go_to_trail(tab.cursor + 1, window, cx);
        }
    }

    pub fn go_to_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.current_loc().kind != LocKind::Changes {
            self.go_to_trail(0, window, cx);
            if self.current_loc().kind != LocKind::Changes {
                self.navigate(Loc::changes(), false, None, window, cx);
            }
        }
    }

    pub fn activate_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix < self.tabs.len() && ix != self.active_tab {
            self.save_scroll(cx);
            self.active_tab = ix;
            self.show_current(window, cx);
        }
    }

    pub fn close_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.len() <= 1 {
            return;
        }
        self.save_scroll(cx);
        self.tabs.remove(ix);
        self.prune_pages();
        if self.active_tab >= self.tabs.len() {
            self.active_tab = self.tabs.len() - 1;
        } else if self.active_tab > ix {
            self.active_tab -= 1;
        }
        self.show_current(window, cx);
    }

    pub fn open_file(
        &mut self,
        abs: PathBuf,
        line: Option<u32>,
        col: Option<usize>,
        new_tab: bool,
        source: Option<u64>,
        origin: Option<Loc>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let label = self.loc_label(&abs, line, None);
        let loc = Loc {
            kind: LocKind::File(abs),
            line,
            col,
            label: label.into(),
            scroll: None,
            source,
            page: 0,
        };
        self.navigate(loc, new_tab, origin, window, cx);
    }

    pub fn loc_label(&self, abs: &Path, line: Option<u32>, symbol: Option<&str>) -> String {
        let name = abs
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut s = match line {
            Some(l) => format!("{name}:{l}"),
            None => name,
        };
        if let Some(sym) = symbol {
            s.push(' ');
            s.push_str(sym);
        }
        s
    }

    pub fn reveal_in_changes(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.go_to_changes(window, cx);
        if let Some(v) = self.changes_view.clone() {
            let path = path.to_string();
            self.defer_view(v, cx, move |v, cx| v.reveal_file(&path, cx));
        }
    }

    pub fn active_view(&self) -> Option<Entity<CodeView>> {
        self.existing_view(self.current_loc())
    }

    // ---------------------------------------------------------------- code intelligence

    /// The client to ask about `abs`. `None` if no server can tell: the caller searches for
    /// text instead.
    fn client_for(&mut self, abs: &Path, cx: &mut Context<Self>) -> Option<ClientTask> {
        const RESTARTS: u8 = 3;
        let server = self.servers.first()?.project.server_for(abs)?;
        let ix = self
            .servers
            .iter()
            .position(|s| std::ptr::eq(s.server, server))?;
        let name = self.servers[ix].name();
        let s = &mut self.servers[ix];
        if matches!(s.status, lsp::Status::Failed(_)) && s.restarts < RESTARTS && s.was_running() {
            s.restarts += 1;
            s.client = None;
            s.status = lsp::Status::Idle;
        }
        match &self.servers[ix].status {
            lsp::Status::Ready | lsp::Status::Limited(_) => {}
            lsp::Status::Idle | lsp::Status::Starting | lsp::Status::Indexing(_) => {
                self.notify_info(
                    &format!("{name} is still loading; results may be late or incomplete."),
                    cx,
                );
            }
            lsp::Status::Failed(e) => {
                let msg = format!("{name} unavailable: {e}. Searching for text instead.");
                // Once is enough; the status bar keeps saying so.
                if !std::mem::replace(&mut self.servers[ix].warned, true) {
                    self.notify_error(&msg, cx);
                }
                return None;
            }
        }
        Some(self.client(ix, cx))
    }

    /// Ask a server something, in the background, and again while it finds nothing but is
    /// still loading, for up to `patience`. Also says whether it had settled by then.
    fn ask<F>(
        &self,
        client: ClientTask,
        patience: Duration,
        ask: impl Fn(&LspClient) -> F + Send + 'static,
        cx: &App,
    ) -> Task<anyhow::Result<(Vec<lsp::Location>, bool)>>
    where
        F: Future<Output = anyhow::Result<Vec<lsp::Location>>> + Send,
    {
        const PAUSE: Duration = Duration::from_millis(400);
        let executor = cx.background_executor().clone();
        cx.background_executor().spawn(async move {
            let client = client.await.map_err(|e| anyhow::anyhow!(e))?;
            let mut waited = Duration::ZERO;
            loop {
                // Before asking: it may settle while it answers.
                let settling = client.is_settling();
                let found = match ask(&client).await {
                    // As good as nothing, while it loads.
                    Err(_) if settling && waited < patience => vec![],
                    found => found?,
                };
                if !found.is_empty() || !settling || waited >= patience {
                    return Ok((found, !settling));
                }
                executor.timer(PAUSE).await;
                waited += PAUSE;
            }
        })
    }

    pub fn go_to_definition(
        &mut self,
        abs: PathBuf,
        line: u32,
        col: usize,
        symbol: String,
        new_tab: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.client_for(&abs, cx) else {
            self.search_symbol_text(&symbol, window, cx);
            return;
        };
        let file = abs.clone();
        // Not for long: the page should not jump once the user has moved on.
        let fut = self.ask(
            client,
            Duration::from_secs(10),
            move |c| c.definition(&file, line, col),
            cx,
        );
        let origin = self.origin_loc(&abs, line, &symbol, None);
        let task = cx.spawn_in(window, async move |this, cx| {
            let res = fut.await;
            let _ = this.update_in(cx, |app, window, cx| match res {
                Ok((locs, _)) if locs.len() == 1 => {
                    let l = &locs[0];
                    let label = app.loc_label(&l.path, Some(l.line), Some(&symbol));
                    let loc = Loc { kind: LocKind::File(l.path.clone()), line: Some(l.line), col: Some(l.col), label: label.into(), scroll: None, source: None, page: 0 };
                    let _ = origin;
                    app.navigate(loc, new_tab, None, window, cx);
                }
                Ok((locs, true)) if locs.is_empty() => {
                    app.notify_info(&format!("No definition found for `{symbol}`. Searching for text instead."), cx);
                    app.search_symbol_text(&symbol, window, cx);
                }
                Ok((locs, false)) if locs.is_empty() => app.notify_info(&format!("No definition found for `{symbol}` yet. Try again once the language server has loaded."), cx),
                Ok((locs, _)) => app.show_locations(format!("Definitions of {symbol}"), locs, &symbol, window, cx),
                Err(e) => app.notify_error(&format!("Go to definition failed: {e:#}"), cx),
            });
        });
        self._tasks.push(task);
    }

    fn origin_loc(&self, abs: &Path, line: u32, symbol: &str, suffix: Option<&str>) -> Loc {
        let mut cur = self.current_loc().clone();
        let mut label = self.loc_label(abs, Some(line), Some(symbol));
        if let Some(s) = suffix {
            label = format!("{label} ({s})");
        }
        cur.label = label.into();
        cur.source = None;
        if let Some(v) = self.active_view() {
            let _ = v; // scroll is captured by save_scroll on navigation
        }
        cur
    }

    pub fn find_usages(
        &mut self,
        abs: PathBuf,
        line: u32,
        col: usize,
        symbol: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.client_for(&abs, cx) else {
            self.search_symbol_text(&symbol, window, cx);
            return;
        };
        let file = abs.clone();
        let fut = self.ask(
            client,
            Duration::from_secs(60),
            move |c| c.references(&file, line, col),
            cx,
        );
        let origin = self.origin_loc(&abs, line, &symbol, Some("usages"));
        self.panel_open = true;
        self.panel.update(cx, |p, cx| {
            p.set_loading(format!("Finding usages of {symbol}…"), cx)
        });
        let task = cx.spawn_in(window, async move |this, cx| {
            let res = fut.await;
            let _ = this.update_in(cx, |app, window, cx| match res {
                // Not even its declaration: the server can't tell, as with dynamic code.
                Ok((locs, _)) if locs.is_empty() => {
                    app.notify_info(
                        &format!("No usages found for `{symbol}`. Searching for text instead."),
                        cx,
                    );
                    app.search_symbol_text(&symbol, window, cx);
                }
                Ok((locs, _)) => {
                    let title = format!("Usages of {symbol} — {}", locs.len());
                    let items = app.result_items(&locs);
                    let source = app.new_source_id();
                    app.panel.update(cx, |p, cx| {
                        p.show_results(title, items, source, Some(origin), window, cx)
                    });
                }
                Err(e) => {
                    app.panel
                        .update(cx, |p, cx| p.set_loading(String::new(), cx));
                    app.notify_error(&format!("Find usages failed: {e:#}"), cx);
                }
            });
        });
        self._tasks.push(task);
    }

    fn show_locations(
        &mut self,
        title: String,
        locs: Vec<lsp::Location>,
        symbol: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let items = self.result_items(&locs);
        let source = self.new_source_id();
        let origin = self.origin_loc(Path::new(""), 0, symbol, None);
        self.panel_open = true;
        self.panel.update(cx, |p, cx| {
            p.show_results(title, items, source, Some(origin), window, cx)
        });
    }

    /// Build panel rows for locations, marking those inside the MR's changed lines.
    pub fn result_items(&mut self, locs: &[lsp::Location]) -> Vec<ResultItem> {
        let mut items: Vec<ResultItem> = locs
            .iter()
            .map(|l| {
                let text = std::fs::read_to_string(&l.path)
                    .ok()
                    .and_then(|t| t.lines().nth(l.line as usize - 1).map(|s| s.to_string()))
                    .unwrap_or_default();
                let rel = self.rel_path(&l.path);
                let in_mr = rel
                    .as_deref()
                    .is_some_and(|r| self.is_changed_line(r, l.line));
                ResultItem {
                    path: l.path.clone(),
                    display: rel.unwrap_or_else(|| shorten_external(&l.path)),
                    line: l.line,
                    col: l.col,
                    text,
                    ranges: vec![],
                    in_mr,
                }
            })
            .collect();
        items.sort_by(|a, b| {
            b.in_mr
                .cmp(&a.in_mr)
                .then(a.display.cmp(&b.display))
                .then(a.line.cmp(&b.line))
        });
        items
    }

    pub fn is_changed_line(&self, rel: &str, line: u32) -> bool {
        self.full
            .as_ref()
            .and_then(|d| d.files.iter().find(|f| f.diff.new_path == rel))
            .is_some_and(|f| {
                f.diff
                    .hunks
                    .iter()
                    .flat_map(|h| &h.lines)
                    .any(|l| l.new_no == Some(line) && l.kind == crate::diff_model::LineKind::Added)
            })
    }

    pub fn is_changed_file(&self, rel: &str) -> bool {
        self.full
            .as_ref()
            .is_some_and(|d| d.files.iter().any(|f| f.diff.new_path == rel))
    }

    fn search_symbol_text(&mut self, symbol: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.panel_open = true;
        let s = symbol.to_string();
        self.panel
            .update(cx, |p, cx| p.start_search(Some(s), true, window, cx));
        cx.notify();
    }

    // ---------------------------------------------------------------- comments & review

    pub fn anchor_base(&self) -> Option<(String, String, String)> {
        let s = self.snap.as_ref()?;
        Some((
            s.info.base_sha.clone(),
            s.info.start_sha.clone(),
            s.info.head_sha.clone(),
        ))
    }

    /// Build an anchor on the full MR diff for a line of `path` (old/new numbering).
    /// `direct`: the numbers already come from the full MR diff (Changes view in "All changes" mode).
    /// Otherwise new-side numbers of the head file are mapped onto the full diff.
    pub fn anchor_for(
        &self,
        path: &str,
        old: Option<u32>,
        new: Option<u32>,
        start: Option<(Option<u32>, Option<u32>)>,
        direct: bool,
    ) -> Option<Anchor> {
        let (base, start_sha, head) = self.anchor_base()?;
        let full = self.full.as_ref()?;
        let file = full
            .files
            .iter()
            .find(|f| f.diff.new_path == path || f.diff.old_path == path)?;
        let allow = self.forge.allows_comments_outside_hunks();
        let map = |o: Option<u32>, n: Option<u32>| -> Option<(Option<u32>, Option<u32>)> {
            match (direct, o, n) {
                (true, o, n) => Some((o, n)),
                (false, _, Some(n)) => file.diff.position_for_new_line(n, allow),
                (false, _, None) => None,
            }
        };
        let (old_line, new_line) = map(old, new)?;
        if !allow && !file.diff.contains_position(old_line, new_line) {
            return None;
        }
        let start = start.and_then(|(o, n)| map(o, n));
        Some(Anchor {
            old_path: file.diff.old_path.clone(),
            new_path: file.diff.new_path.clone(),
            old_line,
            new_line,
            start,
            head_sha: head,
            base_sha: base,
            start_sha,
        })
    }

    /// Run a forge action in the background, then refresh. `done` runs on success, once the
    /// refresh has landed, so whatever showed the action in progress can give way to its result
    /// without a gap.
    pub fn forge_action(
        &mut self,
        label: &str,
        action: impl FnOnce(&dyn Forge) -> anyhow::Result<()> + Send + 'static,
        done: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.forge_action_or(label, action, done, |_, _| {}, cx);
    }

    /// [`Self::forge_action`], with `failed` run if the action fails.
    pub fn forge_action_or(
        &mut self,
        label: &str,
        action: impl FnOnce(&dyn Forge) -> anyhow::Result<()> + Send + 'static,
        done: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
        failed: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.busy = Some(label.to_string().into());
        cx.notify();
        let forge = self.forge.clone();
        let task = cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { action(forge.as_ref()) })
                .await;
            let _ = this.update(cx, |app, cx| {
                match res {
                    Ok(()) => app.refresh_then(
                        true,
                        move |app, cx| {
                            app.busy = None;
                            done(app, cx);
                            cx.notify();
                        },
                        cx,
                    ),
                    Err(e) => {
                        app.busy = None;
                        let timed_out = e.downcast_ref::<crate::util::TimedOut>().is_some();
                        if timed_out {
                            app.notify_error(
                                &format!("{e:#}. It may still have gone through: checking."),
                                cx,
                            );
                        } else {
                            app.notify_error(&format!("{e:#}"), cx);
                        }
                        failed(app, cx);
                        // A change that timed out may have been made all the same: show it if so,
                        // rather than invite doing it twice.
                        if timed_out {
                            app.refresh_then(false, |_, _| {}, cx);
                        }
                    }
                }
                cx.notify();
            });
        });
        self._tasks.push(task);
    }

    /// Run a forge action on one thread or note, marked as pending until it's done or failed.
    fn pending_action(
        &mut self,
        op: PendingOp,
        label: &str,
        action: impl FnOnce(&dyn Forge) -> anyhow::Result<()> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        if !self.pending_ops.insert(op.clone()) {
            return;
        }
        let op2 = op.clone();
        self.rebuild_views(cx);
        self.forge_action_or(
            label,
            action,
            move |app, cx| {
                app.pending_ops.remove(&op);
                app.rebuild_views(cx);
            },
            move |app, cx| {
                app.pending_ops.remove(&op2);
                app.rebuild_views(cx);
            },
            cx,
        );
    }

    pub fn post_comment(
        &mut self,
        c: NewComment,
        done: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
        failed: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let label = if c.draft {
            "Saving draft…"
        } else {
            "Posting comment…"
        };
        self.forge_action_or(label, move |f| f.post_comment(&c), done, failed, cx);
    }

    pub fn edit_note(
        &mut self,
        d: Discussion,
        n: Note,
        body: String,
        done: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
        failed: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.forge_action_or(
            "Saving…",
            move |f| f.edit_note(&d, &n, &body),
            done,
            failed,
            cx,
        );
    }

    pub fn delete_note(&mut self, d: Discussion, n: Note, cx: &mut Context<Self>) {
        self.pending_action(
            PendingOp::Delete(n.id.clone()),
            "Deleting…",
            move |f| f.delete_note(&d, &n),
            cx,
        );
    }

    pub fn set_resolved(&mut self, d: Discussion, resolved: bool, cx: &mut Context<Self>) {
        self.pending_action(
            PendingOp::Resolve(d.id.clone()),
            if resolved {
                "Resolving…"
            } else {
                "Reopening…"
            },
            move |f| f.set_resolved(&d, resolved),
            cx,
        );
    }

    pub fn apply_suggestion(&mut self, id: u64, cx: &mut Context<Self>) {
        self.forge_action(
            "Applying suggestion…",
            move |f| f.apply_suggestion(id),
            |app, cx| app.notify_info("Suggestion applied as a new commit.", cx),
            cx,
        );
    }

    pub fn submit_review(
        &mut self,
        outcome: ReviewOutcome,
        summary: String,
        cx: &mut Context<Self>,
    ) {
        let Some(head) = self.snap.as_ref().map(|s| s.info.head_sha.clone()) else {
            return;
        };
        let reviewed = head.clone();
        self.forge_action(
            "Submitting review…",
            move |f| f.submit_review(outcome, &summary, &head),
            move |app, cx| {
                app.reviewed_up_to(reviewed, cx);
                app.finish = None;
                let msg = match outcome {
                    ReviewOutcome::Approve => "Approved.",
                    ReviewOutcome::RequestChanges => "Requested changes.",
                    ReviewOutcome::Comment => "Review submitted.",
                };
                app.notify_info(msg, cx);
            },
            cx,
        );
    }

    pub fn unapprove(&mut self, cx: &mut Context<Self>) {
        self.forge_action("Revoking approval…", |f| f.unapprove(), |_, _| {}, cx);
    }

    pub fn i_approved(&self) -> bool {
        self.snap.as_ref().is_some_and(|s| {
            s.info
                .approved_by
                .iter()
                .any(|u| u.username == s.me.username)
        })
    }

    // ---------------------------------------------------------------- overlays

    pub fn open_picker(&mut self, kind: PickerKind, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.entity().downgrade();
        let files = self.repo_files.clone();
        let picker = cx.new(|cx| Picker::new(this, kind, files, window, cx));
        self.picker = Some(picker);
        cx.notify();
    }

    /// The open file/symbol picker, if any.
    pub fn picker(&self) -> Option<&Entity<Picker>> {
        self.picker.as_ref()
    }

    /// Whether the "Finish review" dialog is open.
    pub fn finish_open(&self) -> bool {
        self.finish.is_some()
    }

    pub fn close_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.picker = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// Symbols matching `query`, from every language server that works; `None` if none does.
    pub fn symbol_query(
        &mut self,
        query: String,
        cx: &mut Context<Self>,
    ) -> Option<Task<anyhow::Result<Vec<lsp::Symbol>>>> {
        let working: Vec<usize> = (0..self.servers.len())
            .filter(|&ix| !matches!(self.servers[ix].status, lsp::Status::Failed(_)))
            .collect();
        if working.is_empty() {
            return None;
        }
        let asked: Vec<_> = working
            .into_iter()
            .map(|ix| {
                let (client, query) = (self.client(ix, cx), query.clone());
                async move {
                    client
                        .await
                        .map_err(|e| anyhow::anyhow!(e))?
                        .workspace_symbols(&query)
                        .await
                }
            })
            .collect();
        Some(cx.background_executor().spawn(async move {
            let (mut found, mut error) = (vec![], None);
            for res in futures::future::join_all(asked).await {
                match res {
                    Ok(symbols) => found.push(symbols),
                    Err(e) => error = Some(e),
                }
            }
            match error {
                Some(e) if found.is_empty() => Err(e),
                _ => Ok(found.into_iter().flatten().collect()),
            }
        }))
    }

    /// The names of the servers that are still loading, such as "rust-analyzer, gopls".
    pub fn servers_loading(&self) -> String {
        let loading =
            |s: &&NavServer| matches!(s.status, lsp::Status::Starting | lsp::Status::Indexing(_));
        self.servers
            .iter()
            .filter(loading)
            .map(|s| s.name())
            .collect::<Vec<_>>()
            .join(", ")
    }

    pub fn open_finish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.entity().downgrade();
        let pending = self.pending_count();
        let supports_rc = self
            .snap
            .as_ref()
            .is_some_and(|s| s.supports_request_changes);
        self.finish =
            Some(cx.new(|cx| FinishReviewModal::new(this, pending, supports_rc, window, cx)));
        cx.notify();
    }

    pub fn close_finish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finish = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn scroll_view(&mut self, to: Scroll, cx: &mut Context<Self>) {
        if let Some(v) = self.active_view() {
            self.defer_view(v, cx, move |v, cx| v.scroll(to, cx));
        }
    }

    pub fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.is_none() {
            let this = cx.entity().downgrade();
            let (clone, files) = (self.clone_path.clone(), self.repo_files.clone());
            self.settings = Some(cx.new(|cx| Settings::new(this, clone, &files, window, cx)));
            cx.notify();
        }
    }

    pub fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(settings) = self.settings.take() {
            settings.update(cx, |s, cx| s.finish(cx));
        }
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// Script commands used by the `dev` feature's UI runner.
    #[cfg(feature = "dev")]
    pub fn dev_command(
        &mut self,
        cmd: &str,
        arg: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let parts: Vec<&str> = arg.split_whitespace().collect();
        let abs = |app: &Self, rel: &str| app.worktree().map(|w| w.join(rel));
        match cmd {
            "scroll" => {
                if let Some(v) = self.active_view() {
                    let row: usize = arg.parse().unwrap_or(0);
                    self.defer_view(v, cx, move |v, cx| {
                        v.scroll_to_offset(ListOffset {
                            item_ix: row,
                            offset_in_item: px(0.),
                        });
                        cx.notify();
                    });
                }
            }
            "next-file" => window.dispatch_action(Box::new(NextFile), cx),
            "viewed" => self.toggle_viewed(arg, cx),
            "search" => {
                self.panel_open = true;
                let q = arg.to_string();
                self.panel
                    .update(cx, |p, cx| p.start_search(Some(q), false, window, cx));
            }
            "find" => {
                if let Some(v) = self.active_view() {
                    let q = arg.to_string();
                    window.defer(cx, move |window, cx| {
                        v.update(cx, |v, cx| v.open_find(window, cx));
                        v.update(cx, |v, cx| v.set_find_query(&q, window, cx));
                    });
                }
            }
            "files" => {
                self.open_picker(PickerKind::Files, window, cx);
                if let Some(p) = self.picker.clone() {
                    let q = arg.to_string();
                    p.update(cx, |p, cx| p.set_query(&q, window, cx));
                }
            }
            "open" => {
                if let Some(a) = parts.first().and_then(|r| abs(self, r)) {
                    let line = parts.get(1).and_then(|l| l.parse().ok());
                    self.open_file(a, line, None, false, None, None, window, cx);
                }
            }
            "def" | "usages" => {
                if let (Some(a), Some(line), Some(col)) = (
                    parts.first().and_then(|r| abs(self, r)),
                    parts.get(1).and_then(|l| l.parse().ok()),
                    parts.get(2).and_then(|c| c.parse().ok()),
                ) {
                    let text = std::fs::read_to_string(&a).unwrap_or_default();
                    let l: String = text
                        .lines()
                        .nth(line as usize - 1)
                        .unwrap_or("")
                        .to_string();
                    let word = super::code_view::word_at(&l, col)
                        .map(|(_, w)| w)
                        .unwrap_or_default();
                    if cmd == "def" {
                        self.go_to_definition(a, line, col, word, false, window, cx);
                    } else {
                        self.find_usages(a, line, col, word, window, cx);
                    }
                }
            }
            "comment" => {
                if let Some(v) = self.active_view() {
                    // `comment general`: the general comment box, under the overview.
                    let row: Option<usize> = arg.parse().ok();
                    window.defer(cx, move |window, cx| {
                        v.update(cx, |v, cx| match row {
                            Some(row) => v.open_composer_at(row, false, window, cx),
                            None => v.open_general_comment(window, cx),
                        })
                    });
                }
            }
            "frames" => {
                #[cfg(feature = "profiler")]
                window.set_debug_frame_overlay_mode(DebugFrameOverlayMode::Full);
            }
            "since" => self.set_mode(DiffMode::Since, window, cx),
            "submit" => {
                if let Some(v) = self.active_view() {
                    let draft = arg == "draft";
                    window.defer(cx, move |window, cx| {
                        v.update(cx, |v, cx| super::threads::submit(v, draft, window, cx))
                    });
                }
            }
            // `sending [draft]`: show the comment box as if sending, without sending.
            "sending" => {
                if let Some(v) = self.active_view() {
                    let draft = arg == "draft";
                    v.update(cx, |v, cx| {
                        if let Some(c) = &mut v.composer {
                            c.submitting = Some(draft);
                        }
                        cx.notify();
                    });
                }
            }
            "back" => self.go_back(window, cx),
            "baseline" => {
                if let Some(repo) = &self.repo {
                    self.baseline = crate::git::git(&repo.main, &["rev-parse", arg])
                        .ok()
                        .map(|s| s.trim().to_string());
                    self.since = None;
                }
            }
            "finish" => self.open_finish(window, cx),
            "toast" => self.notify_error(arg, cx),
            other => eprintln!("[script] unknown command {other}"),
        }
        cx.notify();
    }

    // ---------------------------------------------------------------- rendering

    /// The top bar right of the sidebar. With the sidebar hidden, it also holds what is
    /// otherwise in the sidebar's top strip: the window buttons on the left.
    fn render_header(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let p = palette(cx);
        let inset = cfg!(target_os = "macos") && !self.sidebar_open && !window.is_fullscreen();
        let left_controls = if self.sidebar_open {
            None
        } else {
            window_controls(Side::Left, window, cx)
        };
        let right_controls = window_controls(Side::Right, window, cx);
        let Some(snap) = self.snap.clone() else {
            return self
                .window_drag(
                    h_flex()
                        .h(px(44.))
                        .flex_none()
                        .px_4()
                        .when(inset, |d| d.pl(TRAFFIC_LIGHTS_INSET))
                        .gap_3()
                        .border_b_1()
                        .border_color(p.border),
                    cx,
                )
                .children(left_controls)
                .child(div().flex_1().text_color(p.muted).child(format!(
                    "{} {}",
                    self.target.project,
                    self.target.label()
                )))
                .children(right_controls)
                .into_any_element();
        };
        let info = &snap.info;
        let pending = self.pending_count();
        let badge =
            super::badge::Badge::of(&info.state, info.draft, info.pipeline_status.as_deref());
        let badge_color = badge.color(&p);
        let approved = self.i_approved();
        let approvals = info.approved_by.len();
        let has_baseline = self.since_baseline().is_some();
        let since_tip: SharedString = match (has_baseline, &self.baseline) {
            (true, _) => {
                super::keys::hint("Only what changed since you last reviewed", &ToggleMode, cx)
                    .into()
            }
            (false, Some(_)) => "Nothing new since your last review".into(),
            (false, None) => "No earlier review of yours".into(),
        };
        let mode = self.mode;
        let web_url = info.web_url.clone();

        self.window_drag(
            h_flex()
                .h(px(44.))
                .flex_none()
                .px_4()
                .when(inset, |d| d.pl(TRAFFIC_LIGHTS_INSET))
                .gap_3()
                .border_b_1()
                .border_color(p.border),
            cx,
        )
        .children(left_controls)
        .child(
            h_flex()
                .gap_2()
                .min_w_0()
                .flex_1()
                .overflow_hidden()
                .child(
                    h_flex()
                        .debug_selector(|| "mr-state".into())
                        .flex_none()
                        .gap_1()
                        .text_color(badge_color)
                        .font_weight(FontWeight::MEDIUM)
                        .child(super::icons::icon(badge.icon(), badge_color, px(14.)))
                        .child(badge.label()),
                )
                // Only the number opens the MR on the web: the title is part of the bar that
                // drags the window, and a click meant to move it kept opening the browser.
                .child({
                    let web_url = web_url.clone();
                    let site = if self.target.kind == crate::cli::ForgeKind::GitHub {
                        "Open on GitHub"
                    } else {
                        "Open on GitLab"
                    };
                    in_title_bar(div())
                        .id("mr-number")
                        .debug_selector(|| "mr-number".into())
                        .flex_none()
                        .text_color(p.muted)
                        .cursor_pointer()
                        .hover(|s| s.text_color(p.fg).underline())
                        .tooltip(move |window, cx| {
                            gpui_component::tooltip::Tooltip::new(site).build(window, cx)
                        })
                        .child(self.target.label())
                        .on_click(move |_, _, cx| cx.open_url(&web_url))
                })
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_ellipsis()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(info.title.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .text_color(p.muted)
                        .text_size(LABEL_SIZE)
                        .child(format!("{} → {}", info.source_branch, info.target_branch)),
                )
                .child(self.author_chip(&info.author, cx))
                .when(approvals > 0, |d| {
                    d.child(
                        div()
                            .flex_none()
                            .text_size(LABEL_SIZE)
                            .text_color(p.add_fg)
                            .child(format!(
                                "✓ {approvals} approval{}",
                                if approvals == 1 { "" } else { "s" }
                            )),
                    )
                }),
        )
        .child(
            // A segmented switch, like Claude's: a recessed track with the active option raised.
            in_title_bar(super::switch::sliding(
                cx.entity_id(),
                "mode",
                (mode == DiffMode::Since) as usize,
                vec![
                    super::switch::Choice {
                        id: "mode-all",
                        label: "All changes",
                        icon: None,
                        enabled: true,
                        tip: "Every change in the MR".into(),
                        on_click: Box::new(cx.listener(|app, _, window, cx| {
                            app.set_mode(DiffMode::All, window, cx)
                        })),
                    },
                    super::switch::Choice {
                        id: "mode-since",
                        label: "Since my last review",
                        icon: None,
                        enabled: has_baseline,
                        tip: since_tip,
                        on_click: Box::new(cx.listener(|app, _, window, cx| {
                            app.set_mode(DiffMode::Since, window, cx)
                        })),
                    },
                ],
                cx,
            )),
        )
        .children(self.render_thread_nav(cx))
        .child(
            in_title_bar(h_flex())
                .gap_2()
                .flex_none()
                .when(approved, |d| {
                    d.child(
                        action_button("unapprove", "Revoke approval")
                            .outline()
                            .on_click(cx.listener(|app, _, _, cx| app.unapprove(cx))),
                    )
                })
                .child(
                    action_button(
                        "finish",
                        if pending > 0 {
                            format!("Finish review ({pending} pending)")
                        } else {
                            "Finish review".to_string()
                        },
                    )
                    .debug_selector(|| "finish".into())
                    .primary()
                    .on_click(cx.listener(|app, _, window, cx| app.open_finish(window, cx))),
                ),
        )
        .children(right_controls)
        .into_any_element()
    }

    /// How many threads are unresolved, with buttons to step through them, as in GitLab.
    fn render_thread_nav(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = palette(cx);
        let (open, total) = self.thread_counts();
        if total == 0 {
            return None;
        }
        if open == 0 {
            return Some(
                h_flex()
                    .debug_selector(|| "threads-resolved".into())
                    .flex_none()
                    .gap_1()
                    .text_size(LABEL_SIZE)
                    .text_color(p.add_fg)
                    .child(super::icons::icon(super::icons::CHECK, p.add_fg, px(12.)))
                    .child("All threads resolved")
                    .into_any_element(),
            );
        }
        let step = |id: &'static str, icon: &'static str, tip: String, dir: i32| {
            in_title_bar(div())
                .id(id)
                .debug_selector(move || id.into())
                .flex_none()
                .p_1()
                .rounded_sm()
                .cursor_pointer()
                .hover(|s| s.bg(p.hover))
                .tooltip(move |window, cx| {
                    gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                })
                .child(super::icons::icon(icon, p.muted, px(14.)))
                .on_click(cx.listener(move |app, _, window, cx| app.jump_thread(dir, window, cx)))
        };
        let next = super::keys::hint("Next unresolved thread", &NextThread, cx);
        let prev = super::keys::hint("Previous unresolved thread", &PrevThread, cx);
        let label = format!(
            "{open} unresolved thread{}",
            if open == 1 { "" } else { "s" }
        );
        Some(
            h_flex()
                .flex_none()
                .gap_0p5()
                .child(
                    in_title_bar(h_flex())
                        .id("unresolved-threads")
                        .debug_selector(|| "unresolved-threads".into())
                        .gap_1()
                        .pr_1()
                        .text_color(p.muted)
                        .tooltip(move |window, cx| {
                            gpui_component::tooltip::Tooltip::new(label.clone()).build(window, cx)
                        })
                        .child(super::icons::icon(super::icons::THREADS, p.muted, px(14.)))
                        .child(open.to_string()),
                )
                .child(step("prev-thread", super::icons::CHEVRON_UP, prev, -1))
                .child(step("next-thread", super::icons::CHEVRON_DOWN, next, 1))
                .into_any_element(),
        )
    }

    fn render_trail(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = palette(cx);
        let tab = &self.tabs[self.active_tab];
        let can_back = tab.cursor > 0;
        let can_fwd = tab.cursor + 1 < tab.trail.len();
        let mut crumbs = h_flex().gap_1().min_w_0().overflow_hidden();
        for (i, loc) in tab.trail.iter().enumerate() {
            if i > 0 {
                crumbs = crumbs.child(div().text_color(p.subtle).child("›"));
            }
            let current = i == tab.cursor;
            crumbs = crumbs.child(
                div()
                    .id(("crumb", i))
                    .px_1()
                    .rounded_sm()
                    .whitespace_nowrap()
                    .when(current, |d| {
                        d.text_color(p.fg).font_weight(FontWeight::SEMIBOLD)
                    })
                    .when(!current, |d| {
                        d.text_color(p.accent)
                            .cursor_pointer()
                            .hover(|s| s.bg(p.hover))
                    })
                    .when(i > tab.cursor, |d| d.opacity(0.55))
                    .child(loc.label.clone())
                    .on_click(
                        cx.listener(move |app, _, window, cx| app.go_to_trail(i, window, cx)),
                    ),
            );
        }
        h_flex()
            .h(px(30.))
            .flex_none()
            .px_3()
            .gap_2()
            .text_size(UI_SIZE)
            .border_b_1()
            .border_color(p.border)
            .child(
                h_flex()
                    .gap_0p5()
                    .text_color(p.muted)
                    .child(nav_button(
                        "back",
                        "◀",
                        can_back,
                        p.muted,
                        cx.listener(|app, _, window, cx| app.go_back(window, cx)),
                    ))
                    .child(nav_button(
                        "fwd",
                        "▶",
                        can_fwd,
                        p.muted,
                        cx.listener(|app, _, window, cx| app.go_forward(window, cx)),
                    )),
            )
            .child(crumbs)
            .into_any_element()
    }

    fn render_tabs(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.tabs.len() < 2 {
            return None;
        }
        let p = palette(cx);
        let mut bar = h_flex()
            .h(px(30.))
            .flex_none()
            .border_b_1()
            .border_color(p.border)
            .text_size(UI_SIZE);
        for (i, tab) in self.tabs.iter().enumerate() {
            let active = i == self.active_tab;
            bar = bar.child(
                h_flex()
                    .id(("tab", i))
                    .h_full()
                    .px_3()
                    .gap_2()
                    .border_r_1()
                    .border_color(p.border)
                    .cursor_pointer()
                    .when(active, |d| {
                        d.bg(p.bg)
                            .text_color(p.fg)
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .when(!active, |d| d.text_color(p.muted).bg(p.panel))
                    .child(tab.title())
                    .child(
                        div()
                            .id(("tab-close", i))
                            .text_color(p.subtle)
                            .hover(|s| s.text_color(p.fg))
                            .child("×")
                            .on_click(cx.listener(move |app, _, window, cx| {
                                cx.stop_propagation();
                                app.close_tab(i, window, cx)
                            })),
                    )
                    .on_click(
                        cx.listener(move |app, _, window, cx| app.activate_tab(i, window, cx)),
                    ),
            );
        }
        Some(bar.into_any_element())
    }

    fn render_status(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = palette(cx);
        let servers: Vec<AnyElement> = self
            .servers
            .iter()
            .filter_map(|s| {
                let name = s.name();
                let (text, color) = match &s.status {
                    lsp::Status::Idle => return None,
                    lsp::Status::Starting => (format!("{name} starting…"), p.muted),
                    lsp::Status::Indexing(m) => (format!("{name}: {m}"), p.pending),
                    lsp::Status::Ready => (format!("{name} ready"), p.muted),
                    lsp::Status::Limited(e) => (format!("{name}: {e}"), p.warn),
                    lsp::Status::Failed(e) => (format!("{name}: {e}"), p.subtle),
                };
                let el = div()
                    .debug_selector(|| format!("server:{name}"))
                    .text_color(color)
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(text);
                Some(el.into_any_element())
            })
            .collect();
        let stats = self.diff().map(|d| {
            let add: usize = d.files.iter().map(|f| f.diff.additions()).sum();
            let del: usize = d.files.iter().map(|f| f.diff.deletions()).sum();
            (d.files.len(), add, del)
        });
        h_flex()
            .h(px(24.))
            .flex_none()
            .px_3()
            .gap_4()
            .text_size(LABEL_SIZE)
            .text_color(p.muted)
            .border_t_1()
            .border_color(p.border)
            .children(servers)
            .children(
                self.busy
                    .clone()
                    .map(|b| div().text_color(p.pending).child(b)),
            )
            .children(self.sync_error.clone().map(|e| {
                let since = self
                    .last_synced
                    .map(|t| format!(" · last updated {}", crate::util::human_time_ago(t)))
                    .unwrap_or_default();
                let retry = super::keys::label(&Refresh, cx)
                    .map(|key| format!(" · {key} to retry"))
                    .unwrap_or_default();
                div()
                    .id("sync-error")
                    .debug_selector(|| "sync-error".into())
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(p.warn)
                    .child(format!("Not updating: {e}{since}{retry}"))
            }))
            .child(div().flex_1())
            .children(stats.map(|(n, a, d)| {
                h_flex()
                    .gap_2()
                    .child(format!("{n} files"))
                    .child(div().text_color(p.add_fg).child(format!("+{a}")))
                    .child(div().text_color(p.del_fg).child(format!("−{d}")))
            }))
            .child(
                div()
                    .id("panel-toggle")
                    .cursor_pointer()
                    .hover(|s| s.text_color(p.fg))
                    .child(if self.panel_open {
                        super::keys::hint("Hide panel", &TogglePanel, cx)
                    } else {
                        super::keys::hint("Search", &SearchRepo, cx)
                    })
                    .on_click(cx.listener(|app, _, window, cx| {
                        if app.panel_open {
                            app.panel_open = false;
                        } else {
                            app.panel_open = true;
                            app.panel.update(cx, |p, cx| p.focus_search(window, cx));
                        }
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .id("open-settings")
                    .debug_selector(|| "open-settings".into())
                    .flex_none()
                    .cursor_pointer()
                    .rounded_sm()
                    .p(px(2.))
                    .hover(|s| s.bg(p.hover))
                    .tooltip(|window, cx| {
                        gpui_component::tooltip::Tooltip::new(super::keys::hint(
                            "Settings",
                            &OpenSettings,
                            cx,
                        ))
                        .build(window, cx)
                    })
                    .child(super::icons::icon(super::icons::SETTINGS, p.muted, px(14.)))
                    .on_click(cx.listener(|app, _, window, cx| app.open_settings(window, cx))),
            )
            .into_any_element()
    }

    fn render_banner(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = palette(cx);
        let banner = || {
            h_flex()
                .flex_none()
                .px_4()
                .py_1()
                .gap_3()
                .bg(p.highlight)
                .text_size(UI_SIZE)
        };
        let Some(head) = self.new_head.clone() else {
            return self.servers_held.then(|| {
                banner()
                    .debug_selector(|| "servers-held".into())
                    .child("This comes from a fork. Language servers may run code from it.")
                    .child(
                        action_button("allow-servers", "Start language servers")
                            .debug_selector(|| "allow-servers".into())
                            .outline()
                            .on_click(cx.listener(|app, _, _, cx| app.allow_servers(cx))),
                    )
                    .into_any_element()
            });
        };
        Some(
            banner()
                .child(format!(
                    "New commits were pushed ({}).",
                    &head[..head.len().min(8)]
                ))
                .child(
                    action_button("reload", "Reload")
                        .debug_selector(|| "reload".into())
                        .primary()
                        .on_click(cx.listener(|app, _, window, cx| app.reload(window, cx))),
                )
                .into_any_element(),
        )
    }

    fn render_body(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = palette(cx);
        match &self.state {
            LoadState::Loading(msg) => {
                return v_flex()
                    .size_full()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .text_color(p.muted)
                    .child(msg.clone())
                    .into_any_element();
            }
            LoadState::Failed(e) => {
                return v_flex()
                    .size_full()
                    .items_center()
                    .justify_center()
                    .gap_3()
                    .p_8()
                    .child(
                        div()
                            .text_color(p.del_fg)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Could not open this merge request"),
                    )
                    .child(
                        div()
                            .max_w(px(720.))
                            .text_color(p.muted)
                            .text_size(UI_SIZE)
                            .child(e.clone()),
                    )
                    .child(
                        action_button("retry", "Retry")
                            .outline()
                            .on_click(cx.listener(|app, _, window, cx| app.load(window, cx))),
                    )
                    .into_any_element();
            }
            LoadState::Ready => {}
        }
        let here = self.current_loc().clone();
        let view = self.view_for(&here, window, cx);
        let slide = self.swipe_slide(window, cx);
        let body = match slide {
            None => div().flex_1().min_h_0().children(view),
            // Mid-swipe: the page slides with the fingers, the one it goes to alongside.
            Some(Slide::Pages {
                shift,
                width,
                target,
            }) => {
                let back = shift > px(0.);
                let page = |left: Pixels| {
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .w(width)
                        .left(left)
                        .bg(p.bg)
                };
                // As in Safari: going back, the page slides off to the right over the earlier
                // one, which moves at a third of the speed, so its start (where text is) shows
                // first; going forward, the next page slides in over this one the same way.
                let (under, over) = if back {
                    (target.map(|t| (t, (shift - width) / 3.)), None)
                } else {
                    (None, target.map(|t| (t, width + shift)))
                };
                let current_left = if back { shift } else { shift / 3. };
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .overflow_hidden()
                    .when_some(under, |d, (t, left)| {
                        d.child(page(left).debug_selector(|| "swipe-target".into()).child(t))
                    })
                    .child(
                        page(current_left)
                            .debug_selector(|| "swipe-current".into())
                            .when(back, |d| d.shadow_lg())
                            .children(view),
                    )
                    .when_some(over, |d, (t, left)| {
                        d.child(
                            page(left)
                                .debug_selector(|| "swipe-target".into())
                                .shadow_lg()
                                .child(t),
                        )
                    })
            }
        };
        let main = v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .children(self.render_tabs(cx))
            .child(self.render_trail(cx))
            .child(body)
            .when(self.panel_open, |d| {
                d.child(
                    div()
                        .relative()
                        .h(self.panel_height)
                        .flex_none()
                        .border_t_1()
                        .border_color(p.border)
                        .child(self.panel.clone())
                        .child(
                            // Drag the top edge to resize; double-click it for the default height.
                            div()
                                .id("panel-resize")
                                .debug_selector(|| "panel-resize".into())
                                .absolute()
                                .top(px(-3.))
                                .left_0()
                                .w_full()
                                .h(px(6.))
                                .cursor_row_resize()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|app, ev: &MouseDownEvent, _, cx| {
                                        cx.stop_propagation();
                                        if ev.click_count == 2 {
                                            app.panel_height = PANEL_HEIGHT;
                                            app.finish_panel_resize(cx);
                                        } else {
                                            app.panel_resizing =
                                                Some((ev.position.y, app.panel_height));
                                        }
                                    }),
                                ),
                        ),
                )
            });
        main.into_any_element()
    }

    /// The frosted sidebar: full window height, with the traffic lights in its top strip.
    fn render_sidebar(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let p = palette(cx);
        v_flex()
            .relative()
            .w(self.sidebar_width)
            .flex_none()
            .h_full()
            .bg(p.glass)
            .border_r_1()
            .border_color(p.border)
            .child(
                self.window_drag(h_flex().h(px(44.)).flex_none().w_full().px_4(), cx)
                    .children(window_controls(Side::Left, window, cx)),
            )
            .child(div().flex_1().min_h_0().child(self.sidebar.clone()))
            .child(
                // Drag the edge to resize; double-click it for the default width.
                div()
                    .id("sidebar-resize")
                    .debug_selector(|| "sidebar-resize".into())
                    .absolute()
                    .top_0()
                    .right_0()
                    .w(px(5.))
                    .h_full()
                    .cursor_col_resize()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|app, ev: &MouseDownEvent, _, cx| {
                            // Not a window drag from the strip underneath.
                            cx.stop_propagation();
                            if ev.click_count == 2 {
                                app.sidebar_width = SIDEBAR_WIDTH;
                                app.finish_sidebar_resize(cx);
                            } else {
                                app.sidebar_resizing = true;
                            }
                        }),
                    ),
            )
            .into_any_element()
    }

    fn resize_sidebar(&mut self, ev: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.sidebar_resizing {
            return;
        }
        // The button was released outside the window.
        if ev.pressed_button != Some(MouseButton::Left) {
            self.finish_sidebar_resize(cx);
            return;
        }
        // Always leave room for the code.
        let max = SIDEBAR_MAX
            .min(window.viewport_size().width - px(400.))
            .max(SIDEBAR_MIN);
        self.sidebar_width = ev.position.x.clamp(SIDEBAR_MIN, max);
        cx.notify();
    }

    fn resize_panel(&mut self, ev: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some((start_y, start_height)) = self.panel_resizing else {
            return;
        };
        if ev.pressed_button != Some(MouseButton::Left) {
            self.finish_panel_resize(cx);
            return;
        }
        // Dragging up grows the panel; always leave room for the code above it.
        let max = (window.viewport_size().height - px(240.)).max(PANEL_MIN);
        self.panel_height = (start_height + (start_y - ev.position.y)).clamp(PANEL_MIN, max);
        cx.notify();
    }

    fn finish_panel_resize(&mut self, cx: &mut Context<Self>) {
        self.panel_resizing = None;
        let height = f32::from(self.panel_height);
        Store::update(|s| s.panel_height = Some(height));
        cx.notify();
    }

    fn finish_sidebar_resize(&mut self, cx: &mut Context<Self>) {
        self.sidebar_resizing = false;
        let width = f32::from(self.sidebar_width);
        Store::update(|s| s.sidebar_width = Some(width));
        cx.notify();
    }

    /// Makes `el` move the window when dragged and zoom it on double-click, like a title bar.
    /// Controls inside it (buttons) prevent the default on mouse down and keep their clicks.
    fn window_drag<E: InteractiveElement>(&self, el: E, cx: &mut Context<Self>) -> E {
        if cfg!(windows) {
            // Windows does it all itself, where told that there is a title bar.
            return el.window_control_area(WindowControlArea::Drag);
        }
        el.on_mouse_down(
            MouseButton::Left,
            cx.listener(|app, ev: &MouseDownEvent, window, _| {
                app.drag_armed = false;
                if window.default_prevented() {
                    return;
                }
                if ev.click_count == 2 {
                    if cfg!(target_os = "macos") {
                        window.titlebar_double_click();
                    } else {
                        window.zoom_window();
                    }
                } else {
                    app.drag_armed = true;
                }
            }),
        )
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|app, _, _, _| app.drag_armed = false),
        )
        .on_mouse_move(cx.listener(|app, ev: &MouseMoveEvent, window, _| {
            if ev.pressed_button != Some(MouseButton::Left) {
                app.drag_armed = false;
            } else if std::mem::take(&mut app.drag_armed) {
                window.start_window_move();
            }
        }))
    }
}

/// How often to check for changes (see `ReviewApp::poll`).
const POLL_FOCUSED: Duration = Duration::from_secs(10);
const POLL_BACKGROUND: Duration = Duration::from_secs(60);
/// Full refreshes even when the change marker hasn't moved: it can't see pipeline status.
const FULL_REFRESH_FOCUSED: Duration = Duration::from_secs(120);
const FULL_REFRESH_BACKGROUND: Duration = Duration::from_secs(600);
/// Forges without a change marker refresh in full this often while focused.
const REFRESH_WITHOUT_MARKER: Duration = Duration::from_secs(15);

/// A two-finger trackpad gesture, for swiping back and forward.
#[derive(Default)]
struct Swipe {
    /// Tells a gesture's settling apart from a newer gesture's.
    id: u64,
    moved: Point<Pixels>,
    /// Decided once the gesture has moved a little: sideways or not.
    sideways: Option<bool>,
    /// When the fingers lifted; momentum events follow.
    ended: Option<std::time::Instant>,
    /// How far the page is shifted, following the fingers.
    offset: Pixels,
    /// The width the pages slide across.
    width: Pixels,
    /// After release: sliding from, to.
    settle: Option<(Pixels, Pixels, Tween)>,
    /// Which side's page has been scrolled to where it will show (true: back).
    prepared: Option<bool>,
}

/// A language server for a project in the repository.
pub struct NavServer {
    pub server: &'static Server,
    project: Arc<lsp::Project>,
    /// The project folders it is opened on.
    folders: Vec<PathBuf>,
    client: Option<ClientTask>,
    /// Which start of a server `client` is.
    run: u64,
    pub status: lsp::Status,
    /// Whether the user was told that it doesn't work.
    warned: bool,
    /// How often it was started again after it crashed.
    restarts: u8,
}

impl NavServer {
    fn was_running(&self) -> bool {
        self.client
            .as_ref()
            .and_then(|c| c.peek())
            .is_some_and(|c| c.as_ref().is_ok_and(|c| c.was_running()))
    }

    /// The program that serves, or the one that should.
    pub fn name(&self) -> &'static str {
        self.client
            .as_ref()
            .and_then(|c| c.peek())
            .and_then(|c| c.as_ref().ok())
            .map_or(self.server.name(), |c| c.name())
    }
}

/// A started server, or why it could not start.
type ClientTask = Shared<Task<Result<Arc<LspClient>, String>>>;

/// What a swipe in progress shows.
enum Slide {
    /// The page shifted by `shift`, and the one it goes to beside it.
    Pages {
        shift: Pixels,
        width: Pixels,
        target: Option<Entity<CodeView>>,
    },
}

/// How long a released swipe takes to finish or spring back.
const SWIPE_SETTLE: Duration = Duration::from_millis(220);

const SIDEBAR_WIDTH: Pixels = px(300.);
const SIDEBAR_MIN: Pixels = px(180.);
const SIDEBAR_MAX: Pixels = px(720.);
const PANEL_HEIGHT: Pixels = px(260.);
const PANEL_MIN: Pixels = px(120.);

/// Left padding that clears the macOS traffic lights (see `traffic_light_position` in main.rs).
const TRAFFIC_LIGHTS_INSET: Pixels = px(84.);

/// Keeps clicks on `el`, which is in the title bar, from Windows: it would take them for drags of
/// the window (see `ReviewApp::window_drag`). Elsewhere, the app tells them apart.
fn in_title_bar(el: Div) -> Div {
    if cfg!(windows) { el.occlude() } else { el }
}

pub fn shorten_external(p: &Path) -> String {
    let s = crate::util::slashes(p);
    // Packages may hold packages: the innermost one counts.
    for marker in ["/node_modules/", "/site-packages/"] {
        if let Some((_, rest)) = s.rsplit_once(marker) {
            return rest.to_string();
        }
    }
    // Below the folder for its address.
    if let Some((_, rest)) = s.rsplit_once("/library-code/") {
        return rest.split_once('/').map_or(rest, |(_, r)| r).to_string();
    }
    // Crates, then Go modules and Go's standard library.
    for marker in [
        "/registry/src/",
        "/rustlib/src/rust/",
        "/git/checkouts/",
        "/pkg/mod/",
        "/go/src/",
        "/libexec/src/",
    ] {
        if let Some(ix) = s.find(marker) {
            let rest = &s[ix + marker.len()..];
            // Drop the registry index directory component.
            let rest = if marker == "/registry/src/" {
                rest.split_once('/').map(|(_, r)| r).unwrap_or(rest)
            } else {
                rest
            };
            return rest.to_string();
        }
    }
    s
}

pub fn tag(text: &str, color: Hsla, _cx: &App) -> Div {
    div()
        .flex_none()
        .px_1p5()
        .rounded_sm()
        .border_1()
        .border_color(Hsla { a: 0.4, ..color })
        .text_color(color)
        .text_size(LABEL_SIZE)
        .child(text.to_string())
}

fn nav_button(
    id: &'static str,
    label: &'static str,
    enabled: bool,
    color: Hsla,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .px_1()
        .rounded_sm()
        .text_color(color)
        .when(!enabled, |d| d.opacity(0.3))
        .when(enabled, |d| {
            d.cursor_pointer()
                .hover(|s| s.opacity(0.7))
                .on_click(on_click)
        })
        .child(label)
}

impl Focusable for ReviewApp {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ReviewApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.window_handle = Some(window.window_handle());
        self.window_active = window.is_window_active();
        let p = palette(cx);
        let sidebar = self.sidebar_open.then(|| self.render_sidebar(window, cx));
        let header = self.render_header(window, cx);
        let banner = self.render_banner(cx);
        let body = self.render_body(window, cx);
        let status = self.render_status(cx);
        // No background here: the window is translucent (blurred) and only the sidebar lets it
        // show through. Everything to its right is opaque.
        h_flex()
            .id("review-app")
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .text_color(p.fg)
            // Seen before any scrollable view handles the gesture, which they never stop anyway.
            .child({
                let app = cx.entity().downgrade();
                canvas(
                    |_, _, _| {},
                    move |_, _, window, _| {
                        let app = app.clone();
                        window.on_mouse_event(move |ev: &ScrollEvent, phase, window, cx| {
                            if phase == DispatchPhase::Capture
                                && app
                                    .update(cx, |app, cx| app.track_swipe(ev, window, cx))
                                    .unwrap_or(false)
                            {
                                cx.stop_propagation();
                            }
                        });
                    },
                )
                .absolute()
                .size_0()
            })
            // The mouse's back and forward buttons.
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Back),
                cx.listener(|app, _, window, cx| app.go_back(window, cx)),
            )
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Forward),
                cx.listener(|app, _, window, cx| app.go_forward(window, cx)),
            )
            .on_mouse_move(cx.listener(|app, ev, window, cx| {
                app.resize_sidebar(ev, window, cx);
                app.resize_panel(ev, window, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|app, _, _, cx| {
                    if app.sidebar_resizing {
                        app.finish_sidebar_resize(cx);
                    }
                    if app.panel_resizing.is_some() {
                        app.finish_panel_resize(cx);
                    }
                }),
            )
            .when(self.sidebar_resizing, |d| d.cursor_col_resize())
            .when(self.panel_resizing.is_some(), |d| d.cursor_row_resize())
            .text_size(UI_SIZE)
            .on_action(cx.listener(|app, _: &GoBack, window, cx| app.go_back(window, cx)))
            .on_action(cx.listener(|app, _: &GoForward, window, cx| app.go_forward(window, cx)))
            .on_action(cx.listener(|app, _: &Refresh, _, cx| app.refresh(true, cx)))
            .on_action(cx.listener(|app, _: &FileFinder, window, cx| {
                app.open_picker(PickerKind::Files, window, cx)
            }))
            .on_action(cx.listener(|app, _: &SymbolSearch, window, cx| {
                app.open_picker(PickerKind::Symbols, window, cx)
            }))
            .on_action(cx.listener(|app, _: &SearchRepo, window, cx| {
                app.panel_open = true;
                let sel = app.active_view().and_then(|v| v.read(cx).selected_word());
                app.panel
                    .update(cx, |p, cx| p.start_search(sel, false, window, cx));
                cx.notify();
            }))
            .on_action(cx.listener(|app, _: &FindInView, window, cx| {
                if let Some(v) = app.active_view() {
                    window.defer(cx, move |window, cx| {
                        v.update(cx, |v, cx| v.open_find(window, cx))
                    });
                }
            }))
            .on_action(
                cx.listener(|app, _: &ScrollDown, _, cx| app.scroll_view(Scroll::Lines(3.), cx)),
            )
            .on_action(
                cx.listener(|app, _: &ScrollUp, _, cx| app.scroll_view(Scroll::Lines(-3.), cx)),
            )
            .on_action(cx.listener(|app, _: &ScrollHalfPageDown, _, cx| {
                app.scroll_view(Scroll::Pages(0.5), cx)
            }))
            .on_action(cx.listener(|app, _: &ScrollHalfPageUp, _, cx| {
                app.scroll_view(Scroll::Pages(-0.5), cx)
            }))
            .on_action(
                cx.listener(|app, _: &ScrollPageDown, _, cx| {
                    app.scroll_view(Scroll::Pages(1.), cx)
                }),
            )
            .on_action(
                cx.listener(|app, _: &ScrollPageUp, _, cx| app.scroll_view(Scroll::Pages(-1.), cx)),
            )
            .on_action(cx.listener(|app, _: &ScrollToTop, _, cx| app.scroll_view(Scroll::Top, cx)))
            .on_action(
                cx.listener(|app, _: &ScrollToBottom, _, cx| app.scroll_view(Scroll::Bottom, cx)),
            )
            .on_action(cx.listener(|app, _: &FindNext, _, cx| {
                if let Some(v) = app.active_view() {
                    app.defer_view(v, cx, |v, cx| v.find_step(1, cx));
                }
            }))
            .on_action(cx.listener(|app, _: &FindPrevious, _, cx| {
                if let Some(v) = app.active_view() {
                    app.defer_view(v, cx, |v, cx| v.find_step(-1, cx));
                }
            }))
            .on_action(cx.listener(|app, _: &GoToDefinition, window, cx| {
                if let Some(v) = app.active_view() {
                    window.defer(cx, move |window, cx| {
                        v.update(cx, |v, cx| v.definition_at_cursor(false, window, cx))
                    });
                }
            }))
            .on_action(cx.listener(|app, _: &gpui_component::input::Copy, _, cx| {
                if let Some(v) = app.active_view() {
                    v.update(cx, |v, cx| v.copy_selection(cx));
                }
            }))
            .on_action(cx.listener(|app, _: &CopyLink, _, cx| {
                // Deferred: the link is read from this app, which is being updated here.
                if let Some(v) = app.active_view() {
                    app.defer_view(v, cx, |v, cx| {
                        v.copy_line_link(None, cx);
                    });
                }
            }))
            .on_action(
                cx.listener(|app, _: &gpui_component::input::SelectAll, _, cx| {
                    if let Some(v) = app.active_view() {
                        v.update(cx, |v, cx| v.select_all(cx));
                    }
                }),
            )
            .on_action(cx.listener(|app, _: &FindUsages, window, cx| {
                if let Some(v) = app.active_view() {
                    window.defer(cx, move |window, cx| {
                        v.update(cx, |v, cx| v.usages_at_cursor(window, cx))
                    });
                }
            }))
            .on_action(cx.listener(|app, _: &CloseTab, window, cx| {
                let ix = app.active_tab;
                app.close_tab(ix, window, cx);
            }))
            .on_action(cx.listener(|app, _: &ToggleSidebar, _, cx| {
                app.sidebar_open = !app.sidebar_open;
                cx.notify();
            }))
            .on_action(cx.listener(|app, _: &TogglePanel, _, cx| {
                app.panel_open = !app.panel_open;
                cx.notify();
            }))
            .on_action(cx.listener(|app, _: &FinishReview, window, cx| app.open_finish(window, cx)))
            .on_action(
                cx.listener(|app, _: &OpenSettings, window, cx| app.open_settings(window, cx)),
            )
            .on_action(cx.listener(|_, _: &ToggleFrameStats, window, _| {
                #[cfg(feature = "profiler")]
                window.cycle_debug_frame_overlay_mode();
                let _ = window;
            }))
            .on_action(cx.listener(|app, _: &ToggleNoise, _, cx| app.toggle_noise(cx)))
            .on_action(cx.listener(|app, _: &ToggleMode, window, cx| {
                let m = if app.mode == DiffMode::All {
                    DiffMode::Since
                } else {
                    DiffMode::All
                };
                app.set_mode(m, window, cx);
            }))
            .on_action(cx.listener(|app, _: &NextFile, window, cx| {
                app.go_to_changes(window, cx);
                if let Some(v) = app.changes_view.clone() {
                    app.defer_view(v, cx, |v, cx| v.jump_file(1, cx));
                }
            }))
            .on_action(
                cx.listener(|app, _: &NextThread, window, cx| app.jump_thread(1, window, cx)),
            )
            .on_action(
                cx.listener(|app, _: &PrevThread, window, cx| app.jump_thread(-1, window, cx)),
            )
            .on_action(cx.listener(|app, _: &PrevFile, window, cx| {
                app.go_to_changes(window, cx);
                if let Some(v) = app.changes_view.clone() {
                    app.defer_view(v, cx, |v, cx| v.jump_file(-1, cx));
                }
            }))
            .on_action(cx.listener(|app, _: &Dismiss, window, cx| {
                if app.settings.is_some() {
                    app.close_settings(window, cx);
                } else if app.picker.is_some() {
                    app.close_picker(window, cx);
                } else if app.finish.is_some() {
                    app.close_finish(window, cx);
                } else if let Some(v) = app.active_view() {
                    let closed = v.update(cx, |v, cx| v.dismiss(cx));
                    if !closed && app.panel_open {
                        app.panel_open = false;
                        cx.notify();
                    }
                }
            }))
            .children(sidebar)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .bg(p.bg)
                    .child(header)
                    .children(banner)
                    .child(div().flex_1().min_h_0().flex().child(body))
                    .child(status),
            )
            .children(self.picker.clone().map(|p| {
                modal_layer(
                    p.into_any_element(),
                    cx.listener(|app, _, window, cx| app.close_picker(window, cx)),
                )
            }))
            .children(self.finish.clone().map(|f| {
                modal_layer(
                    f.into_any_element(),
                    cx.listener(|app, _, window, cx| app.close_finish(window, cx)),
                )
            }))
            .children(self.settings.clone().map(|s| {
                modal_layer(
                    s.into_any_element(),
                    cx.listener(|app, _, window, cx| app.close_settings(window, cx)),
                )
            }))
    }
}

fn modal_layer(
    content: AnyElement,
    on_backdrop: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    deferred(
        div()
            .id("modal-layer")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .bg(hsla(0., 0., 0., 0.25))
            .flex()
            .justify_center()
            .pt(px(80.))
            // Nothing behind the dialog scrolls or reacts to the mouse.
            .occlude()
            .on_mouse_down(MouseButton::Left, on_backdrop)
            .child(
                div()
                    .id("modal-content")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(content),
            ),
    )
    .with_priority(1)
}

/// What to change in the local viewed marks (path -> fingerprint) so the diff's files
/// (path, fingerprint) match the platform's: `Some(fingerprint)` marks, `None` clears.
/// Files the platform doesn't list, and those `skip` names, are left alone.
fn remote_viewed_changes<'a>(
    local: &HashMap<String, String>,
    files: impl Iterator<Item = (&'a str, &'a str)>,
    remote: &HashMap<String, bool>,
    skip: impl Fn(&str) -> bool,
) -> Vec<(String, Option<String>)> {
    files
        .filter(|(path, _)| !skip(path))
        .filter_map(|(path, fp)| {
            let remote_viewed = *remote.get(path)?;
            let local_viewed = local.get(path).is_some_and(|f| f == fp);
            match (remote_viewed, local_viewed) {
                (true, false) => Some((path.to_string(), Some(fp.to_string()))),
                (false, true) => Some((path.to_string(), None)),
                _ => None,
            }
        })
        .collect()
}

fn avatar_of(user: &User, image: Option<Arc<Image>>, size: f32) -> Avatar {
    let display = if user.name.is_empty() {
        &user.username
    } else {
        &user.name
    };
    let a = Avatar::new().name(display.clone()).with_size(px(size));
    match image {
        Some(img) => a.src(img),
        None => a,
    }
}

#[cfg(test)]
mod viewed_tests {
    // Not `super::*`: that brings in gpui's `test` attribute.
    use super::remote_viewed_changes;
    use std::collections::HashMap;

    fn map<V: Clone>(items: &[(&str, V)]) -> HashMap<String, V> {
        items
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect()
    }

    #[test]
    fn the_platform_marks_and_clears_files() {
        let local = map(&[
            ("a", "fa".to_string()),
            ("b", "old".to_string()),
            ("c", "fc".to_string()),
        ]);
        let remote = map(&[("a", false), ("b", true), ("c", true), ("d", true)]);
        let files = [
            ("a", "fa"),
            ("b", "fb"),
            ("c", "fc"),
            ("d", "fd"),
            ("e", "fe"),
        ];
        let mut changes = remote_viewed_changes(&local, files.into_iter(), &remote, |_| false);
        changes.sort();
        assert_eq!(
            changes,
            [
                ("a".into(), None),
                ("b".into(), Some("fb".into())),
                ("d".into(), Some("fd".into()))
            ],
            "a unmarked, b re-marked at its current state, c unchanged, d marked, e unknown to the platform"
        );
    }

    #[test]
    fn skipped_files_keep_their_local_state() {
        let local = map(&[("a", "fa".to_string())]);
        let remote = map(&[("a", false), ("b", true)]);
        let files = [("a", "fa"), ("b", "fb")];
        assert!(remote_viewed_changes(&local, files.into_iter(), &remote, |_| true).is_empty());
    }
}
