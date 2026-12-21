use anyhow::{Context as _, Result, bail};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

/// Run a command and return its stdout as a String. Fails with stderr on non-zero exit.
pub fn run<I, S>(program: &str, args: I, cwd: Option<&Path>) -> Result<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let out = run_bytes(program, args, cwd, None)?;
    Ok(String::from_utf8_lossy(&out).into_owned())
}

/// How long a forge CLI call (`gh api`, `glab api`) may take. Neither CLI has a time limit
/// of its own, and a call that stalls on the network would otherwise leave whatever waits
/// on it (a comment being posted, the refresh) waiting for good. Long enough for a paginated
/// list of a big review.
pub const FORGE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// A command killed for running past its time limit. Callers find it with
/// `anyhow::Error::downcast_ref`: a change that timed out may still have been made.
#[derive(Debug)]
pub struct TimedOut {
    pub program: String,
    pub limit: std::time::Duration,
}

impl std::fmt::Display for TimedOut {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "`{}` got no answer within {} s",
            self.program,
            self.limit.as_secs()
        )
    }
}

impl std::error::Error for TimedOut {}

/// Like `run_bytes` for a forge CLI: no working directory, killed after [`FORGE_TIMEOUT`].
pub fn run_forge<I, S>(program: &str, args: I, stdin: Option<&[u8]>) -> Result<Vec<u8>>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    run_limited(program, args, &[], None, stdin, Some(FORGE_TIMEOUT))
}

/// Like `run_output` for a forge CLI, killed after [`FORGE_TIMEOUT`].
pub fn run_forge_output<I, S>(program: &str, args: I) -> Result<std::process::Output>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    run_output_within(FORGE_TIMEOUT, program, args)
}

/// Like `run_output`, killed after `limit`.
pub fn run_output_within<I, S>(
    limit: std::time::Duration,
    program: &str,
    args: I,
) -> Result<std::process::Output>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut cmd = Command::new(program);
    cmd.args(args);
    quiet(&mut cmd);
    spawn_and_wait(program, &mut cmd, None, Some(limit), None)
}

/// Run a command, optionally feeding `stdin`, returning raw stdout.
pub fn run_bytes<I, S>(
    program: &str,
    args: I,
    cwd: Option<&Path>,
    stdin: Option<&[u8]>,
) -> Result<Vec<u8>>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    run_env(program, args, &[], cwd, stdin)
}

/// Like `run_bytes`, with extra environment variables.
pub fn run_env<I, S>(
    program: &str,
    args: I,
    env: &[(&str, &OsStr)],
    cwd: Option<&Path>,
    stdin: Option<&[u8]>,
) -> Result<Vec<u8>>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    run_limited(program, args, env, cwd, stdin, None)
}

fn run_limited<I, S>(
    program: &str,
    args: I,
    env: &[(&str, &OsStr)],
    cwd: Option<&Path>,
    stdin: Option<&[u8]>,
    limit: Option<std::time::Duration>,
) -> Result<Vec<u8>>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let args: Vec<_> = args.into_iter().map(|a| a.as_ref().to_owned()).collect();
    let mut cmd = Command::new(program);
    cmd.args(&args).envs(env.iter().copied());
    if let Some(cwd) = cwd {
        cmd.current_dir(cwd);
    }
    quiet(&mut cmd);
    let output = spawn_and_wait(program, &mut cmd, stdin, limit, None)?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let shown: Vec<String> = args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        bail!(
            "`{} {}` failed ({}): {}",
            program,
            shown.join(" "),
            output.status,
            stderr.trim()
        );
    }
    Ok(output.stdout)
}

/// Like `run_bytes`, but returns the output whatever the exit status: some answers
/// that make a CLI exit non-zero are expected (`gh api` exits 1 on `304 Not Modified`).
pub fn run_output<I, S>(program: &str, args: I) -> Result<std::process::Output>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut cmd = Command::new(program);
    cmd.args(args);
    quiet(&mut cmd);
    spawn_and_wait(program, &mut cmd, None, None, None)
}

/// Like `run`, but killed as soon as `stop` is set, which is an error as well.
pub fn run_until<I, S>(stop: &AtomicBool, program: &str, args: I) -> Result<()>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut cmd = Command::new(program);
    cmd.args(args);
    quiet(&mut cmd);
    let output = spawn_and_wait(program, &mut cmd, None, None, Some(stop))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!("`{program}` failed ({}): {}", output.status, stderr.trim());
    }
    Ok(())
}

/// Never let a CLI open an interactive prompt or pager; capture its output.
fn quiet(cmd: &mut Command) {
    cmd.env("GIT_TERMINAL_PROMPT", "0")
        .env("GLAB_NO_PROMPT", "1")
        .env("GH_PROMPT_DISABLED", "1")
        .env("NO_COLOR", "1")
        .env("PAGER", "cat")
        .env("GH_PAGER", "cat")
        .env("GLAB_PAGER", "cat");
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
}

/// Spawn `cmd` and collect its output; with a `limit`, kill it once that has passed, and with a
/// `stop`, once that is set.
fn spawn_and_wait(
    program: &str,
    cmd: &mut Command,
    stdin: Option<&[u8]>,
    limit: Option<std::time::Duration>,
    stop: Option<&AtomicBool>,
) -> Result<std::process::Output> {
    cmd.stdin(if stdin.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    let mut child = cmd
        .spawn()
        .with_context(|| format!("failed to start `{program}` (is it installed and on PATH?)"))?;
    if let Some(input) = stdin {
        use std::io::Write;
        let mut pipe = child.stdin.take().expect("stdin piped");
        let input = input.to_vec();
        // Write on a thread so large inputs can't deadlock against a full stdout pipe.
        std::thread::spawn(move || {
            let _ = pipe.write_all(&input);
        });
    }
    if limit.is_none() && stop.is_none() {
        return Ok(child.wait_with_output()?);
    }
    // Read both pipes on threads, as `wait_with_output` does, while this one keeps the time.
    let drain = |pipe: Option<Box<dyn std::io::Read + Send>>| {
        std::thread::spawn(move || {
            let mut buf = vec![];
            if let Some(mut p) = pipe {
                let _ = p.read_to_end(&mut buf);
            }
            buf
        })
    };
    let stdout = drain(child.stdout.take().map(|p| Box::new(p) as _));
    let stderr = drain(child.stderr.take().map(|p| Box::new(p) as _));
    let started = std::time::Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if stop.is_some_and(|s| s.load(Ordering::Relaxed)) {
            let _ = child.kill();
            let _ = child.wait();
            bail!("`{program}` was stopped");
        }
        if let Some(limit) = limit.filter(|limit| started.elapsed() >= *limit) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(TimedOut {
                program: program.to_string(),
                limit,
            }
            .into());
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    Ok(std::process::Output {
        status,
        stdout: stdout.join().unwrap_or_default(),
        stderr: stderr.join().unwrap_or_default(),
    })
}

/// Directory for the tool's persistent data (worktrees, state, sockets).
pub fn data_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("BIKESHEDDER_DATA_DIR") {
        return dir.into();
    }
    // On Windows, not the folder that roams between machines: worktrees are large.
    dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("bikeshedder")
}

/// `path` the way Git and diffs spell paths, with `/` on Windows too.
pub fn slashes(path: &Path) -> String {
    let path = path.to_string_lossy();
    if cfg!(windows) {
        path.replace('\\', "/")
    } else {
        path.into_owned()
    }
}

/// A path that Git printed, the way the system spells it.
pub fn native(path: &str) -> PathBuf {
    if cfg!(windows) {
        Path::new(path).components().collect()
    } else {
        path.into()
    }
}

/// Like `Path::canonicalize`, but never with the `\\?\` that Windows puts in front: other programs
/// don't expect it, and such a path is inside no ordinary one.
pub fn canonicalize(path: &Path) -> std::io::Result<PathBuf> {
    let real = path.canonicalize()?;
    Ok(if cfg!(windows) {
        without_verbatim(&real.to_string_lossy()).into()
    } else {
        real
    })
}

fn without_verbatim(path: &str) -> String {
    match path.strip_prefix(r"\\?\") {
        Some(rest) if rest.starts_with(r"UNC\") => format!(r"\\{}", &rest[4..]),
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => rest.to_string(),
        _ => path.to_string(),
    }
}

/// Directory for the files the user writes to configure the tool.
pub fn config_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("BIKESHEDDER_CONFIG_DIR") {
        return dir.into();
    }
    // `~/.config` on macOS too, where people keep the configuration of their command-line tools.
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute());
    base.or_else(|| dirs::home_dir().map(|h| h.join(".config")))
        .unwrap_or_else(std::env::temp_dir)
        .join("bikeshedder")
}

/// Simple stable hash for building file names from keys.
pub fn short_hash(s: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut h);
    format!("{:016x}", h.finish())
}

pub fn human_time_ago(t: chrono::DateTime<chrono::Utc>) -> String {
    let secs = (chrono::Utc::now() - t).num_seconds().max(0);
    match secs {
        0..=59 => "just now".into(),
        60..=3599 => format!("{} min ago", secs / 60),
        3600..=86399 => format!("{} h ago", secs / 3600),
        86400..=2_591_999 => format!("{} d ago", secs / 86400),
        _ => t.format("%Y-%m-%d").to_string(),
    }
}

#[cfg(all(test, unix))]
mod limit_tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn a_command_past_its_limit_is_killed() {
        let start = Instant::now();
        let mut cmd = Command::new("sleep");
        cmd.arg("10");
        quiet(&mut cmd);
        let err = spawn_and_wait(
            "sleep",
            &mut cmd,
            None,
            Some(Duration::from_millis(200)),
            None,
        )
        .unwrap_err();
        assert!(err.downcast_ref::<TimedOut>().is_some(), "{err:#}");
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn a_command_within_its_limit_answers_as_usual() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "echo out; echo err >&2"]);
        quiet(&mut cmd);
        let out =
            spawn_and_wait("sh", &mut cmd, None, Some(Duration::from_secs(10)), None).unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, b"out\n");
        assert_eq!(out.stderr, b"err\n");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verbatim_paths() {
        assert_eq!(without_verbatim(r"\\?\C:\a\b"), r"C:\a\b");
        assert_eq!(
            without_verbatim(r"\\?\UNC\server\share\a"),
            r"\\server\share\a"
        );
        assert_eq!(
            without_verbatim(r"\\?\Volume{1}\a"),
            r"\\?\Volume{1}\a",
            "has no other name"
        );
        assert_eq!(without_verbatim(r"C:\a"), r"C:\a");
    }
}
