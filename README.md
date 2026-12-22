# ![Bikeshedder — Native code review for GitHub and GitLab. A Rust diff shows code moved from mix.rs to curve.rs.](docs/bikeshedder.webp)

**Review code without switching branches.** Bikeshedder is a native desktop app for
GitHub pull requests and GitLab merge requests. Each review opens in its own
Git worktree, leaving your current branch and uncommitted changes untouched.

From the project directory, open a review by number.

```sh
bs 128
```

Or run `bs` alone to pick one from a list, starting with those waiting for your review.

[Install](#install) · [Try it locally](#try-it-locally) · [Keyboard shortcuts](#keyboard-shortcuts)

## Features

- **Built for 120 Hz scrolling.** Read thousands of lines in one continuous diff on ProMotion displays.
- **Native macOS look and feel.** A translucent sidebar, standard Mac controls and light and dark modes that follow the system or your choice.
- **Familiar shortcuts.** Use ⌘P for files, ⌘T for symbols and ⌘⇧F to search the diff or the whole repository. Or switch to the JetBrains or Vim layout, or [set your own](#change-the-shortcuts).
- **LSP-powered navigation in 16 languages.** With the language’s server installed, ⌘-click to jump to a definition or press ⇧F12 to find usages.
- **Breadcrumbs and trackpad gestures.** Follow a chain of calls, then swipe back to the exact line you left.
- **Changed words stand out.** In an edited line, the words that changed are highlighted, even when the line moved to another file.
- **Hide noise.** A five-step slider, from Off to Max, folds generated files, mechanical changes, tests and, at its top, docs and comments. Files with open discussions stay visible.
- **Since my last review.** See only what changed after your last review or a checkpoint you set.
- **Inline feedback.** Suggest code changes, preview Markdown and publish drafts together with **Finish review**.

<details>
<summary><strong>Language support</strong></summary>

Diffs, file navigation, text search and inline comments work across languages.

| Language | Syntax | Hide noise | LSP |
| --- | :---: | --- | :---: |
| Rust | Yes | Tree-sitter | Yes |
| Python | Yes | Tree-sitter | Yes |
| TypeScript, TSX | Yes | Tree-sitter | Yes |
| JavaScript, JSX | Yes | Tree-sitter | Yes |
| Go, Java, Kotlin | Yes | Rules | Yes |
| C, C++, C#, Objective-C | Yes | Rules | Yes |
| Swift, Dart, Ruby, PHP | Yes | Rules | Yes |
| Objective-C++ | — | Rules | Yes |
| Scala, Svelte | Yes | Rules | — |
| SQL, TOML, YAML, JSON, Markdown | Yes | Limited | — |
| Shell, Make | Yes | Limited | — |
| HTML, CSS, SCSS, GraphQL, Protobuf | Yes | Generic | — |
| Groovy, Vue | — | Rules | — |
| Other text files | — | Generic | — |

**Syntax highlighting** applies to files up to 4 MiB. Larger files appear as plain text.

**Hide noise** uses Tree-sitter to parse code or language-specific rules to
recognize patterns such as imports. Generic filtering uses file paths and diff
text. Filtering is limited for configuration files and documentation to keep
edits visible.

**LSP navigation** includes go to definition, find usages and workspace symbol
search. Where the server finds nothing, or there is none, the first two search the repository
for the word instead.

It needs the language's server, from your `PATH` or its usual folder. Where the command below is
for macOS only, **Settings** › **Language servers** shows what to do on Windows:

| Language | Server | Install | The repository needs |
| --- | --- | --- | --- |
| Rust | rust-analyzer | `rustup component add rust-analyzer` | `Cargo.toml` at its root |
| Go | gopls | `go install golang.org/x/tools/gopls@latest` | `go.mod` or `go.work` |
| TypeScript, JavaScript | TypeScript 7 or later | `npm install -g typescript@latest` | |
| Python | ty, Pyrefly, basedpyright or Pyright | `uv tool install ty` | |
| C, C++, Objective-C | clangd | Comes with Xcode, or `brew install llvm` | `compile_commands.json`, see below |
| Swift | sourcekit-lsp | Comes with Xcode | `Package.swift` |
| C# | Roslyn | `dotnet tool install --global roslyn-language-server --prerelease` | A solution or project file |
| Java | jdtls | `brew install jdtls` | A Maven or Gradle build |
| Kotlin | Kotlin LSP (alpha) | `brew install JetBrains/utils/kotlin-lsp` | A Maven or Gradle build |
| Ruby | Ruby LSP | `gem install ruby-lsp` | |
| PHP | Intelephense or Phpactor | `npm install -g intelephense` | |
| Dart | Dart SDK | `brew install dart-sdk` | `pubspec.yaml` |

A server starts with the review if the change touches its language, otherwise when you
first use it. rust-analyzer always starts with the review, as it takes longest to load.
The status bar shows what servers are doing, and what they complain about, such as a
missing JDK. A server that crashes starts again the next time you use it.

- **Dependencies:** TypeScript, JavaScript, Python and PHP use the packages installed in
  your clone: `node_modules`, `vendor`, and a virtual environment in `.venv`, `venv` or
  `env`. If the change updates dependencies, you see the versions you have installed.
  On Windows, `node_modules` and `vendor` need Developer Mode, which lets the app create links.
- **C, C++ and Objective-C:** if `compile_commands.json` isn't committed, the app uses the
  one in your clone or a folder right inside it, such as `build/`. Without one, Swift's
  server takes over in repositories with a `Package.swift`.
- **Builds:** to understand a project, some servers run its build or download its
  dependencies, for changes from forks too.

To use another copy of a server, set its variable to the executable's path:
`BIKESHEDDER_RUST_ANALYZER`, `BIKESHEDDER_GOPLS`, `BIKESHEDDER_TYPESCRIPT_LSP`,
`BIKESHEDDER_PYTHON_LSP`, `BIKESHEDDER_CLANGD`, `BIKESHEDDER_SOURCEKIT_LSP`,
`BIKESHEDDER_CSHARP_LSP`, `BIKESHEDDER_JDTLS`, `BIKESHEDDER_KOTLIN_LSP`,
`BIKESHEDDER_RUBY_LSP`, `BIKESHEDDER_PHP_LSP` or `BIKESHEDDER_DART`.

</details>

<details>
<summary><strong>What does Hide noise fold?</strong></summary>

Click the level next to **Changed** to open the slider. Each step hides what the
one before it does, and more; the card shows how many files and lines that is for
the change you are reviewing. Hidden files leave the changed-files list and
collapse in the continuous diff. Within other files, folded lines carry their
reason. The level starts at **High** and is remembered. Press ⌘⇧H to switch
between **Off** and your level.

| Level | Also hides |
| --- | --- |
| Off | Nothing; generated files start collapsed |
| Low | Generated files: lockfiles, minified bundles, snapshots and files marked `@generated` or `DO NOT EDIT` |
| Medium | Mechanical changes: imports, re-exports, formatting, renames and moved code |
| High | Tests: test files and changes confined to Rust `#[cfg(test)]` blocks |
| Max | Comment edits, side-effect imports, docs, changelogs, translations, CI configuration and dependency version bumps |

Files with unresolved discussions stay visible at every level, and so do
configuration files and migrations unless only their version numbers changed.
If a level would hide the entire change, it shows everything.

The filter respects `linguist-generated` and `gitlab-generated` in `.gitattributes`.
To hide another generated file, such as an API spec, mark it with `linguist-generated`;
to show a file the filter hides, mark it with `-linguist-generated`.

</details>

## Install

On macOS, install the `bs` command with Homebrew.

```sh
brew install jsalvet/tap/bikeshedder
```

On macOS or Linux, you can also build it with Cargo. On Debian or Ubuntu, first install
`libxkbcommon-dev`, `libxkbcommon-x11-dev` and `libfontconfig-dev`.

```sh
cargo install bikeshedder --locked
```

On Windows 10 or 11, run this in PowerShell. Run it again to update.

```powershell
irm https://bikeshedder.app/install.ps1 | iex
```

It installs `bs` for your user account from the
[latest release](https://github.com/jsalvet/bikeshedder/releases/latest), which also has the zip.
To build it with Cargo instead, first install the
[Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/) with
**Desktop development with C++**.

To build from a checkout of this repository, run `cargo install --path . --locked`.
You’ll need Git to use the app.

| To use | Set up |
| --- | --- |
| GitHub pull requests | Sign in with `gh auth login` |
| GitLab merge requests | Sign in with `glab auth login` |
| Definitions, symbols and usages | Install the language's server, listed under **Language support** |

Bikeshedder uses your existing CLI login. You only need the CLI for the service
you use.

### Try it locally

Inside a Git repository, review the latest commit without a GitHub or GitLab
account. Comments stay on your machine.

```sh
bs --local HEAD~1..HEAD
```

To review a whole branch, use `bs --local main..my-branch` with your own branch names.

### Pick a review

Run `bs` without arguments to list open pull requests and merge requests, on every GitHub
and GitLab host you are signed in to.

```sh
bs
```

| List | Shows | Shortcut |
| --- | --- | --- |
| Repository | Everything in the project of the clone you run `bs` in | ⌘1 |
| For review | Those waiting for your review, or that of your GitHub teams | ⌘2 |
| Mine | Those you opened | ⌘3 |
| All | Everything in your projects, [those you have cloned](#your-projects) first | ⌘4 |

`bs` starts with the first list. Outside a clone there is no **Repository**, and the others move
up to ⌘1 to ⌘3.

Type to filter by title, project, number, author or branch, then press Enter or click to open one.
Paste the URL of a review to open it, whether it is on a list or not.
Inside a clone, its own project comes first in every list. Press ⌘R to look again. Esc clears the
filter, stops a clone, or closes the window.

Reviews you have given leave **For review** until someone asks you again. The lists have a
limit, such as the newest 100 from each host, and say so when there are more.

### Your projects

**All** starts with the projects **on this computer**. Those you belong to but haven’t cloned
wait under **Not cloned**, which opens with a click. The filter looks in both.

Click **Projects…**, then **Add folder…**, and choose where you keep your code, such as `~/Work`.
The app finds the clones of GitHub and GitLab projects in it, and later the ones you add there. A
project you open a review of joins them too.

**Projects…** also lists them, as does **Projects** in the [settings](#settings). Take off a project
there to keep it out of **All**. That never touches your files, and you can put it back.

When you open a review of a project that isn’t cloned, choose the folder of a clone you have or
let the app make one.

### Open a shared review

Use its number from inside a clone, or paste a full URL from any directory.

```sh
bs 128
bs https://github.com/owner/repo/pull/128
bs https://gitlab.example.com/group/project/-/merge_requests/128
```

If you supply a URL and the app can’t find a local clone, it offers to make a
partial clone. Opening the same review again focuses its window.

Drag over code to select it, double-click a word or triple-click a line, and
press ⌘C (Ctrl+C) to copy. ⌘A (Ctrl+A) selects every line in the view.

To share a line, right-click it and choose **Copy link to line**, or press ⌘⌥⇧C
(Ctrl+Alt+Shift+C). With lines selected, the link covers them all: GitHub highlights
the range, while GitLab’s merge request diffs can only point at a line, so the link
goes to the first one. In a file opened from the repository, the link is a permalink
to the lines at the change’s head commit.

<details>
<summary><strong>Comments, drafts and viewed files</strong></summary>

Hover over a line and click **+**. Shift-click **+** on another line to select
a range. Write Markdown and check **Preview** before posting.

- **Add comment now** posts immediately.
- **Add to review** saves a GitHub pending comment or a GitLab draft note.
- **Finish review** publishes your drafts with an optional summary. Choose
  **Comment**, **Approve** or **Request changes** where supported.

Reply to threads, resolve them, or edit and delete your own comments. New
comments from other reviewers appear automatically. Press ⌘R to refresh.

As in GitLab, the header counts the unresolved threads. Its ˄ and ˅ buttons, or ⌥⇧↑
and ⌥⇧↓, step through them in order, opening any collapsed file or outdated group they
are in.

In the scrolling diff, click **Show N unchanged lines** to expand the context.
Use **Mark reviewed up to here** to set a checkpoint for **Since my last review**.
Mark a file **Viewed** to collapse it. GitHub syncs this flag with the web UI.
For GitLab, the app remembers it locally.

</details>

<details>
<summary><strong>Worktrees and cleanup</strong></summary>

Reopening a review reuses its worktree and build outputs. On macOS, the worktrees
live under `~/Library/Application Support/bikeshedder/worktrees/`. On Windows, they live under
`%LOCALAPPDATA%\bikeshedder\worktrees\`.

**Disk space** in the [settings](#settings) lists them with their sizes. **Clean up** deletes those of
merged and closed requests, as does `bs --cleanup`, and the bin next to one deletes just that one.
Neither asks first, and anything you changed in a worktree goes with it. Reviews that are open in a
window stay, and so do your own clones. Opening a review again makes a new worktree.

</details>

## Settings

Press ⌘, or click the sliders at the bottom right. Changes apply at once, also in the
other open reviews once you switch to them.

- **General:** a light or dark theme, or the system’s, and the font and size of code.
- **Projects:** the folders with [your projects](#your-projects), and what was found there.
- **Keyboard:** [the shortcuts](#change-the-shortcuts).
- **Language servers:** see which are installed, turn them off for some languages, or name
  the program to run.
- **Disk space:** the worktrees of your reviews, how much each takes and which are merged or closed,
  and buttons to delete one or all finished ones.

Many language servers run the project’s own build scripts, so reviewing a change runs its
code on your computer. To decide each time for changes from other people’s forks, choose
**Ask for forks**. With **Never**, definitions and usages search for text instead.

<details>
<summary><strong>The settings file</strong></summary>

Except for the shortcuts, the settings are saved in `~/.config/bikeshedder/settings.toml`.
Everything in it is optional.

```toml
theme = "dark"             # or "light" or "system"
code-font = "JetBrains Mono"
code-size = 13

[language-servers]
start = "ask-for-forks"    # or "always" or "never"

[language-servers.python]
path = "~/.local/bin/ty"

[language-servers.java]
enabled = false
```

The languages are `rust`, `go`, `typescript`, `python`, `c`, `swift`, `csharp`, `java`,
`kotlin`, `ruby`, `php` and `dart`. The variables under **Language support** go before the
paths here.

On Windows, `~` is your user folder, such as `C:\Users\you`. Put paths with backslashes in
single quotes: `path = 'C:\tools\ty.exe'`.

</details>

## Keyboard shortcuts

<details>
<summary><strong>Navigation, search and review controls</strong></summary>

These are the macOS keys. On Linux and Windows, use Ctrl for ⌘ and ⌃, Alt for ⌥ and Shift for ⇧.
To go back and forward there, use Alt+← / Alt+→ as in browsers, or Ctrl+Alt+- / Ctrl+Shift+- as in VS Code.
To scroll to the top and bottom there, use Ctrl+Home / Ctrl+End, and F3 / ⇧F3 for the next and previous match.

| Action | Shortcut |
| --- | --- |
| Go to definition | ⌘-click or F12 |
| Find usages | ⇧F12 |
| Open the context menu | Right-click |
| Go back / forward | ⌘← / ⌘→, ⌘[ / ⌘] or ⌃- / ⌃⇧- |
| Next / previous changed file | ⌥↓ / ⌥↑ |
| Next / previous unresolved thread | ⌥⇧↓ / ⌥⇧↑ or ⌥F9 / ⌥⇧F9 |
| Go to file / symbol | ⌘P / ⌘T |
| Copy link to line or selected lines | ⌘⌥⇧C |
| Find in current view | ⌘F |
| Next / previous match | ⌘G / ⌘⇧G or F3 / ⇧F3 |
| Search the change or the whole repository | ⌘⇧F |
| Switch Hide noise between Off and your level | ⌘⇧H |
| Toggle Since my last review | ⌘⇧M |
| Finish review | ⌘⇧↩ |
| Refresh comments | ⌘R |
| Toggle sidebar / results panel | ⌘B / ⌘J |
| Open definition in a new tab | ⌘⇧-click or middle-click |
| Close tab | ⌘W |
| Scroll by a few lines / a page | ↑ ↓ / Page Up, Page Down |
| Scroll to the top / bottom | ⌘↑ / ⌘↓ or Home / End |
| Open settings | ⌘, |

</details>

### Change the shortcuts

Open **Keyboard** in the [settings](#settings) and choose the
VS Code, JetBrains or Vim layout, then click a shortcut to change it, or **+** to add one.
Keys can follow each other, as in `g d`. Changes apply at once. On macOS, the menu bar
shows them too, except for keys that type, such as `j`.

Some keyboards type other characters where the U.S. one has digits and brackets. The layouts'
shortcuts with ⌘ on macOS, and with Ctrl or Alt on Windows, also work with the keys in those
places: ⌘1 needs no Shift where digits do. Shortcuts you set yourself use the keys you pressed.

The Vim layout moves around the code as in Vim. It has no modes or text editing, and
keeps the VS Code keys for everything else.

| Action | Vim layout |
| --- | --- |
| Scroll down / up | `j` / `k`, half a page with `Ctrl+D` / `Ctrl+U` |
| Scroll to the top / bottom | `gg` / `G` |
| Go to definition / find usages | `gd` / `gr` |
| Go back / forward | `Ctrl+O` / `Ctrl+I` |
| Next / previous changed file | `]f` / `[f` |
| Next / previous unresolved thread | `]t` / `[t` |
| Find, then next / previous match | `/`, then Enter and `n` / `N` |
| Copy link to line or selected lines | `gy` |

⌘-click and the other mouse actions can’t be changed.

<details>
<summary><strong>The shortcuts file</strong></summary>

The shortcuts are saved in `~/.config/bikeshedder/keys.toml`, which you can also edit
yourself or keep with your dotfiles.

```toml
layout = "jetbrains" # or "vscode" or "vim"

[keys]
next-file = ["j", "alt-down"]
go-to-definition = "g d"      # g, then d
toggle-noise = []             # no shortcut
```

An action under `[keys]` uses only the keys you give it. The others keep those of the
layout, except for keys you gave to another action. Keys that type, such as `j`, still
type in text fields.

The app reads the file when its window opens or gets the focus, and tells you if
something in it is wrong. `bs --keys` prints every action with its current keys, in the
format of this file.

</details>

## Development

Built with Rust and [GPUI](https://www.gpui.rs/). See the [design notes](DESIGN.md)
for the architecture.

```sh
cargo nextest run
cargo run --features dev -- --local main..HEAD
```

Tests run with [nextest](https://nexte.st/) (`cargo install cargo-nextest --locked`).
Plain `cargo test` works too, but takes about four times as long.

<details>
<summary><strong>Headless tests and UI scripts</strong></summary>

Run `cargo nextest run --test e2e` to exercise the real UI against temporary Git
repositories. The [suite](tests/e2e/) drives clicks and keystrokes in a hidden
GPUI window, then checks app state and files on disk. It runs offline without
`gh` or `glab`. The tests set `BIKESHEDDER_DATA_DIR`, so they run one at a time
within a process: nextest gives each its own process and runs them in parallel, while
`cargo test` runs them in turn.

The [test harness](tests/e2e/harness.rs) locates elements by `debug_selector`
tags such as `add-comment:<row>`, `viewed:<path>` and `finish`. Only debug test
builds record these tags.

Go navigation is tested against a [stand-in for gopls](tests/e2e/fake_gopls.py), which
needs Python 3. To follow a symbol with every language's real server, as installed on
your machine, run the command below. `BIKESHEDDER_E2E_SERVERS` also takes a list of file
extensions, such as `ts,py`. Some servers download what they need to build the samples.

```sh
BIKESHEDDER_E2E_SERVERS=1 cargo nextest run --test e2e real_servers --no-capture
```

To measure navigation on a real project, name a clone and a file extension.

```sh
BIKESHEDDER_DATA_DIR=/tmp/lsp-check cargo run --example lsp_check -- ~/src/django py
```

The `dev` feature enables the [UI script runner](src/ui/dev.rs). Set
`BIKESHEDDER_SCRIPT=script.txt` to drive the app and capture screenshots offscreen.
Set `BIKESHEDDER_SHOW=1` to watch a run. Toggle frame timings with ⌘⌥⇧P.

Use `BIKESHEDDER_DATA_DIR` to relocate app state, `BIKESHEDDER_CONFIG_DIR` to relocate the
settings and `BIKESHEDDER_LOCAL_DB` to set the file where local reviews store comments.

</details>

## License

[GPL-3.0-or-later](LICENSE)
