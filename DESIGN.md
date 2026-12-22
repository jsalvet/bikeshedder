# Bikeshedder: Native MR/PR Code Review App — Design

## 1. Intent

A fast native desktop app for reviewing GitLab merge requests (and GitHub pull requests), written in Rust on the gpui framework (the UI framework behind the Zed editor).

**Why:** GitLab's web UI is slow, and it shows only the changed lines, with no way to explore or search the codebase around a change. To understand a change you have to jump to definitions, find other usages of a function, and search the whole repo. This tool runs a review against a real local checkout of the MR, so rust-analyzer and full-text search work on the actual code, while comments and review actions stay in sync with GitLab/GitHub.

**Who:** developers who review MRs daily. Nothing may be hard-coded to one person's machine or one GitLab instance.

**Success:** opening an MR is faster than opening it in the browser; scrolling a 10k+ line diff is smooth at 120 Hz; following a symbol from the diff into the rest of the codebase is one click; and reviewers prefer it to GitLab's web UI for daily reviews.

## 2. Goals, non-goals, anti-goals

### Goals
- Open a review from the command line with an MR/PR number or URL, or pick one from a list: those waiting for the user's review, their own, or all in their projects. The app knows which of those are cloned, and where.
- Review in an isolated git worktree, so the user's own checkout is never touched.
- Show a fast, syntax-highlighted unified diff of the whole MR in one scroll.
- Show existing review comments inline in the diff, rendered as GitLab/GitHub-flavoured markdown, and keep them up to date while the MR is open (comments are often posted by other tools through `glab` during the review).
- Add, reply to, edit, delete and resolve comments. Either post them immediately or collect them in a pending review.
- Finish a review with Comment, Approve or Request changes, plus an optional summary comment.
- Go to definition and find usages through language servers (listed in the README), across the whole repo.
- Fast text search over the MR's files or the whole repo.
- A "since my last review" diff mode.
- Collapse generated files by default.

### Non-goals (for now)
- Language-server support for every language. Those without get syntax highlighting at most, until their server is added to `src/lsp/server.rs`.
- Editing code, running builds or tests, or making commits from the tool, except for applying a suggestion through the GitLab/GitHub API.
- Creating, merging, closing or otherwise managing MRs. Pipeline/CI details beyond a status indicator.
- A full MR inbox. The review picker (§4.1) only picks one to open: no notifications, background polling, saved filters, or closed MRs. The entry point is the CLI.
- Its own authentication. It always uses the existing `glab`/`gh` login.

### Anti-goals: failure even if every feature works
- **Bad performance:** dropped frames while scrolling, a UI that freezes while loading, indexing or searching, or a slow start.
- **An ugly or unintuitive UI.** Minimalism: quiet chrome, the code as the main thing on screen, few well-chosen accent colours, nothing that looks like a cluttered IDE.

## 3. Constraints

- Rust plus gpui.
- Talk to GitLab/GitHub only through the `glab` and `gh` CLIs and their existing auth. Raw API endpoints the CLIs have no command for may be reached with `glab api` / `gh api`. The app never asks for or stores a token itself.
- macOS is the primary platform, including 120 Hz ProMotion displays. Linux should build (gpui supports it) but is not a v1 test target. Windows 10 and 11 work too; CI runs the tests on Linux and Windows.
- Must stay smooth on MRs over 10k changed lines, where a large share is often generated files.
- Must work with self-hosted GitLab instances (whatever hosts `glab` is logged into).
- **rust-analyzer runs build scripts and proc macros, by default also for MRs from forks** (the settings can make servers ask first, or turn them off): full navigation matters more than sandboxing MR code. The same goes for other servers that run a project's build (Gradle, Maven, MSBuild, SwiftPM) or fetch its packages (pub, Bundler). Each worktree keeps its own `target/` directory.
- **Licence: GPL-3.0-or-later,** so Zed's GPL crates (such as its editor) may be reused.

## 4. Product design

### 4.1 Starting a review
- Run `bs <number>` from inside a local clone, or `bs <url>` from anywhere. `bs` alone opens the **review picker**.
- **The review picker** is a small window listing open MRs and PRs, each with its title, project and number, author, age and whether it is a draft. In Repository the line at the bottom says the project, once, unless a fork has two. Typing filters, also by branch, which rows leave out as few of their names say more than the title. Pasting a URL opens its review. The arrows and Enter or a click open one, and Escape goes one step back: it stops a clone, then clears the filter, then closes the window. The line at the bottom also says what these keys do at the moment. With several services of a kind, rows say the host too. The review opens in a window of its own and the picker closes, or the review's window comes to the front if it is already open.
- A switch at its top, or cmd-1 to cmd-4, chooses the list: **Repository** (everything open in the clone's project, only when `bs` runs inside a clone), **For review** (waiting for the user's review), **Mine** (opened by them) or **All** (everything open in their projects). It starts with the first one: inside a clone, its project is most likely what they came for. A clone of a fork has that of the project it was forked from too, from its `upstream` remote.
- **All has two parts:** projects on this computer, then those not cloned, closed behind one line with their number. Most of what people belong to in a company they never look at, but hiding it would leave them guessing. A filter looks in both. Without any project on this computer, the second part is open.
- **Projects on this computer** come from folders the user names once, such as `~/Work`. The app looks there again whenever the picker opens, so new clones join and deleted ones go. A project they open a review of joins too. Taking one off keeps it out of All until they put it back or review it, and never touches the disk. No pulling, switching branches or deleting the user's clones: the app is not a Git client.
- For review and Mine say on the row when a project isn't cloned.
- All but Repository list every service the user is signed in to, also inside a clone, as reviews of other projects wait just as much, and an empty list would be misleading. The clone's own project comes first. The rest is sorted by age, newest first.
- The tool resolves the host, project and MR through `glab` (GitLab) or `gh` (GitHub). It fetches the MR metadata, diff refs and discussions.
- It fetches the MR's head and creates a **git worktree** for it, then opens the window and starts the language servers the change needs on that worktree.
- Worktrees live in one predictable place and are **reused** when the same MR is opened again. That keeps the build outputs (the `target/` directory, proc-macro and build-script results) warm. rust-analyzer has no on-disk index, so it still re-indexes on every start, but much faster with warm build outputs.
- GitLab is the primary target. GitHub is supported but secondary: same features.

### 4.2 Main window layout
- **Header:** MR title, source → target branch, author, pipeline status, refresh, and "Finish review (N pending)". Approve and Request changes are reached through Finish review.
- **Left sidebar:** a "Changed" section listing the MR's files with an added/modified/deleted/renamed marker, and a "Repository" section below it holding the full repo tree.
- **Main view, starting with "Changes":** every changed file stacked in one long scroll as a **unified** diff, like GitLab's Changes tab. Comment threads sit inline under the line they belong to. Each file has a header and can be collapsed and marked as viewed.
- **Bottom panel:** shows find-usages and text-search results. Opens on demand and can be closed.

### 4.3 Navigation: a trail, with tabs only on demand
- By default there is **one view and no tab bar.** A **trail** above the view (a breadcrumb of where you've been) always starts at **Changes**. For example: `Changes › client.rs:41 Payout (usages) › routes.rs:88`.
- Go-to-definition, clicking a usage, clicking a search result, and opening a file from the Repository tree all move the view and **add a step** to the trail.
- Clicking another result from the **same** results list **replaces the last step** instead of adding one, so skimming usages doesn't flood the trail.
- Clicking any trail step, or using back/forward, returns to that exact position. Clicking "Changes" returns to the exact scroll position in the diff.
- **Tabs only on demand:** cmd-shift-click or middle-click opens a target in a new tab, and the tab bar appears. Each tab has its own trail. Closing tabs back down to one hides the tab bar.
- Clicking a file under "Changed" scrolls the Changes view to that file. Clicking a file under "Repository" navigates to it.
- A file opened outside the Changes view that **is** part of the MR shows its new version, with change markers in the gutter and its comment threads visible. A file that is **not** part of the MR is shown as plain, highlighted, read-only code, with a "not changed in this MR" label.

### 4.4 Comments: reading
- Threads render inline with **GitLab-flavoured markdown**, or GitHub-flavoured for PRs: headings, emphasis, links, code blocks **with syntax highlighting**, tables, task lists, @mentions, `!123`/`#45` references, emoji shortcodes, and **suggestion blocks** shown as a mini diff with an "Apply" action.
- Comments are refreshed by background polling while the MR is open, so comments posted through `glab` show up within seconds without a restart. A refresh button and shortcut force an immediate fetch.
- Thread actions: reply, resolve/unresolve, edit/delete own comments.
- Bot authors carry a small marker, using the platform's bot flag where one exists.

### 4.5 Comments: writing and reviewing
- Click the "+" in the gutter to comment on a line, or drag for a line range.
- The editor takes markdown and has a Write/Preview toggle and an "Insert suggestion" button that pre-fills the selected lines.
- Two ways to send, mirroring GitLab:
  - **Add comment now:** posted immediately.
  - **Add to review:** stored as a pending draft and shown with a "Pending" badge in its thread.
- **Finish review** opens a panel with an optional markdown summary and a choice of Comment, Approve or Request changes. Submitting publishes all drafts together with that outcome.
- Approve also works without pending drafts.
- "Reject" maps to Request changes. GitLab has no separate reject.

### 4.6 Search and code navigation
- **Language servers:** go to definition, find usages, and workspace symbol search, across the whole workspace including dependency crates.
- **Text search (cmd-shift-F)** in the bottom panel. A scope toggle switches between **This MR** (changed files) and **Whole repo**, with case, whole-word and regex options. It respects `.gitignore`. Results stream in grouped by file with highlighted matches.
- **Find in view (cmd-F)** searches the current view, including the Changes diff.
- **File finder (cmd-P)** fuzzy-finds any repo file.
- A language server starts with the review if the MR changes its language, and otherwise on first use. rust-analyzer always starts with the review, as it takes longest to index. Without a working server, definitions and usages fall back to a text search.
- Installed packages aren't in a worktree, so servers use those of the user's clone: links fill the worktree's `node_modules` and `vendor`, and Python servers get the clone's virtual environment. Links between the repository's own packages lead to the worktree, to show the code under review.
- While a language server is indexing, the status bar shows its progress. Text search and the file finder work immediately, and navigation features become available when indexing finishes.

### 4.7 Languages
- Rust: syntax highlighting plus rust-analyzer. Required.
- Go, TypeScript, JavaScript, Python, C, C++, Objective-C, Swift, C#, Java, Kotlin, Ruby, PHP, Dart: syntax highlighting plus the language's server, if installed.
- TOML, SQL, Markdown, YAML and the other languages listed in the README: syntax highlighting, mostly with grammars that gpui-component bundles.
- Other languages can be added later. Files in unsupported languages render as plain text.

### 4.8 Large MRs and generated files
- Generated files start **collapsed**, with one click to expand. They are detected by combining:
  - GitLab's generated-file flag in the diff data
  - `linguist-generated` in `.gitattributes`
  - well-known lock files such as `Cargo.lock`
  - an `@generated` marker near the top of the file
- 10k+ changed lines must scroll smoothly at 120 Hz.

### 4.9 Re-reviewing after new pushes
- A toggle at the top of Changes switches between **All changes** (target → latest) and **Since my last review** (the version you last reviewed → latest; see §5 for what counts as "last reviewed"). The second mode shows only what changed since then, including the threads on those lines.
- After a rebase or a merge from the target branch, the version you reviewed is first merged with the current base (`git merge-tree`, in memory), and that is compared with the latest. The target branch's own commits don't show up, only what the author changed. A rebase that changes nothing shows no changes. Where the reviewed version conflicts with the new base, the reviewed lines are kept, so the conflict's resolution shows as a change. With Git older than 2.38 the two versions are compared directly, target branch changes included.
- Files marked "viewed" become un-viewed when they change again.

### 4.10 Look and feel
- Minimal. The code is the main thing on screen and the chrome is quiet.
- The diff, files, sidebar, search results and pickers have a scrollbar that follows the system's setting: it shows while scrolling, or on hover. Rows not drawn yet count at an estimated height, so it spans the whole list from the start.
- macOS-native chrome: no separate title bar. The sidebar runs the full window height on a frosted (blurred, translucent) background with the traffic lights in its top strip; the header, diff and status bar to its right are opaque. The header and the sidebar's top strip drag the window and zoom it on double-click. On Linux desktops that leave the window buttons to the app (GNOME on Wayland), they go in the header or the sidebar's top strip, as the desktop's settings say. On Windows, they go at the right of the header, and Windows itself handles them and the dragging.

## 5. Behaviour details

- **Keyboard:** Zed/VS Code habits. cmd-click or F12 for definition; shift-F12 for usages; cmd-shift-click or middle-click to open in a new tab; ctrl-minus / ctrl-shift-minus for back/forward; cmd-shift-F for search; cmd-F to find in view; cmd-P for the file finder; cmd-T for symbol search; a refresh key. The settings (cmd-,) can switch to a JetBrains or Vim layout and set the keys of each action. They are saved in `~/.config/bikeshedder/keys.toml`, keeping what else the user wrote there; tooltips and menus show the keys in use. On keyboards that type other characters where the U.S. one has digits and brackets, the built-in shortcuts with a modifier also work by the place of their keys, as gpui maps them on macOS and Windows (it has no mapping on Linux).
- **Menu bar (macOS):** runs the same actions as the shortcuts (`src/ui/menu.rs`). Its items don't show keys that type, such as `j`: macOS would run them while the user types in a text field.
- **Finding the local clone:** if run inside a clone of the MR's project, use it. Otherwise use the one the app knows of (`src/projects.rs`, kept in `state.json`). Otherwise ask whether to clone the project into the tool's data directory (a partial `--filter=blob:none` clone is fine).
- **The review picker** (`src/ui/review_picker`, `src/forge/source`):
  - The window opens at once. Each host is asked on its own in the background, and its rows show as they arrive. One that fails is named below the list, with what to do about it, and the others still work. `gh` or `glab` missing or signed out counts as a problem only if the user has no other service, or is in a clone from that kind of service.
  - Hosts come from `gh auth status` and `glab auth status`, self-hosted ones included. `glab` checks them in turn and can take half a minute when one doesn't answer, so the hosts are remembered in `state.json` and asked right away the next time.
  - "Waiting" is what each platform's own review-request list means: on GitHub requests to the user or their teams, on GitLab reviews not given yet or asked for again. Up to 100 per host.
  - "All" asks for the newest 100 MRs of each cloned project, which is the quicker answer, and on its own for those of every project the user is a member of: the 100 most active of a host, and the newest 100 MRs of each, or 30 on GitHub, which runs out of time with more.
  - A list that a service has more of says so below it, in gray: for many people that is always so, and nothing is wrong.
  - A list loads when it first shows, and again only on request (the refresh key).
  - Without a local clone, it asks in the window whether to make one or use one the user has elsewhere, not on the terminal. While it clones, the window shows that in place of the list, with a way back. A clone is made under another name and moved into place once complete.
- **Looking for clones** goes five folders deep for repositories, but not inside them, through links or in hidden folders. A clone of a fork counts as the project of its `upstream` remote, where its changes are reviewed. A project renamed on GitHub since it was cloned goes by the name its clone has. Clones from services that are neither GitHub nor GitLab are left out. Of several clones of one project, the one in use stays, unless the user picks another one's own folder.
- **Fetching the MR head:** use `refs/merge-requests/<iid>/head` on GitLab and `refs/pull/<n>/head` on GitHub, so MRs from forks work too.
- **Worktree location:** under the tool's data directory, keyed by host/project/MR number (macOS: `~/Library/Application Support/bikeshedder/worktrees/...`). `bs --cleanup`, or Disk space in the settings, removes those of merged or closed MRs (`src/cleanup.rs`), but none whose window is open. No automatic deletion: the settings list them all, the largest first, with what became of each MR, so it shows what Clean up will delete and neither it nor the button of a single one needs to ask. A worktree is easily made again; comments and viewed marks are kept elsewhere. Only what the app made is ever deleted.
- **Diff computation:** compute locally with git from the MR's diff refs (base/start/head SHAs from GitLab; the merge base for GitHub), so line positions match exactly what the platform expects when posting comments.
- **Pending drafts are stored on the server,** not just locally: GitLab draft notes (published with the bulk-publish endpoint) and GitHub pending reviews. They survive restarts and match the web UI.
- **Changed words:** within a changed line, the words that differ get a stronger tint (`src/words.rs`). Removed and added lines of a block are paired by the words they share. A line that shares less than 40% of its words with the other was rewritten and stays plain, and changed indentation isn't marked, as both would only add noise. Lines moved with edits are compared with the old line shown above them. Computed in the background with the diff.
- **"Last review" point:** the MR version that was current when the user last finished a review or approved, whether in this tool or in the web UI. GitLab records no commit with an approval, so the tool matches the timestamp of the user's latest approval or review note against the MR versions list (each version has a creation time and head SHA). On GitHub, a review records its commit directly; reviews that hold only replies to threads (GitHub wraps every reply in one) don't count. A manual "Mark reviewed up to here" action also moves it. Either way it moves at once: the toggle is then disabled, and the view returns to All changes, until newer commits are loaded. **Just opening or browsing an MR never moves it.** If there is no earlier review, the toggle is disabled.
- **Where comments can be added:** on any line that appears in the MR's full diff, including context lines and, on GitLab, expanded context. In "Since my last review" mode and in files opened outside Changes, the line is mapped back to its position in the full diff. The "+" is hidden on lines that can't be mapped. Comments are never anchored to a version-to-version comparison, so GitLab and GitHub behave the same.
- **GitLab versions:** target GitLab 17.0+. Detect features at runtime and degrade gracefully: hide Request changes where the instance doesn't support it, and fall back to local generated-file detection where the diff has no generated flag.
- **Several MRs:** one process and window per MR. Running `bs` again for an MR that is already open focuses its window instead of starting another copy. Each MR has its own language servers. No shared or persistent servers in v1.
- **"Viewed" state** is stored locally for both platforms, and on GitHub also synced with the PR's own *Viewed* checkboxes: marks made in the web UI show up on the next load or refresh, and marking a file here marks it on GitHub. GitLab keeps its *Viewed* checkboxes in the browser with no API, so there it stays local.
- **Outdated threads** (anchored to lines no longer in the current diff) are collapsed at the top of their file. General MR discussion and the MR description sit in an overview section at the top of Changes.
- **Images in comments** are downloaded through the authenticated CLI and shown inline. Mermaid/math blocks render as code blocks.
- **Polling:** comments and MR state every ~15 s while the window is focused, slower when it isn't. Also an immediate fetch after each of the user's own actions.
- **Theme:** dark and light, following the system setting unless the settings say otherwise.
- **Settings:** a dialog with sections, on top of two files in `~/.config/bikeshedder`: `settings.toml` (`src/settings.rs`) and `keys.toml`. Changes keep the comments in them, apply at once, and reach other windows when they get the focus. Only what many people would change gets a setting.
- **Libraries:** tree-sitter for syntax highlighting; ripgrep's `ignore` and `grep-*` crates for text search; a GFM-capable markdown parser, extended for GitLab-specific syntax; a stdio LSP client.
- **Distribution:** a single binary, installable with Homebrew or `cargo install`. On macOS it has an `Info.plist` inside (`build.rs`), so the menu bar shows the app's name instead of `bs`. A packaged macOS `.app` can come later.

## 6. Performance expectations

- Scrolling the Changes view (10k+ lines, many open threads) must hold 120 fps on a ProMotion Mac in a release build. Only visible lines are laid out and rendered. Off-screen text is not shaped each frame.
- No blocking work on the UI thread: git, CLI calls, syntax parsing, LSP traffic, markdown parsing and search all run in the background. Results stream into the UI.
- When the worktree already exists (warm open), the window appears quickly and diff text shows before syntax highlighting and comments finish loading. Those fill in as they arrive.
- Typing in the comment editor and in search fields never lags.
- A frame-time overlay (⌘⌥⇧P) measures scrolling performance against real 10k+ line MRs.
