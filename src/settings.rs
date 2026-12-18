//! The user's `settings.toml`: the theme, the code font and the language servers.
//! The keyboard shortcuts have a file of their own, see `ui::keys`.

use crate::config;
use crate::lsp::SERVERS;
use gpui::{App, BorrowAppContext as _, Global};
use std::collections::{HashMap, HashSet};
use std::ops::RangeInclusive;
use std::path::PathBuf;
use toml::{Table, Value};
use toml_edit::DocumentMut;

/// One of a few values a setting can have, with its name in the file.
pub trait Choice: Copy + Default + PartialEq + 'static {
    const ALL: &'static [(Self, &'static str)];

    fn name(self) -> &'static str {
        Self::ALL
            .iter()
            .find(|(c, _)| *c == self)
            .map_or("", |(_, n)| n)
    }

    fn index(self) -> usize {
        Self::ALL.iter().position(|(c, _)| *c == self).unwrap_or(0)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

impl Choice for Theme {
    const ALL: &'static [(Self, &'static str)] = &[
        (Theme::System, "system"),
        (Theme::Light, "light"),
        (Theme::Dark, "dark"),
    ];
}

/// When language servers may start. Many run a project's own build scripts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StartServers {
    #[default]
    Always,
    /// Only once the user agrees, when the change comes from someone else's fork.
    AskForForks,
    Never,
}

impl Choice for StartServers {
    const ALL: &'static [(Self, &'static str)] = &[
        (StartServers::Always, "always"),
        (StartServers::AskForForks, "ask-for-forks"),
        (StartServers::Never, "never"),
    ];
}

pub const CODE_SIZE: f32 = 12.5;
pub const CODE_SIZES: RangeInclusive<f32> = 8.0..=32.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// The text it was read from.
    text: String,
    pub theme: Theme,
    /// `None` for the platform's own.
    pub code_font: Option<String>,
    pub code_size: f32,
    pub start_servers: StartServers,
    /// The languages (`Server::key`) without a server.
    pub servers_off: HashSet<&'static str>,
    /// The programs to use as servers, by language, as the user wrote them.
    pub server_paths: HashMap<&'static str, String>,
    /// What is wrong in the file. Everything else in it still applies.
    pub problems: Vec<String>,
}

impl Global for Settings {}

pub fn path() -> PathBuf {
    crate::util::config_dir().join("settings.toml")
}

impl Settings {
    pub fn load() -> Self {
        match config::read(&path()) {
            Ok(text) => Self::parse(&text),
            Err(e) => {
                let mut settings = Self::parse("");
                settings.problems.push(e.to_string());
                settings
            }
        }
    }

    fn parse(text: &str) -> Self {
        let mut problems = vec![];
        let mut file: Table = text.parse().unwrap_or_else(|e: toml::de::Error| {
            problems.push(e.to_string().trim_end().to_string());
            Table::new()
        });
        let theme = choice(&mut file, "theme", &mut problems);
        let code_font =
            string(&mut file, "code-font", &mut problems).filter(|f| !f.trim().is_empty());
        let code_size = match file.remove("code-size") {
            None => CODE_SIZE,
            Some(v) => v
                .as_float()
                .or(v.as_integer().map(|i| i as f64))
                .map(|v| v as f32)
                .filter(|v| CODE_SIZES.contains(v))
                .unwrap_or_else(|| {
                    problems.push(format!(
                        "code-size: {v} is not a size from {} to {}",
                        CODE_SIZES.start(),
                        CODE_SIZES.end()
                    ));
                    CODE_SIZE
                }),
        };

        let mut servers = table(&mut file, "language-servers", &mut problems);
        let start_servers = choice(&mut servers, "start", &mut problems);
        let (mut servers_off, mut server_paths) = (HashSet::new(), HashMap::new());
        for server in SERVERS {
            let mut own = table(&mut servers, server.key, &mut problems);
            match own.remove("enabled") {
                None | Some(Value::Boolean(true)) => {}
                Some(Value::Boolean(false)) => {
                    servers_off.insert(server.key);
                }
                Some(v) => {
                    problems.push(format!("{}: enabled is true or false, not {v}", server.key))
                }
            }
            if let Some(path) =
                string(&mut own, "path", &mut problems).filter(|p| !p.trim().is_empty())
            {
                server_paths.insert(server.key, path);
            }
            problems.extend(
                own.keys()
                    .map(|k| format!("{}: unknown setting “{k}”", server.key)),
            );
        }
        problems.extend(servers.keys().map(|k| {
            format!(
                "unknown language “{k}”. Use {}",
                SERVERS.iter().map(|s| s.key).collect::<Vec<_>>().join(", ")
            )
        }));
        problems.extend(file.keys().map(|k| format!("unknown setting “{k}”")));
        Self {
            text: text.into(),
            theme,
            code_font,
            code_size,
            start_servers,
            servers_off,
            server_paths,
            problems,
        }
    }
}

fn choice<C: Choice>(table: &mut Table, name: &str, problems: &mut Vec<String>) -> C {
    let Some(v) = table.remove(name) else {
        return C::default();
    };
    C::ALL
        .iter()
        .find(|(_, n)| v.as_str() == Some(n))
        .map(|(c, _)| *c)
        .unwrap_or_else(|| {
            let names: Vec<String> = C::ALL.iter().map(|(_, n)| format!("\"{n}\"")).collect();
            problems.push(format!("{name}: {v} is not one of {}", names.join(", ")));
            C::default()
        })
}

fn string(table: &mut Table, name: &str, problems: &mut Vec<String>) -> Option<String> {
    match table.remove(name)? {
        Value::String(s) => Some(s),
        v => {
            problems.push(format!("{name}: {v} is not text in quotes"));
            None
        }
    }
}

fn table(parent: &mut Table, name: &str, problems: &mut Vec<String>) -> Table {
    match parent.remove(name) {
        None => Table::new(),
        Some(Value::Table(t)) => t,
        Some(_) => {
            problems.push(format!(
                "“{name}” is a table: put its settings under [{name}]"
            ));
            Table::new()
        }
    }
}

pub fn init(cx: &mut App) {
    cx.set_global(Settings::load());
}

pub fn get(cx: &App) -> &Settings {
    cx.global::<Settings>()
}

/// Read `settings.toml` again if it changed, in an editor or another window. Whether it did.
pub fn reload(cx: &mut App) -> bool {
    let new = Settings::load();
    let changed = new.text != get(cx).text;
    if changed {
        cx.update_global(|s: &mut Settings, _| *s = new);
    }
    changed
}

/// What is wrong in `settings.toml`, as one message.
pub fn problems(cx: &App) -> Option<String> {
    let problems = &get(cx).problems;
    (!problems.is_empty()).then(|| {
        format!(
            "Some settings in {} don’t work.\n{}",
            config::shorten(&path()),
            problems.join("\n")
        )
    })
}

// ---------------------------------------------------------------- changing them

fn edit(cx: &mut App, change: impl FnOnce(&mut DocumentMut)) -> anyhow::Result<()> {
    config::edit(&path(), |_, doc| change(doc))?;
    reload(cx);
    Ok(())
}

pub fn set_theme(theme: Theme, cx: &mut App) -> anyhow::Result<()> {
    edit(cx, |doc| {
        config::set(doc.as_table_mut(), "theme", theme.name().into())
    })
}

pub fn set_code_font(font: Option<&str>, cx: &mut App) -> anyhow::Result<()> {
    edit(cx, |doc| {
        set_or_remove(doc, "code-font", font.map(Into::into))
    })
}

pub fn set_code_size(size: f32, cx: &mut App) -> anyhow::Result<()> {
    edit(cx, |doc| {
        set_or_remove(
            doc,
            "code-size",
            (size != CODE_SIZE).then(|| f64::from(size).into()),
        )
    })
}

pub fn set_start_servers(start: StartServers, cx: &mut App) -> anyhow::Result<()> {
    edit(cx, |doc| {
        config::set(
            config::table(doc.as_table_mut(), "language-servers"),
            "start",
            start.name().into(),
        )
    })
}

pub fn set_server_enabled(key: &str, enabled: bool, cx: &mut App) -> anyhow::Result<()> {
    edit(cx, |doc| {
        set_server(doc, key, "enabled", (!enabled).then(|| false.into()))
    })
}

pub fn set_server_path(key: &str, path: Option<&str>, cx: &mut App) -> anyhow::Result<()> {
    edit(cx, |doc| set_server(doc, key, "path", path.map(Into::into)))
}

/// Leave a language's server to the defaults.
pub fn reset_server(key: &str, cx: &mut App) -> anyhow::Result<()> {
    edit(cx, |doc| {
        set_server(doc, key, "enabled", None);
        set_server(doc, key, "path", None);
    })
}

fn set_or_remove(doc: &mut DocumentMut, name: &str, value: Option<toml_edit::Value>) {
    match value {
        Some(value) => config::set(doc.as_table_mut(), name, value),
        None => {
            doc.remove(name);
        }
    }
}

/// Set something about a language's server, or leave it to the default. A language with
/// nothing set goes from the file.
fn set_server(doc: &mut DocumentMut, key: &str, name: &str, value: Option<toml_edit::Value>) {
    let servers = config::table(doc.as_table_mut(), "language-servers");
    let own = config::table(servers, key);
    match value {
        Some(value) => config::set(own, name, value),
        None => {
            own.remove(name);
        }
    }
    if own.is_empty() {
        servers.remove(key);
    }
    if servers.is_empty() {
        doc.remove("language-servers");
    } else if let Some(table) = doc["language-servers"].as_table_mut() {
        // Only the languages' own headers, unless it has something itself.
        table.set_implicit(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_file_is_the_defaults() {
        let s = Settings::parse("");
        assert_eq!(s.problems, [""; 0]);
        assert_eq!(
            (s.theme, s.code_font, s.code_size, s.start_servers),
            (Theme::System, None, CODE_SIZE, StartServers::Always)
        );
        assert!(s.servers_off.is_empty() && s.server_paths.is_empty());
    }

    #[test]
    fn reads_every_setting() {
        let s = Settings::parse(
            "theme = 'dark'\ncode-font = 'Menlo'\ncode-size = 14\n[language-servers]\nstart = 'ask-for-forks'\nrust.enabled = false\n[language-servers.go]\npath = '~/bin/gopls'",
        );
        assert_eq!(s.problems, [""; 0]);
        assert_eq!(
            (
                s.theme,
                s.code_font.as_deref(),
                s.code_size,
                s.start_servers
            ),
            (Theme::Dark, Some("Menlo"), 14., StartServers::AskForForks)
        );
        assert_eq!(s.servers_off, HashSet::from(["rust"]));
        assert_eq!(s.server_paths["go"], "~/bin/gopls");
    }

    #[test]
    fn a_mistake_leaves_the_rest_working() {
        let s = Settings::parse(
            "theme = 'blue'\ncode-font = 3\ncode-size = 200\nfont = 'x'\n[language-servers]\nstart = true\ncobol.enabled = false\nrust = { enabled = 'no', args = [] }\ngo.enabled = false",
        );
        let problems = s.problems.join("\n");
        for part in [
            "theme: \"blue\"",
            "code-font: 3",
            "code-size: 200",
            "“font”",
            "start: true",
            "“cobol”",
            "rust: enabled",
            "rust: unknown setting “args”",
        ] {
            assert!(
                problems.contains(part),
                "{part} is missing from:\n{problems}"
            );
        }
        assert_eq!(s.problems.len(), 8, "{problems}");
        assert_eq!(s.servers_off, HashSet::from(["go"]));
        assert_eq!(Settings::parse("theme = ").problems.len(), 1);
    }

    #[test]
    fn changes_keep_the_rest_of_the_file() {
        let mut doc: DocumentMut =
            "# Mine\ntheme = 'dark' # always\n\n[language-servers.go]\npath = '/g' # ours\n"
                .parse()
                .unwrap();
        config::set(doc.as_table_mut(), "theme", "light".into());
        set_server(&mut doc, "rust", "enabled", Some(false.into()));
        set_server(&mut doc, "go", "enabled", Some(false.into()));
        assert_eq!(
            doc.to_string(),
            "# Mine\ntheme = \"light\" # always\n\n[language-servers.go]\npath = '/g' # ours\nenabled = false\n\n[language-servers.rust]\nenabled = false\n"
        );
        set_server(&mut doc, "rust", "enabled", None);
        set_server(&mut doc, "go", "enabled", None);
        assert_eq!(
            doc.to_string(),
            "# Mine\ntheme = \"light\" # always\n\n[language-servers.go]\npath = '/g' # ours\n"
        );
        set_server(&mut doc, "go", "path", None);
        assert_eq!(doc.to_string(), "# Mine\ntheme = \"light\" # always\n");
    }
}
