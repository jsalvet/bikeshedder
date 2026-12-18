//! Minimal LSP client: definition, references, workspace symbols, progress. The servers it
//! runs are in [`server`].

mod compile_commands;
mod dependencies;
mod library;
mod server;

use server::Program;
pub use server::{Project, SERVERS, SET_IN_SETTINGS, Server};

use anyhow::{Context as _, Result, anyhow, bail};
use futures::channel::oneshot;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    /// Not started: nothing under review needs it yet.
    Idle,
    Starting,
    /// Work in progress: title and optional message / percentage.
    Indexing(String),
    Ready,
    /// Ready, but it reported a problem that may limit what it finds, such as a build that
    /// doesn't load.
    Limited(String),
    Failed(String),
}

#[derive(Clone, Debug)]
pub struct Location {
    pub path: PathBuf,
    /// 1-based line
    pub line: u32,
    /// byte column within the line (0-based)
    pub col: usize,
    /// The last line of what is there (1-based).
    end: u32,
}

impl Location {
    /// Some servers start a declaration at the comment or attributes above it: moves on to the
    /// line that has its name.
    fn land_on(&mut self, name: &str) {
        let Ok(text) = std::fs::read_to_string(&self.path) else {
            return;
        };
        let is_word = |c: char| c.is_alphanumeric() || c == '_';
        let find = |line: &str| {
            line.match_indices(name).map(|(i, _)| i).find(|&i| {
                !line[..i].ends_with(is_word) && !line[i + name.len()..].starts_with(is_word)
            })
        };
        let lines = text
            .lines()
            .enumerate()
            .skip(self.line as usize - 1)
            .take(self.end.saturating_sub(self.line) as usize + 1);
        let is_comment = |l: &str| {
            ["/*", "*", "//", "#"]
                .iter()
                .any(|p| l.trim_start().starts_with(p))
        };
        for (n, line) in lines {
            if let Some(col) = find(line).filter(|_| n as u32 + 1 == self.line || !is_comment(line))
            {
                if n as u32 + 1 != self.line {
                    (self.line, self.col) = (n as u32 + 1, col);
                }
                return;
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct Symbol {
    pub name: String,
    pub kind: String,
    pub container: Option<String>,
    pub location: Location,
}

/// Requests waiting for an answer, or `None` once the server is gone.
type Pending = Arc<Mutex<Option<HashMap<i64, oneshot::Sender<Result<Value>>>>>>;

/// The worktree and the user's clone, each as given and with symlinks resolved.
struct Places {
    root: [PathBuf; 2],
    main: [PathBuf; 2],
}

impl Places {
    fn new(project: &Project) -> Self {
        let both = |p: &Path| {
            [
                p.to_path_buf(),
                crate::util::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()),
            ]
        };
        Self {
            root: both(&project.root),
            main: both(&project.main),
        }
    }

    /// Dependencies come from the clone, and may lead back to the repository's own code there
    /// (a Python package installed in editable mode): show the worktree's copy instead, unless
    /// it differs, as lines may have moved.
    fn localize(&self, mut found: Vec<Location>) -> Vec<Location> {
        for l in &mut found {
            let Some(inner) = self.main.iter().find_map(|m| l.path.strip_prefix(m).ok()) else {
                continue;
            };
            if inner.components().any(|c| {
                matches!(
                    c.as_os_str().to_str(),
                    Some("node_modules" | "site-packages")
                )
            }) {
                continue;
            }
            let here = self.root[0].join(inner);
            if std::fs::read(&here)
                .is_ok_and(|text| std::fs::read(&l.path).is_ok_and(|t| t == text))
            {
                l.path = here;
            }
        }
        let mut seen = HashSet::new();
        found.retain(|l| seen.insert((l.path.clone(), l.line, l.col)));
        found
    }
}

/// The id of the `initialize` request; others count up from 1.
const INITIALIZE: i64 = 0;

pub struct LspClient {
    server: &'static Server,
    program: &'static Program,
    places: Arc<Places>,
    /// Whether it says that it is loading something.
    loading: AtomicBool,
    initialized_at: OnceLock<Instant>,
    /// Schemes of addresses whose text it hands out (`workspace/textDocumentContent`).
    schemes: OnceLock<Vec<String>>,
    /// For the answers that need another question.
    me: Weak<LspClient>,
    stdin: Mutex<ChildStdin>,
    child: Mutex<Child>,
    next_id: AtomicI64,
    pending: Pending,
    opened: Mutex<HashSet<PathBuf>>,
    /// Messages held back until the server is initialized, as it may refuse them before that.
    held: Mutex<Option<Vec<Value>>>,
}

impl Drop for LspClient {
    fn drop(&mut self) {
        let _ = self.notify("exit", Value::Null);
        if let Ok(mut c) = self.child.lock() {
            let _ = c.kill();
        }
    }
}

pub fn path_to_uri(p: &Path) -> String {
    let s = p.to_string_lossy();
    if cfg!(windows) {
        format!("file:{}", escape(&windows_uri_path(&s)))
    } else {
        format!("file://{}", escape(&s))
    }
}

pub fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = urlencoding::decode(uri.strip_prefix("file://")?).ok()?;
    Some(
        if cfg!(windows) {
            windows_path(&rest)
        } else {
            rest.into_owned()
        }
        .into(),
    )
}

fn escape(path: &str) -> String {
    let mut out = String::new();
    for b in path.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b':' if cfg!(windows) => out.push(':'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// What follows `file:` for a Windows path: `///C:/a` for `C:\a`, `//server/a` for `\\server\a`.
fn windows_uri_path(path: &str) -> String {
    let path = path.replace('\\', "/");
    if path.starts_with("//") {
        path
    } else {
        format!("///{path}")
    }
}

/// The Windows path for what follows `file://` in an address. Some servers write the drive in
/// lower case, which would make it another path.
fn windows_path(rest: &str) -> String {
    let path = rest.replace('/', "\\");
    match path.strip_prefix('\\') {
        Some(local) => {
            let is_drive = local.as_bytes().get(1) == Some(&b':') && local.is_char_boundary(1);
            if is_drive {
                local[..1].to_ascii_uppercase() + &local[1..]
            } else {
                local.to_string()
            }
        }
        None => format!(r"\\{path}"),
    }
}

/// Convert a byte column to UTF-16 units for `line`.
pub fn byte_to_utf16(line: &str, byte: usize) -> u32 {
    line[..byte.min(line.len())].encode_utf16().count() as u32
}

pub fn utf16_to_byte(line: &str, units: u32) -> usize {
    let mut n = 0u32;
    for (i, c) in line.char_indices() {
        if n >= units {
            return i;
        }
        n += c.len_utf16() as u32;
    }
    line.len()
}

impl LspClient {
    /// Start `server` on `folders` of `project`. `on_status` is called (from a background
    /// thread) on status changes. `prime`: whether to open files up front, if the server needs
    /// some to load projects.
    pub fn start(
        server: &'static Server,
        project: &Project,
        folders: &[PathBuf],
        prime: bool,
        on_status: Arc<dyn Fn(Status) + Send + Sync>,
    ) -> Result<Arc<Self>> {
        let root = project.root.as_path();
        let (path, program) = server.find(project).map_err(|e| anyhow!(e))?;
        let mut command = Command::new(&path);
        command.args(program.args);
        (server.set_up)(project, &mut command).map_err(|e| anyhow!(e))?;
        if let Some((args, done)) = server.prepare {
            for folder in folders.iter().filter(|f| !f.join(done).exists()) {
                let out = Command::new(&path)
                    .args(args)
                    .current_dir(folder)
                    .stdin(Stdio::null())
                    .output();
                if !out.as_ref().is_ok_and(|o| o.status.success()) {
                    log::warn!(
                        "{} {} failed in {}: {out:?}",
                        program.name,
                        args.join(" "),
                        folder.display()
                    );
                }
            }
        }
        let mut child = command
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("failed to start {}", path.display()))?;
        let stderr = child.stderr.take().unwrap();
        // The last thing it complained about, to say why it exited.
        let complaint = std::thread::Builder::new()
            .name(format!("{}-stderr", program.name))
            .spawn(move || {
                BufReader::new(stderr)
                    .split(b'\n')
                    .map_while(Result::ok)
                    .fold(String::new(), |last, line| {
                        let line = String::from_utf8_lossy(&line).trim().to_string();
                        // Not the frames of a stack trace below it.
                        if line.is_empty() || line.starts_with("from ") || line.starts_with("at ") {
                            last
                        } else {
                            line
                        }
                    })
            })?;
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let client = Arc::new_cyclic(|me| Self {
            me: me.clone(),
            schemes: OnceLock::new(),
            server,
            program,
            places: Arc::new(Places::new(project)),
            loading: AtomicBool::new(true),
            initialized_at: OnceLock::new(),
            stdin: Mutex::new(stdin),
            child: Mutex::new(child),
            next_id: AtomicI64::new(INITIALIZE + 1),
            pending: Arc::new(Mutex::new(Some(HashMap::new()))),
            opened: Default::default(),
            held: Mutex::new(Some(vec![])),
        });

        // Reader thread.
        let weak = Arc::downgrade(&client);
        let this = weak.clone();
        let pending = client.pending.clone();
        std::thread::Builder::new().name(format!("{}-reader", program.name)).spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut progress: HashMap<String, String> = HashMap::new();
            let mut loaded = false;
            let mut current = Status::Starting;
            let mut problem: Option<String> = None;
            let mut set = |s: Status, problem: &Option<String>| {
                let s = match problem {
                    Some(p) if s == Status::Ready => Status::Limited(p.clone()),
                    _ => s,
                };
                if let Some(c) = this.upgrade() {
                    c.loading.store(matches!(s, Status::Starting | Status::Indexing(_)), Ordering::Relaxed);
                }
                if current != s {
                    current = s.clone();
                    on_status(s);
                }
            };
            loop {
                let msg = match read_message(&mut reader) {
                    Ok(Some(m)) => m,
                    Ok(None) | Err(_) => {
                        // Its pipes close as it goes, unless it left children behind.
                        let end = Instant::now() + Duration::from_secs(2);
                        let exit = || this.upgrade().and_then(|c| c.child.lock().unwrap().try_wait().ok().flatten());
                        while (exit().is_none() || !complaint.is_finished()) && Instant::now() < end {
                            std::thread::sleep(Duration::from_millis(20));
                        }
                        // What a crashing server says last is a memory dump. On Windows, the exit
                        // code is what went wrong, such as 0xC0000005 for an access violation.
                        let crashed = exit().is_some_and(|e| e.code().is_none_or(|c| cfg!(windows) && c < 0));
                        let why = if !crashed && complaint.is_finished() { complaint.join().unwrap_or_default() } else { String::new() };
                        let why = match why.is_empty() {
                            _ if crashed => "crashed".to_string(),
                            true => "exited".to_string(),
                            false => format!("exited: {}", why.chars().take(200).collect::<String>()),
                        };
                        fail_all(&pending, &format!("{} {why}", program.name));
                        set(Status::Failed(why), &problem);
                        return;
                    }
                };
                let method = msg.get("method").and_then(Value::as_str).map(str::to_string);
                let id = msg.get("id").cloned();
                match (method, id) {
                    (None, Some(id)) if id.as_i64() == Some(INITIALIZE) => {
                        if let Some(e) = msg.get("error") {
                            let e = e["message"].as_str().unwrap_or("could not initialize").to_string();
                            fail_all(&pending, &e);
                            set(Status::Failed(e), &problem);
                            return;
                        }
                        let Some(c) = weak.upgrade() else { return };
                        let _ = c.initialized_at.set(Instant::now());
                        let schemes = msg["result"]["capabilities"]["workspace"]["textDocumentContent"]["schemes"].as_array();
                        let _ = c.schemes.set(schemes.into_iter().flatten().filter_map(|s| s.as_str().map(str::to_string)).collect());
                        let _ = c.initialized();
                        if !server.reports_status {
                            loaded = true;
                            if progress.is_empty() {
                                set(Status::Ready, &problem);
                            }
                        }
                    }
                    (None, Some(id)) => {
                        // Response.
                        if let Some(id) = id.as_i64() {
                            if let Some(tx) = pending.lock().unwrap().as_mut().and_then(|p| p.remove(&id)) {
                                let res = match msg.get("error") {
                                    Some(e) => Err(anyhow!("{}", e.get("message").and_then(Value::as_str).unwrap_or("LSP error"))),
                                    None => Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
                                };
                                let _ = tx.send(res);
                            }
                        }
                    }
                    (Some(method), Some(id)) => {
                        // Server -> client request: answer minimally.
                        let result = match method.as_str() {
                            "workspace/configuration" => {
                                let n = msg["params"]["items"].as_array().map(|a| a.len()).unwrap_or(0);
                                Value::Array(vec![Value::Null; n])
                            }
                            _ => Value::Null,
                        };
                        if let Some(c) = weak.upgrade() {
                            let _ = c.write(&json!({ "jsonrpc": "2.0", "id": id, "result": result }));
                        }
                    }
                    (Some(method), None) => match method.as_str() {
                        "$/progress" => {
                            let token = msg["params"]["token"].to_string();
                            let v = &msg["params"]["value"];
                            match v["kind"].as_str() {
                                Some("begin") | Some("report") => {
                                    let title = v["title"].as_str().map(str::to_string).or_else(|| progress.get(&token).cloned()).unwrap_or_default();
                                    let mut text = title.clone();
                                    if let Some(m) = v["message"].as_str() {
                                        text = format!("{title} {m}");
                                    }
                                    if let Some(p) = v["percentage"].as_u64() {
                                        text = format!("{text} ({p}%)");
                                    }
                                    progress.insert(token, title);
                                    set(Status::Indexing(text), &problem);
                                }
                                Some("end") => {
                                    progress.remove(&token);
                                    if progress.is_empty() && loaded {
                                        set(Status::Ready, &problem);
                                    }
                                }
                                _ => {}
                            }
                        }
                        // Kotlin's server has its own way to say that a build doesn't load.
                        "window/showMessage" | "intellij/importLog" if msg["params"]["type"] == 1 => {
                            if let Some(m) = msg["params"]["message"].as_str().and_then(|m| m.lines().map(str::trim).find(|l| !l.is_empty())) {
                                log::warn!("{}: {m}", program.name);
                                problem.get_or_insert(m.chars().take(200).collect());
                                if loaded && progress.is_empty() {
                                    set(Status::Ready, &problem);
                                }
                            }
                        }
                        "experimental/serverStatus" => {
                            loaded = msg["params"]["quiescent"].as_bool().unwrap_or(false);
                            if loaded && progress.is_empty() {
                                set(Status::Ready, &problem);
                            }
                            if msg["params"]["health"].as_str() == Some("error") {
                                if let Some(m) = msg["params"]["message"].as_str() {
                                    set(Status::Failed(m.lines().next().unwrap_or(m).to_string()), &problem);
                                }
                            }
                        }
                        _ => {}
                    },
                    _ => {}
                }
            }
        })?;

        let folders: Vec<Value> = folders
            .iter()
            .map(|f| json!({ "uri": path_to_uri(f), "name": f.file_name().unwrap_or_default().to_string_lossy() }))
            .collect();
        client.write(&json!({
            "jsonrpc": "2.0",
            "id": INITIALIZE,
            "method": "initialize",
            "params": {
                "processId": std::process::id(),
                "rootUri": path_to_uri(root),
                "workspaceFolders": folders,
                "capabilities": {
                    "general": { "positionEncodings": ["utf-16"] },
                    "window": { "workDoneProgress": true },
                    "textDocument": {
                        "definition": { "linkSupport": false },
                        "references": {},
                        "hover": { "contentFormat": ["markdown", "plaintext"] },
                        "synchronization": { "didSave": false },
                    },
                    "workspace": { "symbol": {}, "configuration": true, "workspaceFolders": true, "textDocumentContent": {} },
                    "experimental": { "serverStatusNotification": true },
                },
                "initializationOptions": (server.init_options)(project),
            },
        }))?;
        for file in server.primers(project).into_iter().filter(|_| prime) {
            client.ensure_open(&file);
        }
        Ok(client)
    }

    pub fn name(&self) -> &'static str {
        self.program.name
    }

    /// Whether it got as far as to answer requests.
    pub fn was_running(&self) -> bool {
        self.initialized_at.get().is_some()
    }

    /// Whether it may find more in a moment: some servers answer "nothing" while they load,
    /// and take a while to say that they do.
    pub fn is_settling(&self) -> bool {
        self.loading.load(Ordering::Relaxed)
            || self
                .initialized_at
                .get()
                .is_none_or(|t| t.elapsed() < Duration::from_secs(5))
    }

    /// Tell the server we got its capabilities, then send what was held back meanwhile.
    fn initialized(&self) -> Result<()> {
        let mut held = self.held.lock().unwrap();
        let messages = held.take().unwrap_or_default();
        self.write(&json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} }))?;
        messages.iter().try_for_each(|m| self.write(m))
    }

    fn send(&self, msg: Value) -> Result<()> {
        // Locked while writing, so that held messages go out first.
        let mut held = self.held.lock().unwrap();
        match held.as_mut() {
            Some(messages) => messages.push(msg),
            None => self.write(&msg)?,
        }
        Ok(())
    }

    fn write(&self, msg: &Value) -> Result<()> {
        let body = serde_json::to_vec(msg)?;
        let mut w = self.stdin.lock().unwrap();
        write!(w, "Content-Length: {}\r\n\r\n", body.len())?;
        w.write_all(&body)?;
        w.flush()?;
        Ok(())
    }

    fn notify(&self, method: &str, params: Value) -> Result<()> {
        self.send(json!({ "jsonrpc": "2.0", "method": method, "params": params }))
    }

    pub fn request(
        &self,
        method: &str,
        params: Value,
    ) -> impl std::future::Future<Output = Result<Value>> + use<> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        let running = self
            .pending
            .lock()
            .unwrap()
            .as_mut()
            .map(|p| p.insert(id, tx))
            .is_some();
        let name = self.name();
        let sent =
            self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        async move {
            if !running {
                bail!("{name} is not running");
            }
            sent?;
            rx.await.map_err(|_| anyhow!("request cancelled"))?
        }
    }

    fn ensure_open(&self, path: &Path) {
        let mut opened = self.opened.lock().unwrap();
        if opened.contains(path) {
            return;
        }
        if let Ok(text) = std::fs::read_to_string(path) {
            let language =
                (self.server.language_id)(path.extension().and_then(|e| e.to_str()).unwrap_or(""));
            let _ = self.notify(
                "textDocument/didOpen",
                json!({ "textDocument": { "uri": path_to_uri(path), "languageId": language, "version": 1, "text": text } }),
            );
            opened.insert(path.to_path_buf());
        }
    }

    /// Forgets a file the server failed on, so that the next question opens it anew.
    /// sourcekit-lsp never gets to files that were opened before it had loaded their package.
    fn close(&self, path: &Path) {
        if self.opened.lock().unwrap().remove(path) {
            let _ = self.notify(
                "textDocument/didClose",
                json!({ "textDocument": { "uri": path_to_uri(path) } }),
            );
        }
    }

    /// Library code may live in archives, at addresses only the server can read: saves it to
    /// files and points `answer`, a list of locations, at those.
    async fn save_library_code(&self, answer: &mut Value) {
        for item in answer.as_array_mut().into_iter().flatten() {
            let key = if item["uri"].is_string() {
                "uri"
            } else {
                "targetUri"
            };
            let Some(uri) = item[key]
                .as_str()
                .filter(|u| !u.starts_with("file:"))
                .map(str::to_string)
            else {
                continue;
            };
            let scheme = uri.split(':').next().unwrap_or_default();
            // jdtls offers the standard request too, but has no text there.
            let text = if scheme == "jdt" {
                self.request("java/classFileContents", json!({ "uri": uri }))
                    .await
                    .map(|t| t.as_str().map(str::to_string))
            } else if self
                .schemes
                .get()
                .is_some_and(|s| s.iter().any(|s| s == scheme))
            {
                let text = self
                    .request(
                        "workspace/textDocumentContent",
                        json!({ "textDocument": { "uri": uri } }),
                    )
                    .await;
                text.map(|t| t["text"].as_str().map(str::to_string))
            } else {
                continue;
            };
            match text.map(|t| t.filter(|t| !t.is_empty()).map(|t| library::save(&uri, &t))) {
                Ok(Some(Ok(file))) => {
                    // The top of the file stands for "somewhere in here": look all through it.
                    let range = if item["range"].is_object() {
                        "range"
                    } else {
                        "targetSelectionRange"
                    };
                    if item[range]["start"]["line"] == 0 {
                        item[range]["end"]["line"] = u32::MAX.into();
                    }
                    item[key] = path_to_uri(&file).into();
                }
                other => log::warn!("no text for {uri}: {other:?}"),
            }
        }
    }

    fn position(path: &Path, line: u32, byte_col: usize) -> Value {
        let line_text = std::fs::read_to_string(path)
            .ok()
            .and_then(|t| t.lines().nth(line as usize - 1).map(str::to_string))
            .unwrap_or_default();
        json!({
            "textDocument": { "uri": path_to_uri(path) },
            "position": { "line": line - 1, "character": byte_to_utf16(&line_text, byte_col) },
        })
    }

    pub fn definition(
        &self,
        path: &Path,
        line: u32,
        col: usize,
    ) -> impl std::future::Future<Output = Result<Vec<Location>>> + use<> {
        self.ensure_open(path);
        let req = self.request("textDocument/definition", Self::position(path, line, col));
        let (places, path, me) = (self.places.clone(), path.to_path_buf(), self.me.clone());
        async move {
            let answer = req.await;
            if let (Err(_), Some(client)) = (&answer, me.upgrade()) {
                client.close(&path);
            }
            let mut answer = answer?;
            if let Some(client) = me.upgrade() {
                client.save_library_code(&mut answer).await;
            }
            let mut found = places.localize(parse_locations(&answer));
            let line = std::fs::read_to_string(path)
                .ok()
                .and_then(|t| t.lines().nth(line as usize - 1).map(str::to_string))
                .unwrap_or_default();
            if let Some(word) = word_around(&line, col) {
                found.iter_mut().for_each(|l| l.land_on(word));
            }
            Ok(found)
        }
    }

    pub fn references(
        &self,
        path: &Path,
        line: u32,
        col: usize,
    ) -> impl std::future::Future<Output = Result<Vec<Location>>> + use<> {
        self.ensure_open(path);
        let mut params = Self::position(path, line, col);
        params["context"] = json!({ "includeDeclaration": true });
        let req = self.request("textDocument/references", params);
        let (places, path, me) = (self.places.clone(), path.to_path_buf(), self.me.clone());
        async move {
            let answer = req.await;
            if let (Err(_), Some(client)) = (&answer, me.upgrade()) {
                client.close(&path);
            }
            Ok(places.localize(parse_locations(&answer?)))
        }
    }

    pub fn workspace_symbols(
        &self,
        query: &str,
    ) -> impl std::future::Future<Output = Result<Vec<Symbol>>> + use<> {
        let req = self.request("workspace/symbol", json!({ "query": query }));
        let server = self.server;
        // Some search the standard library and dependencies too, which drowns the repository's
        // own symbols. rust-analyzer does when asked to, with a `#`.
        let own = (!query.contains('#')).then(|| self.places.clone());
        async move {
            let v = req.await?;
            let mut out = Vec::new();
            for s in v.as_array().into_iter().flatten() {
                let loc = parse_locations(&s["location"]);
                let Some(mut location) = loc.into_iter().next() else {
                    continue;
                };
                if own
                    .as_ref()
                    .is_some_and(|p| !p.root.iter().any(|r| location.path.starts_with(r)))
                {
                    continue;
                }
                let name = s["name"].as_str().unwrap_or_default();
                // "payAll(_:)" in Swift
                location.land_on(name.split('(').next().unwrap_or(name));
                out.push(Symbol {
                    name: name.to_string(),
                    kind: server
                        .symbol_kind(s["kind"].as_u64().unwrap_or(0))
                        .to_string(),
                    container: s["containerName"].as_str().map(str::to_string),
                    location,
                });
            }
            Ok(out)
        }
    }
}

/// The identifier at byte `col` of `line`.
fn word_around(line: &str, col: usize) -> Option<&str> {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let (before, after) = (line.get(..col)?, line.get(col..)?);
    let start = before.rfind(|c| !is_word(c)).map_or(0, |i| {
        i + before[i..].chars().next().map_or(1, char::len_utf8)
    });
    let end = col + after.find(|c| !is_word(c)).unwrap_or(after.len());
    (start < end).then(|| &line[start..end])
}

fn fail_all(pending: &Pending, why: &str) {
    for (_, tx) in pending.lock().unwrap().take().into_iter().flatten() {
        let _ = tx.send(Err(anyhow!("{why}")));
    }
}

fn parse_locations(v: &Value) -> Vec<Location> {
    let items: Vec<&Value> = match v {
        Value::Array(a) => a.iter().collect(),
        Value::Null => vec![],
        other => vec![other],
    };
    let mut out = Vec::new();
    for item in items {
        let uri = item
            .get("uri")
            .or_else(|| item.get("targetUri"))
            .and_then(Value::as_str);
        let range = item
            .get("range")
            .or_else(|| item.get("targetSelectionRange"));
        let (Some(uri), Some(range)) = (uri, range) else {
            continue;
        };
        let Some(path) = uri_to_path(uri) else {
            continue;
        };
        let line0 = range["start"]["line"].as_u64().unwrap_or(0) as u32;
        let ch = range["start"]["character"].as_u64().unwrap_or(0) as u32;
        let col = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| t.lines().nth(line0 as usize).map(|l| utf16_to_byte(l, ch)))
            .unwrap_or(0);
        let end = (range["end"]["line"].as_u64().unwrap_or(0) as u32).saturating_add(1);
        out.push(Location {
            path,
            line: line0 + 1,
            col,
            end,
        });
    }
    out
}

fn read_message(r: &mut impl BufRead) -> Result<Option<Value>> {
    let mut len = None;
    loop {
        let mut line = String::new();
        if r.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((_, v)) = line
            .split_once(':')
            .filter(|(name, _)| name.eq_ignore_ascii_case("Content-Length"))
        {
            len = Some(v.trim().parse::<usize>()?);
        }
    }
    let Some(len) = len else {
        bail!("missing Content-Length")
    };
    let mut buf = vec![0; len];
    r.read_exact(&mut buf)?;
    Ok(Some(serde_json::from_slice(&buf)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn utf16_roundtrip() {
        let l = "let é = \"😀\"; x";
        let b = l.find('x').unwrap();
        let u = byte_to_utf16(l, b);
        assert_eq!(utf16_to_byte(l, u), b);
    }
    #[test]
    fn words() {
        assert_eq!(word_around("a.payAll(1)", 2), Some("payAll"));
        assert_eq!(word_around("a.payAll(1)", 8), Some("payAll"));
        assert_eq!(word_around("é_x", 0), Some("é_x"));
        assert_eq!(word_around("( )", 2), None);
    }

    #[test]
    fn declarations_start_at_their_name() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.php");
        std::fs::write(&path, "<?php\n/**\n * Calls pay often.\n */\n#[A]\npublic function pay() {\n}\nfunction other() { pay(); }\n").unwrap();
        let land = |line, end, name| {
            let mut l = Location {
                path: path.clone(),
                line,
                col: 0,
                end,
            };
            l.land_on(name);
            (l.line, l.col)
        };
        assert_eq!(land(2, 7, "pay"), (6, 16));
        assert_eq!(land(6, 7, "pay"), (6, 0), "already there");
        assert_eq!(land(2, 7, "alias"), (2, 0), "nowhere");
        assert_eq!(land(2, 4, "pay"), (2, 0), "only in a comment");
    }

    #[test]
    fn locations_in_the_clone_show_the_worktree() {
        let dir = tempfile::tempdir().unwrap();
        let (main, root) = (dir.path().join("main"), dir.path().join("wt"));
        for (file, text) in [
            ("main/same.py", "a"),
            ("wt/same.py", "a"),
            ("main/edited.py", "a"),
            ("wt/edited.py", "b"),
            ("main/node_modules/d/i.ts", "a"),
            ("wt/node_modules/d/i.ts", "a"),
        ] {
            let path = dir.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let places = Places::new(&Project {
            root: root.clone(),
            main: main.clone(),
            ..Default::default()
        });
        let at = |p: PathBuf| Location {
            path: p,
            line: 1,
            col: 0,
            end: 1,
        };
        let found = places.localize(vec![
            at(main.join("same.py")),
            at(root.join("same.py")),
            at(main.join("edited.py")),
            at(main.join("node_modules/d/i.ts")),
        ]);
        let paths: Vec<_> = found.into_iter().map(|l| l.path).collect();
        assert_eq!(
            paths,
            [
                root.join("same.py"),
                main.join("edited.py"),
                main.join("node_modules/d/i.ts")
            ]
        );
    }

    #[test]
    fn uris() {
        let p = Path::new(if cfg!(windows) {
            r"C:\a b\c.rs"
        } else {
            "/tmp/a b/c.rs"
        });
        assert_eq!(
            path_to_uri(p),
            if cfg!(windows) {
                "file:///C:/a%20b/c.rs"
            } else {
                "file:///tmp/a%20b/c.rs"
            }
        );
        assert_eq!(uri_to_path(&path_to_uri(p)).unwrap(), p);
    }

    #[test]
    fn windows_uris() {
        assert_eq!(windows_uri_path(r"C:\a\b.rs"), "///C:/a/b.rs");
        assert_eq!(
            windows_uri_path(r"\\server\share\b.rs"),
            "//server/share/b.rs"
        );
        assert_eq!(windows_path("/c:/a/b.rs"), r"C:\a\b.rs");
        assert_eq!(windows_path("server/share/b.rs"), r"\\server\share\b.rs");
    }
}
