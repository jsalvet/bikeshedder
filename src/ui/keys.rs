//! Keyboard shortcuts: the built-in layouts, the user's `keys.toml` on top of them, and how
//! shortcuts are written in tooltips and menus.

use super::*;
use crate::config;
use gpui::{Global, Keystroke, OperatingSystem};
use std::path::PathBuf;
use toml::{Table, Value};
use toml_edit::{DocumentMut, Item, TableLike};

const HOST: OperatingSystem = if cfg!(target_os = "macos") {
    OperatingSystem::Mac
} else if cfg!(windows) {
    OperatingSystem::Windows
} else {
    OperatingSystem::Linux
};

/// The keys of one action in a layout. `secondary` is ⌘ on macOS and Ctrl elsewhere.
struct Keys {
    mac: &'static [&'static str],
    linux: &'static [&'static str],
}

const fn both(keys: &'static [&'static str]) -> Keys {
    Keys {
        mac: keys,
        linux: keys,
    }
}

const fn per_os(mac: &'static [&'static str], linux: &'static [&'static str]) -> Keys {
    Keys { mac, linux }
}

/// An action that keys can run. The JetBrains keys are those of the "macOS" and "Windows"
/// keymaps in JetBrains/intellij-community, under platform/platform-resources/src/keymaps.
struct Command {
    /// What `keys.toml` calls it.
    name: &'static str,
    about: &'static str,
    action: fn() -> Box<dyn Action>,
    vscode: Keys,
    /// `None` in the other layouts keeps VS Code's keys.
    jetbrains: Option<Keys>,
    vim: Option<Keys>,
}

/// The first key of an action is the one its tooltip or menu item shows.
const COMMANDS: &[Command] = &[
    Command {
        name: "go-to-definition",
        about: "Go to definition",
        action: || Box::new(GoToDefinition),
        vscode: both(&["f12"]),
        jetbrains: Some(both(&["secondary-b"])),
        vim: Some(both(&["g d", "f12"])),
    },
    Command {
        name: "find-usages",
        about: "Find usages",
        action: || Box::new(FindUsages),
        vscode: both(&["shift-f12"]),
        jetbrains: Some(both(&["alt-f7"])),
        vim: Some(both(&["g r", "shift-f12"])),
    },
    Command {
        name: "go-back",
        about: "Go back",
        action: || Box::new(GoBack),
        // As in the platform's browsers and in VS Code. In a text field, ⌘← moves the cursor instead.
        vscode: per_os(
            &["cmd-left", "cmd-[", "ctrl--"],
            &["alt-left", "ctrl-[", "ctrl-alt--", "ctrl--"],
        ),
        // GNOME takes Ctrl+Alt+← for itself.
        jetbrains: Some(per_os(
            &["cmd-[", "cmd-alt-left"],
            &["ctrl-alt-left", "alt-left"],
        )),
        vim: Some(per_os(
            &["ctrl-o", "cmd-left", "cmd-["],
            &["ctrl-o", "alt-left"],
        )),
    },
    Command {
        name: "go-forward",
        about: "Go forward",
        action: || Box::new(GoForward),
        // Linux reports the character that Shift makes, without Shift: `ctrl-_`.
        vscode: per_os(
            &["cmd-right", "cmd-]", "ctrl-shift--", "ctrl-_"],
            &["alt-right", "ctrl-]", "ctrl-shift--", "ctrl-_"],
        ),
        jetbrains: Some(per_os(
            &["cmd-]", "cmd-alt-right"],
            &["ctrl-alt-right", "alt-right"],
        )),
        vim: Some(per_os(
            &["ctrl-i", "cmd-right", "cmd-]"],
            &["ctrl-i", "alt-right"],
        )),
    },
    Command {
        name: "next-file",
        about: "Next changed file",
        action: || Box::new(NextFile),
        vscode: both(&["alt-down"]),
        // "Compare Next File" in the diff viewer.
        jetbrains: Some(per_os(
            &["ctrl-shift-right", "alt-down"],
            &["alt-shift-right", "alt-down"],
        )),
        vim: Some(both(&["] f", "alt-down"])),
    },
    Command {
        name: "previous-file",
        about: "Previous changed file",
        action: || Box::new(PrevFile),
        vscode: both(&["alt-up"]),
        jetbrains: Some(per_os(
            &["ctrl-shift-left", "alt-up"],
            &["alt-shift-left", "alt-up"],
        )),
        vim: Some(both(&["[ f", "alt-up"])),
    },
    Command {
        name: "next-thread",
        about: "Next unresolved thread",
        action: || Box::new(NextThread),
        // VS Code's "Go to Next Comment Thread" is Alt+F9.
        vscode: both(&["alt-shift-down", "alt-f9"]),
        jetbrains: None,
        vim: Some(both(&["] t", "alt-shift-down"])),
    },
    Command {
        name: "previous-thread",
        about: "Previous unresolved thread",
        action: || Box::new(PrevThread),
        vscode: both(&["alt-shift-up", "alt-shift-f9"]),
        jetbrains: None,
        vim: Some(both(&["[ t", "alt-shift-up"])),
    },
    Command {
        name: "copy-link",
        about: "Copy link to line",
        action: || Box::new(CopyLink),
        // JetBrains' "Copy Reference".
        vscode: both(&["secondary-alt-shift-c"]),
        jetbrains: None,
        vim: Some(both(&["g y", "secondary-alt-shift-c"])),
    },
    Command {
        name: "go-to-file",
        about: "Go to file",
        action: || Box::new(FileFinder),
        vscode: both(&["secondary-p"]),
        jetbrains: Some(per_os(&["cmd-shift-o"], &["ctrl-shift-n"])),
        vim: None,
    },
    Command {
        name: "go-to-symbol",
        about: "Go to symbol",
        action: || Box::new(SymbolSearch),
        vscode: both(&["secondary-t"]),
        jetbrains: Some(per_os(&["cmd-alt-o"], &["ctrl-alt-shift-n"])),
        vim: None,
    },
    Command {
        name: "find",
        about: "Find in the current view",
        action: || Box::new(FindInView),
        vscode: both(&["secondary-f"]),
        jetbrains: None,
        vim: Some(both(&["/", "secondary-f"])),
    },
    Command {
        name: "find-next",
        about: "Next match",
        action: || Box::new(FindNext),
        vscode: per_os(&["cmd-g", "f3"], &["f3"]),
        jetbrains: None,
        vim: Some(per_os(&["n", "cmd-g"], &["n", "f3"])),
    },
    Command {
        name: "find-previous",
        about: "Previous match",
        action: || Box::new(FindPrevious),
        vscode: per_os(&["cmd-shift-g", "shift-f3"], &["shift-f3"]),
        jetbrains: None,
        vim: Some(per_os(
            &["shift-n", "cmd-shift-g"],
            &["shift-n", "shift-f3"],
        )),
    },
    Command {
        name: "search",
        about: "Search the change or the whole repository",
        action: || Box::new(SearchRepo),
        vscode: both(&["secondary-shift-f"]),
        jetbrains: None,
        vim: None,
    },
    Command {
        name: "toggle-noise",
        about: "Switch Hide noise between Off and your level",
        action: || Box::new(ToggleNoise),
        vscode: both(&["secondary-shift-h"]),
        jetbrains: None,
        vim: None,
    },
    Command {
        name: "toggle-since-review",
        about: "Toggle Since my last review",
        action: || Box::new(ToggleMode),
        vscode: both(&["secondary-shift-m"]),
        jetbrains: None,
        vim: None,
    },
    Command {
        name: "finish-review",
        about: "Finish review",
        action: || Box::new(FinishReview),
        vscode: both(&["secondary-shift-enter"]),
        jetbrains: None,
        vim: None,
    },
    Command {
        name: "refresh",
        about: "Refresh comments",
        action: || Box::new(Refresh),
        vscode: both(&["secondary-r"]),
        jetbrains: Some(per_os(&["cmd-r"], &["ctrl-f5"])),
        vim: None,
    },
    Command {
        name: "toggle-sidebar",
        about: "Toggle the sidebar",
        action: || Box::new(ToggleSidebar),
        vscode: both(&["secondary-b"]),
        jetbrains: Some(per_os(&["cmd-1"], &["alt-1"])),
        vim: None,
    },
    Command {
        name: "toggle-panel",
        about: "Toggle the results panel",
        action: || Box::new(TogglePanel),
        vscode: both(&["secondary-j"]),
        jetbrains: Some(per_os(&["cmd-3"], &["alt-3"])),
        vim: None,
    },
    Command {
        name: "close-tab",
        about: "Close tab",
        action: || Box::new(CloseTab),
        vscode: both(&["secondary-w"]),
        jetbrains: Some(per_os(&["cmd-w"], &["ctrl-f4"])),
        vim: None,
    },
    Command {
        name: "scroll-down",
        about: "Scroll down",
        action: || Box::new(ScrollDown),
        vscode: both(&["down"]),
        jetbrains: None,
        vim: Some(both(&["j", "down"])),
    },
    Command {
        name: "scroll-up",
        about: "Scroll up",
        action: || Box::new(ScrollUp),
        vscode: both(&["up"]),
        jetbrains: None,
        vim: Some(both(&["k", "up"])),
    },
    Command {
        name: "scroll-half-page-down",
        about: "Scroll down half a page",
        action: || Box::new(ScrollHalfPageDown),
        vscode: both(&[]),
        jetbrains: None,
        vim: Some(both(&["ctrl-d"])),
    },
    Command {
        name: "scroll-half-page-up",
        about: "Scroll up half a page",
        action: || Box::new(ScrollHalfPageUp),
        vscode: both(&[]),
        jetbrains: None,
        vim: Some(both(&["ctrl-u"])),
    },
    Command {
        name: "scroll-page-down",
        about: "Scroll down a page",
        action: || Box::new(ScrollPageDown),
        vscode: both(&["pagedown"]),
        jetbrains: None,
        vim: Some(per_os(&["ctrl-f", "pagedown"], &["pagedown"])),
    },
    Command {
        name: "scroll-page-up",
        about: "Scroll up a page",
        action: || Box::new(ScrollPageUp),
        vscode: both(&["pageup"]),
        jetbrains: None,
        vim: Some(per_os(&["ctrl-b", "pageup"], &["pageup"])),
    },
    Command {
        name: "scroll-to-top",
        about: "Scroll to the top",
        action: || Box::new(ScrollToTop),
        vscode: per_os(&["cmd-up", "home"], &["ctrl-home", "home"]),
        jetbrains: None,
        vim: Some(per_os(
            &["g g", "cmd-up", "home"],
            &["g g", "ctrl-home", "home"],
        )),
    },
    Command {
        name: "scroll-to-bottom",
        about: "Scroll to the bottom",
        action: || Box::new(ScrollToBottom),
        vscode: per_os(&["cmd-down", "end"], &["ctrl-end", "end"]),
        jetbrains: None,
        vim: Some(per_os(
            &["shift-g", "cmd-down", "end"],
            &["shift-g", "ctrl-end", "end"],
        )),
    },
    Command {
        name: "dismiss",
        about: "Close what is open: a picker, the find bar, the panel",
        action: || Box::new(Dismiss),
        vscode: both(&["escape"]),
        jetbrains: None,
        vim: None,
    },
    Command {
        name: "toggle-frame-stats",
        about: "Toggle frame timings",
        action: || Box::new(ToggleFrameStats),
        vscode: both(&["secondary-alt-shift-p"]),
        jetbrains: None,
        vim: None,
    },
    Command {
        name: "open-settings",
        about: "Open settings",
        action: || Box::new(OpenSettings),
        vscode: both(&["secondary-,"]),
        jetbrains: Some(per_os(&["cmd-,"], &["ctrl-alt-s"])),
        vim: None,
    },
    Command {
        name: "quit",
        about: "Quit",
        action: || Box::new(Quit),
        vscode: both(&["secondary-q"]),
        jetbrains: None,
        vim: None,
    },
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Layout {
    #[default]
    VsCode,
    JetBrains,
    Vim,
}

impl Layout {
    pub const ALL: [Layout; 3] = [Layout::VsCode, Layout::JetBrains, Layout::Vim];

    fn name(self) -> &'static str {
        match self {
            Layout::VsCode => "vscode",
            Layout::JetBrains => "jetbrains",
            Layout::Vim => "vim",
        }
    }

    fn keys(self, command: &Command, os: OperatingSystem) -> Vec<Shortcut> {
        let keys = match self {
            Layout::VsCode => None,
            Layout::JetBrains => command.jetbrains.as_ref(),
            Layout::Vim => command.vim.as_ref(),
        };
        let keys = keys.unwrap_or(&command.vscode);
        let keys = if os == OperatingSystem::Mac {
            keys.mac
        } else {
            keys.linux
        };
        keys.iter()
            .map(|k| Shortcut::parse(k, os).expect("a valid built-in shortcut"))
            .collect()
    }
}

/// Keys pressed one after the other: usually one, or several as in `g d`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shortcut(Vec<Keystroke>);

impl Shortcut {
    fn parse(source: &str, os: OperatingSystem) -> Result<Self, String> {
        let keys: Option<Vec<Keystroke>> = source
            .split_whitespace()
            .map(|s| {
                Keystroke::parse_with_os(s, os)
                    .ok()
                    .filter(|k| k.key_char.is_none() && is_key(&k.key))
            })
            .collect();
        match keys {
            Some(keys) if !keys.is_empty() => Ok(Self(keys)),
            _ => Err(format!(
                "“{source}” is not a shortcut. Write it like “cmd-shift-f”, “alt-down” or “g d”"
            )),
        }
    }

    /// The keys as pressed, or `None` if one of them can't be in a shortcut.
    pub fn pressed(keys: &[Keystroke]) -> Option<Self> {
        let keys: Vec<Keystroke> = keys
            .iter()
            .map(|k| Keystroke {
                key_char: None,
                ..k.clone()
            })
            .collect();
        let shortcut = Self(keys);
        // It has to survive being written to the file.
        (Self::parse(&shortcut.source(HOST), HOST).as_ref() == Ok(&shortcut)).then_some(shortcut)
    }

    /// As `keys.toml` spells it.
    fn source(&self, os: OperatingSystem) -> String {
        self.0
            .iter()
            .map(|k| k.unparse(os))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// As the platform writes it: `⌘⇧F` on macOS, `Ctrl+Shift+F` elsewhere.
    pub fn label(&self, os: OperatingSystem) -> String {
        self.0
            .iter()
            .map(|k| keystroke_label(k, os))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Whether a text field has its own use for the first key: it types something or edits the text.
    fn edits_text(&self, os: OperatingSystem) -> bool {
        let k = &self.0[0];
        if k.modifiers.control || k.modifiers.platform || k.modifiers.function {
            return false;
        }
        // On macOS, ⌥ with a character types another character.
        if k.modifiers.alt {
            return os == OperatingSystem::Mac && k.key.chars().count() == 1;
        }
        k.key != "escape" && !is_function_key(&k.key)
    }
}

fn is_function_key(key: &str) -> bool {
    key.strip_prefix('f')
        .and_then(|n| n.parse::<u8>().ok())
        .is_some_and(|n| (1..=35).contains(&n))
}

/// Whether `key` names a key, so a misspelled one is reported instead of never matching.
fn is_key(key: &str) -> bool {
    const NAMED: &[&str] = &[
        "enter",
        "tab",
        "space",
        "backspace",
        "delete",
        "escape",
        "insert",
        "left",
        "right",
        "up",
        "down",
        "home",
        "end",
        "pageup",
        "pagedown",
    ];
    key.chars().count() == 1 || is_function_key(key) || NAMED.contains(&key)
}

fn keystroke_label(k: &Keystroke, os: OperatingSystem) -> String {
    let mac = os == OperatingSystem::Mac;
    let m = &k.modifiers;
    let mut label = String::new();
    for (held, on_mac, elsewhere) in [
        (m.function, "fn ", "Fn+"),
        (
            m.platform,
            "⌘",
            if os == OperatingSystem::Windows {
                "Win+"
            } else {
                "Super+"
            },
        ),
        (m.control, "⌃", "Ctrl+"),
        (m.alt, "⌥", "Alt+"),
        (m.shift, "⇧", "Shift+"),
    ] {
        if held {
            label.push_str(if mac { on_mac } else { elsewhere });
        }
    }
    match k.key.as_str() {
        "left" => label.push('←'),
        "right" => label.push('→'),
        "up" => label.push('↑'),
        "down" => label.push('↓'),
        "enter" if mac => label.push('↩'),
        "escape" => label.push_str("Esc"),
        "pageup" => label.push_str("Page Up"),
        "pagedown" => label.push_str("Page Down"),
        key => {
            let mut chars = key.chars();
            label.extend(chars.next().into_iter().flat_map(char::to_uppercase));
            label.push_str(chars.as_str());
        }
    }
    label
}

/// The shortcuts in use.
pub struct Keymap {
    /// The text of `keys.toml` it was read from.
    text: String,
    os: OperatingSystem,
    layout: Layout,
    /// For each of `COMMANDS`, its keys and whether the user set them.
    keys: Vec<(Vec<Shortcut>, bool)>,
    /// What is wrong in `keys.toml`. Everything else in it still applies.
    pub problems: Vec<String>,
}

impl Global for Keymap {}

/// The file with the user's shortcuts.
pub fn path() -> PathBuf {
    crate::util::config_dir().join("keys.toml")
}

impl Keymap {
    /// The user's shortcuts, or the default layout when there is no `keys.toml`.
    pub fn load() -> Self {
        match config::read(&path()) {
            Ok(text) => Self::parse(&text, HOST),
            Err(e) => {
                let mut map = Self::parse("", HOST);
                map.problems.push(e.to_string());
                map
            }
        }
    }

    fn parse(text: &str, os: OperatingSystem) -> Self {
        let mut problems = vec![];
        let mut file: Table = text.parse().unwrap_or_else(|e: toml::de::Error| {
            problems.push(e.to_string().trim_end().to_string());
            Table::new()
        });
        let layout = match file.remove("layout") {
            None => Layout::default(),
            Some(v) => Layout::ALL
                .into_iter()
                .find(|l| v.as_str() == Some(l.name()))
                .unwrap_or_else(|| {
                    problems.push(format!(
                        "unknown layout {v}. Use \"vscode\", \"jetbrains\" or \"vim\""
                    ));
                    Layout::default()
                }),
        };
        let mut set = match file.remove("keys") {
            None => Table::new(),
            Some(Value::Table(t)) => t,
            Some(_) => {
                problems.push("“keys” is a table: put the shortcuts under [keys]".into());
                Table::new()
            }
        };
        problems.extend(
            file.keys()
                .map(|k| format!("unknown setting “{k}”. Shortcuts go under [keys]")),
        );

        let mut taken: Vec<(Shortcut, &str)> = vec![];
        let custom: Vec<Option<Vec<Shortcut>>> = COMMANDS
            .iter()
            .map(|c| {
                let mut keys = match parse_keys(&set.remove(c.name)?, os) {
                    Ok(keys) => keys,
                    Err(e) => {
                        problems.push(format!("{}: {e}", c.name));
                        return None;
                    }
                };
                keys.retain(|k| match taken.iter().find(|(t, _)| t == k) {
                    Some((_, first)) => {
                        if *first != c.name {
                            problems.push(format!(
                                "“{}” is set for both {first} and {}. It runs {first}",
                                k.source(os),
                                c.name
                            ));
                        }
                        false
                    }
                    None => {
                        taken.push((k.clone(), c.name));
                        true
                    }
                });
                Some(keys)
            })
            .collect();
        problems.extend(
            set.keys()
                .map(|k| format!("unknown action “{k}”. Run bs --keys for the list")),
        );

        let keys = COMMANDS
            .iter()
            .zip(custom)
            .map(|(c, custom)| match custom {
                Some(keys) => (keys, true),
                // A key the user gave to another action no longer runs this one.
                None => (
                    layout
                        .keys(c, os)
                        .into_iter()
                        .filter(|k| !taken.iter().any(|(t, _)| t == k))
                        .collect(),
                    false,
                ),
            })
            .collect();
        Self {
            text: text.into(),
            os,
            layout,
            keys,
            problems,
        }
    }

    pub fn os(&self) -> OperatingSystem {
        self.os
    }

    /// The bindings that work everywhere, and those that only work outside text fields.
    fn bindings(&self, cx: &App) -> (Vec<KeyBinding>, Vec<KeyBinding>) {
        let context = |c: &str| Some(KeyBindingContextPredicate::parse(c).unwrap().into());
        let (mut everywhere, mut outside_text) = (vec![], vec![]);
        for (command, (keys, _)) in COMMANDS.iter().zip(&self.keys) {
            for key in keys {
                let action = (command.action)();
                let edits_text = key.edits_text(self.os);
                let context = if edits_text {
                    context(&format!("{CONTEXT} && !Input && !{SETTINGS_CONTEXT}"))
                } else if action.partial_eq(&Quit) {
                    None
                } else {
                    context(CONTEXT)
                };
                let binding =
                    KeyBinding::load(&key.source(self.os), action, context, false, None, cx)
                        .unwrap();
                if edits_text {
                    &mut outside_text
                } else {
                    &mut everywhere
                }
                .push(binding);
            }
        }
        (everywhere, outside_text)
    }

    /// Whether an action has the shortcut `source`, or one that starts with it.
    fn uses(&self, source: &str) -> bool {
        let key = Keystroke::parse_with_os(source, self.os).unwrap();
        self.keys
            .iter()
            .flat_map(|(keys, _)| keys)
            .any(|k| k.0[0] == key)
    }

    fn label(&self, action: &dyn Action) -> Option<String> {
        let ix = COMMANDS
            .iter()
            .position(|c| (c.action)().partial_eq(action))?;
        self.keys[ix].0.first().map(|k| k.label(self.os))
    }

    /// A `keys.toml` with the shortcuts in use, where those of the layout are commented out.
    pub fn to_toml(&self) -> String {
        let mut out = format!(
            "# Bikeshedder's keyboard shortcuts, read from {}\n\
             # when a window opens or gets the focus.\n\n\
             # The shortcuts to start from: \"vscode\", \"jetbrains\" or \"vim\".\n\
             layout = \"{}\"\n\n\
             # To change an action's keys, uncomment its line. Use one shortcut, a list of them, or []\n\
             # for none. \"g d\" is g, then d. \"secondary\" is cmd on macOS and ctrl elsewhere.\n\
             [keys]\n",
            path().display(),
            self.layout.name()
        );
        for (command, (keys, custom)) in COMMANDS.iter().zip(&self.keys) {
            let keys: Vec<Value> = keys
                .iter()
                .map(|k| Value::from(k.source(self.os)))
                .collect();
            let value = match <[Value; 1]>::try_from(keys) {
                Ok([key]) => key,
                Err(keys) => Value::Array(keys),
            };
            out.push_str(&format!(
                "\n# {}\n{}{} = {value}\n",
                command.about,
                if *custom { "" } else { "# " },
                command.name
            ));
        }
        out
    }
}

/// One shortcut or a list of them.
fn parse_keys(value: &Value, os: OperatingSystem) -> Result<Vec<Shortcut>, String> {
    let one = |v: &Value| match v {
        Value::String(s) => Shortcut::parse(s, os),
        v => Err(format!("{v} is not a shortcut. Put it in quotes")),
    };
    match value {
        Value::Array(keys) => keys.iter().map(one).collect(),
        v => Ok(vec![one(v)?]),
    }
}

/// Copy and Select All for the code, as in text fields, unless the user gave the keys to
/// another action. Text fields keep their own.
fn selection_bindings(taken: impl Fn(&str) -> bool, cx: &App) -> Vec<KeyBinding> {
    use gpui_component::input;
    let context = Some(
        KeyBindingContextPredicate::parse(&format!("{CONTEXT} && !Input"))
            .unwrap()
            .into(),
    );
    let keys: [(&str, Box<dyn Action>); 2] = [
        ("secondary-c", Box::new(input::Copy)),
        ("secondary-a", Box::new(input::SelectAll)),
    ];
    keys.into_iter()
        .filter(|(key, _)| !taken(key))
        .map(|(key, action)| {
            KeyBinding::load(key, action, context.clone(), false, None, cx).unwrap()
        })
        .collect()
}

/// The bindings of gpui-component's own controls, which stay while the app's change.
struct ControlBindings(Vec<KeyBinding>);

impl Global for ControlBindings {}

pub fn init(cx: &mut App) {
    let controls = cx.key_bindings().borrow().bindings().cloned().collect();
    cx.set_global(ControlBindings(controls));
    apply(Keymap::load(), cx);
}

fn apply(map: Keymap, cx: &mut App) {
    let mut bindings = cx.global::<ControlBindings>().0.clone();
    let (everywhere, outside_text) = map.bindings(cx);
    bindings.extend(everywhere);
    #[cfg(target_os = "macos")]
    bindings.extend(menu::system_bindings(|key| map.uses(key), cx));
    bindings.extend(selection_bindings(|key| map.uses(key), cx));
    cx.clear_key_bindings();
    cx.bind_keys(bindings);
    // The menu bar shows the keys bound so far. See `menu::set` for why not the others.
    #[cfg(target_os = "macos")]
    menu::set(cx);
    cx.bind_keys(outside_text);
    cx.set_global(map);
}

/// Read `keys.toml` again if it changed, in an editor or another window. Whether it did.
pub fn reload(cx: &mut App) -> bool {
    let map = Keymap::load();
    let changed = map.text != cx.global::<Keymap>().text;
    if changed {
        apply(map, cx);
    }
    changed
}

// ---------------------------------------------------------------- changing them

/// An action as the settings list it.
pub struct Row {
    pub name: &'static str,
    pub about: &'static str,
    /// Its shortcuts, as the platform writes them.
    pub keys: Vec<String>,
    /// Whether the user set them.
    pub custom: bool,
}

pub fn rows(cx: &App) -> Vec<Row> {
    let map = cx.global::<Keymap>();
    let row = |(c, (keys, custom)): (&Command, &(Vec<Shortcut>, bool))| Row {
        name: c.name,
        about: c.about,
        keys: keys.iter().map(|k| k.label(map.os)).collect(),
        custom: *custom,
    };
    COMMANDS.iter().zip(&map.keys).map(row).collect()
}

pub fn layout(cx: &App) -> Layout {
    cx.global::<Keymap>().layout
}

pub fn set_layout(layout: Layout, cx: &mut App) -> anyhow::Result<()> {
    edit(cx, |_, doc| {
        config::set(doc.as_table_mut(), "layout", layout.name().into())
    })
}

/// Give the action in row `ix` a shortcut, in place of its shortcut `at` or as another one.
/// Returns what the keys did before, if anything.
pub fn put(
    ix: usize,
    at: Option<usize>,
    shortcut: Shortcut,
    cx: &mut App,
) -> anyhow::Result<Option<&'static str>> {
    let map = cx.global::<Keymap>();
    let before = map
        .keys
        .iter()
        .enumerate()
        .position(|(i, (keys, _))| i != ix && keys.contains(&shortcut));
    edit(cx, |map, doc| map.put(ix, at, shortcut, doc))?;
    Ok(before.map(|i| COMMANDS[i].about))
}

/// Take the shortcut `at` from the action in row `ix`.
pub fn remove(ix: usize, at: usize, cx: &mut App) -> anyhow::Result<()> {
    edit(cx, |map, doc| {
        let mut keys = map.keys[ix].0.clone();
        keys.remove(at);
        map.write(ix, &keys, doc);
    })
}

/// Give the action in row `ix` the layout's shortcuts again.
pub fn reset(ix: usize, cx: &mut App) -> anyhow::Result<()> {
    edit(cx, |_, doc| unset(doc, COMMANDS[ix].name))
}

impl Keymap {
    fn put(&self, ix: usize, at: Option<usize>, shortcut: Shortcut, doc: &mut DocumentMut) {
        // The layout's shortcuts give way by themselves; the user's own have to be taken away.
        for (i, (keys, custom)) in self.keys.iter().enumerate() {
            if i != ix && *custom && keys.contains(&shortcut) {
                let rest: Vec<Shortcut> =
                    keys.iter().filter(|k| **k != shortcut).cloned().collect();
                self.write(i, &rest, doc);
            }
        }
        let mut keys = self.keys[ix].0.clone();
        match at {
            Some(at) => keys[at] = shortcut.clone(),
            None => keys.push(shortcut.clone()),
        }
        let mut seen = vec![];
        keys.retain(|k| {
            !seen.contains(k) && {
                seen.push(k.clone());
                true
            }
        });
        self.write(ix, &keys, doc);
    }

    /// Set the shortcuts of one action, or leave it to the layout if they are the layout's.
    fn write(&self, ix: usize, keys: &[Shortcut], doc: &mut DocumentMut) {
        let command = &COMMANDS[ix];
        if keys == self.layout.keys(command, self.os) {
            return unset(doc, command.name);
        }
        let value = match keys {
            [key] => key.source(self.os).into(),
            keys => keys
                .iter()
                .map(|k| k.source(self.os))
                .collect::<toml_edit::Array>()
                .into(),
        };
        config::set(
            config::table(doc.as_table_mut(), "keys"),
            command.name,
            value,
        );
    }
}

/// Remove an action from `[keys]`, keeping the comments above it: in a file from `bs --keys`
/// they hold the actions that are commented out.
fn unset(doc: &mut DocumentMut, name: &str) {
    let Some(table) = doc.get_mut("keys").and_then(Item::as_table_like_mut) else {
        return;
    };
    let next = table
        .iter()
        .map(|(k, _)| k.to_string())
        .skip_while(|k| k != name)
        .nth(1);
    let prefix = |table: &dyn TableLike, name: &str| {
        table
            .key(name)
            .and_then(|k| k.leaf_decor().prefix()?.as_str())
            .unwrap_or_default()
            .to_string()
    };
    let comments = prefix(table, name);
    table.remove(name);
    if !comments.contains('#') {
        return;
    }
    match next {
        Some(next) => {
            let both = comments + &prefix(table, &next);
            if let Some(mut key) = table.key_mut(&next) {
                key.leaf_decor_mut().set_prefix(both);
            }
        }
        None => {
            let both = comments + doc.trailing().as_str().unwrap_or_default();
            doc.set_trailing(both);
        }
    }
}

/// Change `keys.toml` and use the result. `change` starts from the file as it is now, should
/// it have changed since it was loaded.
fn edit(cx: &mut App, change: impl FnOnce(&Keymap, &mut DocumentMut)) -> anyhow::Result<()> {
    config::edit(&path(), |text, doc| change(&Keymap::parse(text, HOST), doc))?;
    apply(Keymap::load(), cx);
    Ok(())
}

/// What is wrong in `keys.toml`, as one message.
pub fn problems(cx: &App) -> Option<String> {
    let problems = &cx.global::<Keymap>().problems;
    (!problems.is_empty()).then(|| {
        format!(
            "Some shortcuts in {} don’t work.\n{}",
            config::shorten(&path()),
            problems.join("\n")
        )
    })
}

/// The shortcut of `action` as the platform writes it, unless it has none.
pub fn label(action: &dyn Action, cx: &App) -> Option<String> {
    cx.global::<Keymap>().label(action)
}

/// Whether a shortcut of `action` types in a text field, so it only works outside one.
pub fn types_in_text_fields(action: &dyn Action, cx: &App) -> bool {
    let map = cx.global::<Keymap>();
    let ix = COMMANDS
        .iter()
        .position(|c| (c.action)().partial_eq(action));
    ix.is_some_and(|ix| map.keys[ix].0.iter().any(|k| k.edits_text(map.os)))
}

/// `text` with the shortcut of `action` in brackets, if it has one.
pub fn hint(text: &str, action: &dyn Action, cx: &App) -> String {
    label(action, cx).map_or_else(|| text.to_string(), |key| format!("{text} ({key})"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use OperatingSystem::{Linux, Mac};

    fn keys(map: &Keymap, name: &str) -> Vec<String> {
        let ix = COMMANDS.iter().position(|c| c.name == name).unwrap();
        map.keys[ix].0.iter().map(|k| k.source(map.os)).collect()
    }

    #[test]
    fn layouts_give_each_key_one_action() {
        for os in [Mac, Linux] {
            for layout in Layout::ALL.map(Layout::name) {
                let map = Keymap::parse(&format!("layout = \"{layout}\""), os);
                assert_eq!(map.problems, [""; 0]);
                let mut all: Vec<String> =
                    COMMANDS.iter().flat_map(|c| keys(&map, c.name)).collect();
                let count = all.len();
                all.sort();
                all.dedup();
                assert_eq!(all.len(), count, "{layout} on {os:?} uses a key twice");
            }
        }
    }

    /// The menu bar is built from the first of the two lists, and macOS runs a menu item's
    /// shortcut also while the user types.
    #[test]
    fn keys_that_type_are_bound_apart() {
        let cx = gpui::TestAppContext::single();
        let map = Keymap::parse(
            "layout = 'vim'\n[keys]\ntoggle-panel = ['p', 'alt-p', 'f9']",
            Mac,
        );
        let (everywhere, outside_text) = cx.read(|cx| map.bindings(cx));
        let keys = |bindings: &[KeyBinding], action: &dyn Action| -> Vec<String> {
            let of_action = bindings.iter().filter(|b| b.action().partial_eq(action));
            of_action
                .map(|b| {
                    b.keystrokes()
                        .iter()
                        .map(|k| k.unparse(Mac))
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .collect()
        };
        assert_eq!(keys(&everywhere, &TogglePanel), ["f9"]);
        assert_eq!(keys(&outside_text, &TogglePanel), ["p", "alt-p"]);
        assert_eq!(keys(&everywhere, &FindInView), ["cmd-f"]);
        assert_eq!(keys(&outside_text, &FindInView), ["/"]);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_systems_shortcuts_give_way_to_the_users() {
        assert!(!Keymap::parse("", Mac).uses("cmd-alt-h"));
        assert!(Keymap::parse("[keys]\nfind = 'alt-cmd-h'", Mac).uses("cmd-alt-h"));
        assert!(Keymap::parse("[keys]\nfind = 'cmd-m f'", Mac).uses("cmd-m"));
    }

    #[test]
    fn the_layout_picks_the_platforms_keys() {
        assert_eq!(keys(&Keymap::parse("", Mac), "go-to-file"), ["cmd-p"]);
        assert_eq!(keys(&Keymap::parse("", Linux), "go-to-file"), ["ctrl-p"]);
        assert_eq!(
            keys(&Keymap::parse("layout = 'jetbrains'", Mac), "go-to-file"),
            ["cmd-shift-o"]
        );
        assert_eq!(
            keys(&Keymap::parse("layout = 'jetbrains'", Linux), "go-to-file"),
            ["ctrl-shift-n"]
        );
        assert_eq!(
            keys(&Keymap::parse("layout = 'vim'", Linux), "go-back"),
            ["ctrl-o", "alt-left"]
        );
        assert_eq!(
            keys(&Keymap::parse("layout = 'vim'", Mac), "go-to-file"),
            ["cmd-p"]
        );
        assert_eq!(
            keys(&Keymap::parse("layout = 'jetbrains'", Mac), "next-file"),
            ["ctrl-shift-right", "alt-down"]
        );
        assert_eq!(
            keys(&Keymap::parse("layout = 'jetbrains'", Linux), "refresh"),
            ["ctrl-f5"]
        );
        // What JetBrains IDEs have no key for stays as it is.
        assert_eq!(
            keys(&Keymap::parse("layout = 'jetbrains'", Mac), "toggle-noise"),
            ["cmd-shift-h"]
        );
    }

    #[test]
    fn own_keys_replace_the_layouts() {
        let map = Keymap::parse(
            "[keys]\nnext-file = ['j', 'alt-down']\ntoggle-noise = []\nfind-usages = 'secondary-b'",
            Mac,
        );
        assert_eq!(map.problems, [""; 0]);
        assert_eq!(keys(&map, "next-file"), ["j", "alt-down"]);
        assert_eq!(keys(&map, "toggle-noise"), [""; 0]);
        assert_eq!(keys(&map, "find-usages"), ["cmd-b"]);
        assert_eq!(
            keys(&map, "toggle-sidebar"),
            [""; 0],
            "its key now finds usages"
        );
        assert_eq!(keys(&map, "refresh"), ["cmd-r"]);
    }

    #[test]
    fn a_mistake_leaves_the_rest_working() {
        let map = Keymap::parse(
            "layout = 'emacs'\ntheme = 1\n[keys]\nfind = 'ctrl-foo'\nsearch = 3\nfly = 'f1'\nrefresh = 'f5'\nquit = 'f5'\nnext-file = 'hyper-j'",
            Linux,
        );
        let problems = map.problems.join("\n");
        for part in [
            "\"emacs\"",
            "“theme”",
            "find: “ctrl-foo”",
            "search: 3",
            "“fly”",
            "“f5” is set for both refresh and quit",
            "next-file: “hyper-j”",
        ] {
            assert!(
                problems.contains(part),
                "{part} is missing from:\n{problems}"
            );
        }
        assert_eq!(map.problems.len(), 7, "{problems}");
        assert_eq!(keys(&map, "find"), ["ctrl-f"]);
        assert_eq!(keys(&map, "refresh"), ["f5"]);

        let map = Keymap::parse("layout = ", Linux);
        assert_eq!(map.problems.len(), 1);
        assert_eq!(keys(&map, "find"), ["ctrl-f"]);
    }

    #[test]
    fn keys_that_type_are_left_to_text_fields() {
        let edits = |s, os| Shortcut::parse(s, os).unwrap().edits_text(os);
        for s in ["j", "g d", "shift-g", "?", "space", "down", "enter"] {
            assert!(edits(s, Mac) && edits(s, Linux), "{s}");
        }
        for s in [
            "cmd-j",
            "ctrl-j",
            "f12",
            "shift-f12",
            "escape",
            "alt-down",
            "alt-f7",
        ] {
            assert!(!edits(s, Mac) && !edits(s, Linux), "{s}");
        }
        assert!(edits("alt-j", Mac), "⌥J types a character");
        assert!(!edits("alt-1", Linux));
    }

    #[test]
    fn labels_read_as_on_the_platform() {
        let label = |s, os| Shortcut::parse(s, os).unwrap().label(os);
        assert_eq!(label("secondary-shift-f", Mac), "⌘⇧F");
        assert_eq!(label("secondary-shift-f", Linux), "Ctrl+Shift+F");
        assert_eq!(label("secondary-shift-enter", Mac), "⌘⇧↩");
        assert_eq!(label("alt-down", Linux), "Alt+↓");
        assert_eq!(
            label("secondary-shift-f", OperatingSystem::Windows),
            "Ctrl+Shift+F"
        );
        assert_eq!(label("cmd-f5", OperatingSystem::Windows), "Win+F5");
        assert_eq!(label("ctrl--", Mac), "⌃-");
        assert_eq!(label("g shift-d", Mac), "G ⇧D");
        assert_eq!(label("shift-f12", Mac), "⇧F12");
    }

    /// `text` after `change`, with the problems it has.
    fn changed(text: &str, change: impl FnOnce(&Keymap, &mut DocumentMut)) -> String {
        let mut doc = text.parse().unwrap();
        change(&Keymap::parse(text, Mac), &mut doc);
        let text = doc.to_string();
        assert_eq!(Keymap::parse(&text, Mac).problems, [""; 0], "{text}");
        text
    }

    fn row(name: &str) -> usize {
        COMMANDS.iter().position(|c| c.name == name).unwrap()
    }

    fn shortcut(s: &str) -> Shortcut {
        Shortcut::parse(s, Mac).unwrap()
    }

    #[test]
    fn changes_keep_the_rest_of_the_file() {
        let text = "# Mine\nlayout = 'vscode' # for now\n\n[keys]\n# Vim\nnext-file = 'j' # down\nrefresh = 'f5'\n";
        let text = changed(text, |_, doc| {
            config::set(doc.as_table_mut(), "layout", "jetbrains".into())
        });
        let text = changed(&text, |map, doc| {
            map.put(row("next-file"), None, shortcut("cmd-j"), doc)
        });
        let text = changed(&text, |map, doc| {
            map.put(row("find"), Some(0), shortcut("/"), doc)
        });
        assert_eq!(
            text,
            "# Mine\nlayout = \"jetbrains\" # for now\n\n[keys]\n# Vim\nnext-file = [\"j\", \"cmd-j\"] # down\nrefresh = 'f5'\nfind = \"/\"\n"
        );
        assert_eq!(
            changed("", |map, doc| map.put(
                row("find"),
                Some(0),
                shortcut("/"),
                doc
            )),
            "[keys]\nfind = \"/\"\n"
        );
    }

    #[test]
    fn keys_move_from_the_action_that_had_them() {
        let text = changed("[keys]\nrefresh = ['f5', 'f6']", |map, doc| {
            map.put(row("find"), Some(0), shortcut("f5"), doc)
        });
        let map = Keymap::parse(&text, Mac);
        assert_eq!(
            (keys(&map, "refresh"), keys(&map, "find")),
            (vec!["f6".into()], vec!["f5".into()])
        );
        // Given back, both follow the layout again where they can.
        let text = changed("[keys]\nfind = 'cmd-r'", |map, doc| {
            map.put(row("refresh"), None, shortcut("cmd-r"), doc)
        });
        assert_eq!(text, "[keys]\nfind = []\n");
    }

    #[test]
    fn resetting_keeps_the_commented_out_actions() {
        let printed = Keymap::parse("[keys]\nrefresh = 'f5'\nquit = 'f10'", Mac).to_toml();
        let comments = |text: &str| {
            text.lines()
                .filter(|l| l.starts_with('#'))
                .map(String::from)
                .collect::<Vec<_>>()
        };
        let text = changed(&printed, |_, doc| unset(doc, "refresh"));
        assert!(!text.contains("\nrefresh") && text.contains("\nquit"));
        assert_eq!(comments(&text), comments(&printed));
        let text = changed(&text, |_, doc| unset(doc, "quit"));
        assert!(!text.contains("\nquit"));
        assert_eq!(comments(&text), comments(&printed));
    }

    #[test]
    fn the_printed_file_reads_back_the_same() {
        let map = Keymap::parse(
            "layout = 'jetbrains'\n[keys]\nfind = ['/', '\\', '\"']\nquit = []\nnext-file = 'j'",
            Mac,
        );
        let text = map.to_toml();
        let again = Keymap::parse(&text, Mac);
        assert_eq!(again.problems, [""; 0], "{text}");
        assert_eq!(again.layout, Layout::JetBrains);
        assert_eq!(again.keys, map.keys);
        // Uncommenting every line changes nothing either.
        let all = text
            .lines()
            .map(|l| {
                l.strip_prefix("# ")
                    .filter(|l| l.contains(" = "))
                    .unwrap_or(l)
            })
            .collect::<Vec<_>>()
            .join("\n");
        let all = Keymap::parse(&all, Mac);
        assert_eq!(all.problems, [""; 0]);
        assert!(
            all.keys
                .iter()
                .zip(&map.keys)
                .all(|(a, b)| a.0 == b.0 && a.1)
        );
    }
}
