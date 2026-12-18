//! Which language servers run, when, and from where. Changes go to `settings.toml`.

use super::{icon_button, note, reset_button, setting};
use crate::config;
use crate::lsp::{SERVERS, SET_IN_SETTINGS};
use crate::settings::{self, Choice as _, StartServers};
use crate::ui::*;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use std::path::PathBuf;
use std::time::Duration;

/// How long a copied command says so.
const COPIED: Duration = Duration::from_millis(1500);

/// Of a small switch.
const SWITCH_WIDTH: Pixels = px(28.);

pub struct Servers {
    /// Where to look for the programs from.
    clone: PathBuf,
    /// For each of `SERVERS`.
    rows: Vec<Row>,
    looked: bool,
    /// The row whose path is being set.
    editing: Option<usize>,
    /// Whether the languages without a program are listed.
    show_missing: bool,
    /// The row whose install command was just copied, until the task ends.
    copied: Option<(usize, Task<()>)>,
    error: Option<SharedString>,
    _paths: Vec<Subscription>,
}

struct Row {
    /// Whether the repository under review has files in the language.
    used: bool,
    /// Whether there is a program for it, as last known: looking again doesn't move the row.
    installed: Option<bool>,
    /// The path of the program, as typed and as last saved.
    path: Entity<InputState>,
    saved: String,
    /// The program that serves and what it is called, or why there is none. `None` while
    /// looking for it.
    found: Option<Result<(PathBuf, &'static str), String>>,
    _look: Option<Task<()>>,
}

impl Servers {
    pub fn new(
        clone: PathBuf,
        files: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut subs = vec![];
        let rows = SERVERS
            .iter()
            .map(|server| {
                let saved = settings::get(cx)
                    .server_paths
                    .get(server.key)
                    .cloned()
                    .unwrap_or_default();
                let path = cx.new(|cx| InputState::new(window, cx));
                path.update(cx, |i, cx| i.set_value(saved.clone(), window, cx));
                subs.push(
                    cx.subscribe_in(&path, window, |s, _, ev: &InputEvent, window, cx| {
                        // Not while it is typed: each change starts the server again.
                        if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                            for ix in s.save_paths(cx) {
                                s.look_for(ix, window, cx);
                            }
                            // Not when the focus leaves it: what is clicked below it would move away
                            // before the mouse is up.
                            if matches!(ev, InputEvent::PressEnter { .. }) {
                                s.editing = None;
                            }
                            cx.notify();
                        }
                    }),
                );
                Row {
                    used: server.serves_any(files),
                    installed: None,
                    path,
                    saved,
                    found: None,
                    _look: None,
                }
            })
            .collect();
        Self {
            clone,
            rows,
            looked: false,
            editing: None,
            show_missing: false,
            copied: None,
            error: None,
            _paths: subs,
        }
    }

    /// Look for the languages' programs, the first time they show.
    pub fn look(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !std::mem::replace(&mut self.looked, true) {
            for ix in 0..SERVERS.len() {
                self.look_for(ix, window, cx);
            }
        }
    }

    fn look_for(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let row = &mut self.rows[ix];
        let (clone, path) = (
            self.clone.clone(),
            Some(&row.saved)
                .filter(|p| !p.is_empty())
                .map(|p| config::expand(p)),
        );
        // In the background: it runs the candidates.
        let found = cx
            .background_executor()
            .spawn(async move { SERVERS[ix].look(&clone, path) });
        row.found = None;
        row._look = Some(cx.spawn_in(window, async move |this, cx| {
            let found = found.await;
            let _ = this.update_in(cx, |s, window, cx| {
                let shown = found.as_ref().map_or_else(
                    |_| "Path of the program".to_string(),
                    |(path, _)| config::shorten(path),
                );
                s.rows[ix]
                    .path
                    .update(cx, |i, cx| i.set_placeholder(shown, window, cx));
                s.rows[ix].installed = Some(found.is_ok());
                s.rows[ix].found = Some(found);
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn change(
        &mut self,
        change: impl FnOnce(&mut App) -> anyhow::Result<()>,
        cx: &mut Context<Self>,
    ) {
        self.error = change(cx).err().map(|e| format!("{e:#}").into());
        cx.notify();
    }

    /// Save the paths that were typed. Returns the rows they are in.
    pub fn save_paths(&mut self, cx: &mut Context<Self>) -> Vec<usize> {
        let mut changed = vec![];
        for (ix, server) in SERVERS.iter().enumerate() {
            let row = &mut self.rows[ix];
            let typed = row.path.read(cx).value().trim().to_string();
            if typed != row.saved {
                row.saved = typed.clone();
                changed.push(ix);
                self.change(
                    |cx| {
                        settings::set_server_path(
                            server.key,
                            Some(typed.as_str()).filter(|p| !p.is_empty()),
                            cx,
                        )
                    },
                    cx,
                );
            }
        }
        changed
    }

    /// Show the box for the row's path, or hide it again.
    fn toggle_path(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.editing = (self.editing != Some(ix)).then_some(ix);
        if self.editing.is_some() {
            self.rows[ix].path.update(cx, |i, cx| i.focus(window, cx));
        }
        cx.notify();
    }

    fn copy_install(&mut self, ix: usize, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(SERVERS[ix].install().to_string()));
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(COPIED).await;
            let _ = this.update(cx, |s, cx| {
                s.copied = None;
                cx.notify();
            });
        });
        self.copied = Some((ix, task));
        cx.notify();
    }

    fn reset(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let row = &mut self.rows[ix];
        row.saved.clear();
        row.path.update(cx, |i, cx| i.set_value("", window, cx));
        self.change(|cx| settings::reset_server(SERVERS[ix].key, cx), cx);
        self.look_for(ix, window, cx);
    }
}

/// `text` with what is in backticks as inline code, as Markdown shows it.
fn with_code(text: &str, cx: &App) -> Div {
    let p = palette(cx);
    let parts = text
        .split('`')
        .enumerate()
        .filter(|(_, part)| !part.is_empty())
        .map(|(i, part)| {
            let part_is_code = i % 2 == 1;
            div()
                .min_w_0()
                .child(part.to_string())
                .when(part_is_code, |d| {
                    d.px(px(4.))
                        .rounded_sm()
                        .bg(p.track)
                        .font_family(cx.theme().mono_font_family.clone())
                })
        });
    h_flex().min_w_0().flex_wrap().children(parts)
}

impl Render for Servers {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let set = settings::get(cx).clone();
        let choice = |id, label, start: StartServers, tip: &'static str, cx: &mut Context<Self>| {
            switch::Choice {
                id,
                label,
                icon: None,
                enabled: true,
                tip: tip.into(),
                on_click: Box::new(cx.listener(move |s, _, _, cx| {
                    s.change(|cx| settings::set_start_servers(start, cx), cx)
                })),
            }
        };
        let choices = vec![
            choice(
                "start-always",
                "Always",
                StartServers::Always,
                "With every review",
                cx,
            ),
            choice(
                "start-ask",
                "Ask for forks",
                StartServers::AskForForks,
                "Ask first when the change comes from someone else’s fork",
                cx,
            ),
            choice(
                "start-never",
                "Never",
                StartServers::Never,
                "Definitions and usages search for text instead",
                cx,
            ),
        ];
        let start = switch::sliding(
            cx.entity_id(),
            "start-servers",
            set.start_servers.index(),
            choices,
            cx,
        );

        let start_reset = (set.start_servers != StartServers::default()).then(|| {
            reset_button("start-reset", cx).on_click(cx.listener(|s, _, _, cx| {
                s.change(
                    |cx| settings::set_start_servers(StartServers::default(), cx),
                    cx,
                )
            }))
        });

        // Those of the repository first, then others that work or are set up. What is left only
        // matters to someone who wants to install it.
        let (mut used, mut others, mut missing, mut looking) = (vec![], vec![], vec![], false);
        for (ix, (server, row)) in SERVERS.iter().zip(&self.rows).enumerate() {
            let custom = set.servers_off.contains(server.key)
                || set.server_paths.contains_key(server.key)
                || server.env_path().is_some();
            match row.installed {
                _ if row.used => used.push(ix),
                _ if custom => others.push(ix),
                Some(true) => others.push(ix),
                Some(false) => missing.push(ix),
                None => looking = true,
            }
        }
        let render_row = |ix: usize, is_missing: bool, cx: &mut Context<Self>| {
            let (server, row) = (&SERVERS[ix], &self.rows[ix]);
            let key = server.key;
            let on = !set.servers_off.contains(key);
            let path = match server.env_path() {
                Some(path) => Some(
                    div()
                        .text_size(LABEL_SIZE)
                        .text_color(p.muted)
                        .child(format!(
                            "{}, set by {}",
                            config::shorten(&path),
                            server.env()
                        ))
                        .into_any_element(),
                ),
                None if self.editing == Some(ix) || !row.saved.is_empty() => Some(
                    div()
                        .debug_selector(move || format!("server-path:{key}"))
                        .child(Input::new(&row.path).small().disabled(!on))
                        .into_any_element(),
                ),
                None => None,
            };
            let about = h_flex()
                .items_start()
                .gap_1()
                .text_size(LABEL_SIZE)
                .text_color(p.muted);
            let about = match &row.found {
                None => about
                    .child(format!("Looking for {}…", server.program_names()))
                    .into_any_element(),
                Some(Ok((_, name))) => about
                    .debug_selector(move || format!("server-found:{key}"))
                    .items_center()
                    .child(icons::icon(icons::CHECK, p.add_fg, px(11.)))
                    .child(*name)
                    .into_any_element(),
                Some(Err(e)) => {
                    let e = e.strip_suffix(SET_IN_SETTINGS).unwrap_or(e);
                    let e: String = e
                        .chars()
                        .take(1)
                        .flat_map(char::to_uppercase)
                        .chain(e.chars().skip(1))
                        .collect();
                    // Only worth a warning where the user asked for that program.
                    let asked = on && (!row.saved.is_empty() || server.env_path().is_some());
                    let copied = self.copied.as_ref().is_some_and(|(row, _)| *row == ix);
                    let installs = e.contains(&format!("`{}`", server.install()));
                    // The heading above says that it isn't installed.
                    let e = if is_missing && installs {
                        format!("`{}`", server.install())
                    } else {
                        e
                    };
                    let about = about
                        .debug_selector(move || format!("server-missing:{key}"))
                        .when(asked, |d| d.text_color(p.warn))
                        .child(with_code(&e, cx));
                    // The whole line copies the command in it.
                    let group = SharedString::from(format!("server-install:{key}"));
                    about
                        .group(group.clone())
                        .when(installs, |d| {
                            let icon = if copied {
                                icons::icon(icons::CHECK, p.add_fg, px(11.))
                            } else {
                                icons::icon(icons::COPY, p.muted, px(11.))
                            };
                            d.child(
                                // As tall as a line of the text, so it is level with the first. Its
                                // place is kept, so the text doesn't move when it shows.
                                div()
                                    .h(px(18.))
                                    .flex()
                                    .items_center()
                                    .when(!copied, |d| {
                                        d.invisible().group_hover(group, |s| s.visible())
                                    })
                                    .child(icon),
                            )
                        })
                        .id(SharedString::from(format!("server-install:{key}")))
                        .when(installs, |d| {
                            d.cursor_pointer()
                                .hover(|s| s.text_color(p.fg))
                                .tooltip(move |window, cx| {
                                    Tooltip::new(if copied {
                                        "Copied"
                                    } else if server.install_is_address() {
                                        "Copy the address"
                                    } else {
                                        "Copy the command"
                                    })
                                    .build(window, cx)
                                })
                                .on_click(cx.listener(move |s, _, _, cx| s.copy_install(ix, cx)))
                        })
                        .into_any_element()
                }
            };
            let custom = !on || set.server_paths.contains_key(key);
            let button = if custom {
                Some(
                    reset_button(format!("server-reset:{key}"), cx)
                        .on_click(cx.listener(move |s, _, window, cx| s.reset(ix, window, cx))),
                )
            } else if server.env_path().is_none() {
                Some(
                    icon_button(
                        format!("server-set-path:{key}"),
                        icons::PENCIL,
                        "Set the path of the program",
                        cx,
                    )
                    .on_click(cx.listener(move |s, _, window, cx| s.toggle_path(ix, window, cx))),
                )
            } else {
                None
            };
            let line = h_flex()
                .gap_3()
                // There is nothing to turn off where nothing is installed.
                .when(!is_missing, |d| {
                    d.child(
                        div()
                            .debug_selector(move || format!("server-on:{key}"))
                            .w(SWITCH_WIDTH)
                            .flex_none()
                            .child(
                                gpui_component::switch::Switch::new(key)
                                    .small()
                                    .checked(on)
                                    .accessibility_label(server.language)
                                    .on_click(cx.listener(move |s, on: &bool, _, cx| {
                                        let on = *on;
                                        s.change(|cx| settings::set_server_enabled(key, on, cx), cx)
                                    })),
                            ),
                    )
                })
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .when(!on, |d| d.text_color(p.muted))
                        .child(server.language)
                        .child(about),
                )
                .child(div().size(px(20.)).flex_none().children(button));
            // The path goes below, as wide as the text, so neither squeezes the other.
            let path = path.map(|path| {
                h_flex()
                    .gap_3()
                    .pb_1()
                    .when(!is_missing, |d| d.child(div().w(SWITCH_WIDTH).flex_none()))
                    .child(div().flex_1().min_w_0().child(path))
                    .child(div().w(px(20.)).flex_none())
            });
            v_flex()
                .debug_selector(move || format!("server-row:{key}"))
                .gap_2()
                .child(line)
                .children(path)
                .into_any_element()
        };
        let heading = |text: &'static str| {
            div()
                .text_size(LABEL_SIZE)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.muted)
                .child(text.to_uppercase())
        };
        let mut groups: Vec<Div> = vec![];
        for (title, rows) in [("In this repository", used), ("Other languages", others)] {
            if !rows.is_empty() {
                let rows: Vec<AnyElement> = rows
                    .into_iter()
                    .map(|ix| render_row(ix, false, cx))
                    .collect();
                groups.push(v_flex().gap_2().child(heading(title)).children(rows));
            }
        }
        if looking {
            groups.push(
                div()
                    .text_size(LABEL_SIZE)
                    .text_color(p.muted)
                    .child("Looking for the other languages…"),
            );
        } else if !missing.is_empty() {
            let open = self.show_missing;
            let title = h_flex()
                .id("servers-missing")
                .debug_selector(|| "servers-missing".into())
                .gap_1()
                .cursor_pointer()
                .child(icons::chevron(open, p.muted))
                .child(heading("Not installed"))
                .child(
                    div()
                        .text_size(LABEL_SIZE)
                        .text_color(p.subtle)
                        .child(missing.len().to_string()),
                )
                .on_click(cx.listener(|s, _, _, cx| {
                    s.show_missing = !s.show_missing;
                    cx.notify();
                }));
            let rows: Vec<AnyElement> = if open {
                missing
                    .into_iter()
                    .map(|ix| render_row(ix, true, cx))
                    .collect()
            } else {
                vec![]
            };
            groups.push(v_flex().gap_2().child(title).children(rows));
        }

        let error = self
            .error
            .clone()
            .or_else(|| settings::problems(cx).map(Into::into));
        v_flex()
            .gap_4()
            .children(error.map(|e| note(e, true, &p)))
            .child(setting("Start language servers", "They find definitions, symbols and usages. Many run the project’s own build scripts, so a change’s code runs on your computer.", start, start_reset, cx))
            .child(v_flex().gap_4().when(set.start_servers == StartServers::Never, |d| d.opacity(0.5)).children(groups))
    }
}
