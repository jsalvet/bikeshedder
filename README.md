# ![Bikeshedder — Native code review for GitHub and GitLab. A Rust diff shows code moved from mix.rs to curve.rs.](docs/bikeshedder.webp)

**Review code without switching branches.** Bikeshedder is a native desktop app for
GitHub pull requests and GitLab merge requests. Each review opens in its own
Git worktree, leaving your current branch and uncommitted changes untouched.

From the project directory, open a review by number.

```sh
bs 128
```

[Install](#install) · [Try it locally](#try-it-locally) · [Keyboard shortcuts](#keyboard-shortcuts)

## Features

- **Built for 120 Hz scrolling.** Read thousands of lines in one continuous diff on ProMotion displays.
- **Native macOS look and feel.** A translucent sidebar, standard Mac controls and automatic light and dark modes.
- **Familiar shortcuts.** Use ⌘P for files, ⌘T for symbols and ⌘⇧F to search the diff or the whole repository.
- **LSP-powered navigation in 16 languages.** With the language’s server installed, ⌘-click to jump to a definition or press ⇧F12 to find usages.
- **Breadcrumbs and trackpad gestures.** Follow a chain of calls, then swipe back to the exact line you left.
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
for macOS only, the status bar shows what to do on Windows:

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
`REVIEW_RUST_ANALYZER`, `REVIEW_GOPLS`, `REVIEW_TYPESCRIPT_LSP`, `REVIEW_PYTHON_LSP`,
`REVIEW_CLANGD`, `REVIEW_SOURCEKIT_LSP`, `REVIEW_CSHARP_LSP`, `REVIEW_JDTLS`,
`REVIEW_KOTLIN_LSP`, `REVIEW_RUBY_LSP`, `REVIEW_PHP_LSP` or `REVIEW_DART`.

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

On Windows 10 or 11, download `bikeshedder-<version>-x86_64-pc-windows-msvc.zip` from the
[latest release](https://github.com/jsalvet/bikeshedder/releases/latest) and put `bs.exe` in a folder
on your `PATH`. To build it with the same Cargo command instead, first install the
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

### Open a shared review

Use its number from inside a clone, or paste a full URL from any directory.

```sh
bs 128
bs https://github.com/owner/repo/pull/128
bs https://gitlab.example.com/group/project/-/merge_requests/128
```

If you supply a URL and the app can’t find a local clone, it offers to make a
partial clone. Opening the same review again focuses its window.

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

In the scrolling diff, click **Show N unchanged lines** to expand the context.
Use **Mark reviewed up to here** to set a checkpoint for **Since my last review**.
Mark a file **Viewed** to collapse it. GitHub syncs this flag with the web UI.
For GitLab, the app remembers it locally.

</details>

<details>
<summary><strong>Worktrees and cleanup</strong></summary>

Reopening a review reuses its worktree and build outputs. On macOS, the worktrees
live under `~/Library/Application Support/bikeshedder/worktrees/`, or in `review-tool`
instead of `bikeshedder` if you used the app under its old name. On Windows, they live under
`%LOCALAPPDATA%\bikeshedder\worktrees\`.

Run `bs --cleanup` to remove worktrees for merged or closed requests.
It keeps local reviews and lists their paths.

</details>

## Keyboard shortcuts

<details>
<summary><strong>Navigation, search and review controls</strong></summary>

These are the macOS keys. On Linux and Windows, use Ctrl for ⌘ and ⌃, Alt for ⌥ and Shift for ⇧.
To go back and forward there, use Alt+← / Alt+→ as in browsers, or Ctrl+Alt+- / Ctrl+Shift+- as in VS Code.

| Action | Shortcut |
| --- | --- |
| Go to definition | ⌘-click or F12 |
| Find usages | ⇧F12 |
| Open the context menu | Right-click |
| Go back / forward | ⌘← / ⌘→, ⌘[ / ⌘] or ⌃- / ⌃⇧- |
| Next / previous changed file | ⌥↓ / ⌥↑ |
| Go to file / symbol | ⌘P / ⌘T |
| Find in current view | ⌘F |
| Search the change or the whole repository | ⌘⇧F |
| Switch Hide noise between Off and your level | ⌘⇧H |
| Toggle Since my last review | ⌘⇧M |
| Finish review | ⌘⇧↩ |
| Refresh comments | ⌘R |
| Toggle sidebar / results panel | ⌘B / ⌘J |
| Open definition in a new tab | ⌘⇧-click or middle-click |
| Close tab | ⌘W |

</details>

## Development

Built with Rust and [GPUI](https://www.gpui.rs/). See the [design notes](DESIGN.md)
for the architecture.

```sh
cargo test
cargo run --features dev -- --local main..HEAD
```

<details>
<summary><strong>Headless tests and UI scripts</strong></summary>

Run `cargo test --test e2e` to exercise the real UI against temporary Git
repositories. The [suite](tests/e2e/) drives clicks and keystrokes in a hidden
GPUI window, then checks app state and files on disk. It runs offline without
`gh` or `glab`. Tests run one at a time because they set `REVIEW_DATA_DIR`.

The [test harness](tests/e2e/harness.rs) locates elements by `debug_selector`
tags such as `add-comment:<row>`, `viewed:<path>` and `finish`. Only debug test
builds record these tags.

Go navigation is tested against a [stand-in for gopls](tests/e2e/fake_gopls.py), which
needs Python 3. To follow a symbol with every language's real server, as installed on
your machine, run the command below. `REVIEW_E2E_SERVERS` also takes a list of file
extensions, such as `ts,py`. Some servers download what they need to build the samples.

```sh
REVIEW_E2E_SERVERS=1 cargo test --test e2e real_servers -- --nocapture
```

To measure navigation on a real project, name a clone and a file extension.

```sh
REVIEW_DATA_DIR=/tmp/lsp-check cargo run --example lsp_check -- ~/src/django py
```

The `dev` feature enables the [UI script runner](src/ui/dev.rs). Set
`REVIEW_SCRIPT=script.txt` to drive the app and capture screenshots offscreen.
Set `REVIEW_SHOW=1` to watch a run. Toggle frame timings with ⌘⌥⇧P.

Use `REVIEW_DATA_DIR` to relocate app state and `REVIEW_LOCAL_DB` to set the
file where local reviews store comments.

</details>

## License

[GPL-3.0-or-later](LICENSE)
