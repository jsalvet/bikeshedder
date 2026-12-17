use anyhow::{Context as _, Result, bail};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Run a command and return its stdout as a String. Fails with stderr on non-zero exit.
pub fn run<I, S>(program: &str, args: I, cwd: Option<&Path>) -> Result<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let out = run_bytes(program, args, cwd, None)?;
    Ok(String::from_utf8_lossy(&out).into_owned())
}

/// Run a command, optionally feeding `stdin`, returning raw stdout.
pub fn run_bytes<I, S>(program: &str, args: I, cwd: Option<&Path>, stdin: Option<&[u8]>) -> Result<Vec<u8>>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    run_env(program, args, &[], cwd, stdin)
}

/// Like `run_bytes`, with extra environment variables.
pub fn run_env<I, S>(program: &str, args: I, env: &[(&str, &OsStr)], cwd: Option<&Path>, stdin: Option<&[u8]>) -> Result<Vec<u8>>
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
    let output = spawn_and_wait(program, &mut cmd, stdin)?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let shown: Vec<String> = args.iter().map(|a| a.to_string_lossy().into_owned()).collect();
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
    spawn_and_wait(program, &mut cmd, None)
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

fn spawn_and_wait(program: &str, cmd: &mut Command, stdin: Option<&[u8]>) -> Result<std::process::Output> {
    cmd.stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() });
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
    Ok(child.wait_with_output()?)
}

/// The value of the `BIKESHEDDER_…` variable `name`, with what the variable is called where it
/// is set: releases up to 0.1.2 read `REVIEW_…`, and that still works.
pub fn env_var(name: &str) -> Option<(String, OsString)> {
    env_var_from(name, |n| std::env::var_os(n))
}

/// `env_var` of the variables that `get` knows.
fn env_var_from(name: &str, get: impl Fn(&str) -> Option<OsString>) -> Option<(String, OsString)> {
    let old = name.replacen("BIKESHEDDER_", "REVIEW_", 1);
    // The new one counts even when it is empty, so that it can undo the old one.
    [name.to_string(), old].into_iter().find_map(|n| get(&n).map(|value| (n, value)))
}

/// Names the folder for the tool's persistent data. With it set, nothing is moved there.
pub const DATA_DIR: &str = "BIKESHEDDER_DATA_DIR";

/// Directory for the tool's persistent data (worktrees, state, sockets).
pub fn data_dir() -> PathBuf {
    match env_var(DATA_DIR) {
        Some((_, dir)) => dir.into(),
        None => crate::old_name::data_dir_in(&data_home()),
    }
}

/// Where applications keep their data.
pub fn data_home() -> PathBuf {
    dirs::data_dir().unwrap_or_else(std::env::temp_dir)
}

/// Directory for the files the user writes to configure the tool.
pub fn config_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("BIKESHEDDER_CONFIG_DIR") {
        return dir.into();
    }
    // `~/.config` on macOS too, where people keep the configuration of their command-line tools.
    let base = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute());
    base.or_else(|| dirs::home_dir().map(|h| h.join(".config"))).unwrap_or_else(std::env::temp_dir).join("bikeshedder")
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variables_of_the_old_name_still_count() {
        let value = |set: &[(&str, &str)]| {
            let set: Vec<(String, OsString)> = set.iter().map(|(n, v)| (n.to_string(), v.into())).collect();
            env_var_from("BIKESHEDDER_GOPLS", |n| set.iter().find(|(name, _)| name == n).map(|(_, v)| v.clone()))
        };
        let found = |name: &str, value: &str| Some((name.to_string(), OsString::from(value)));
        assert_eq!(value(&[]), None);
        assert_eq!(value(&[("REVIEW_GOPLS", "/old")]), found("REVIEW_GOPLS", "/old"));
        assert_eq!(value(&[("REVIEW_GOPLS", "/old"), ("BIKESHEDDER_GOPLS", "/new")]), found("BIKESHEDDER_GOPLS", "/new"));
        assert_eq!(value(&[("REVIEW_GOPLS", "/old"), ("BIKESHEDDER_GOPLS", "")]), found("BIKESHEDDER_GOPLS", ""), "set, even if to nothing");
    }
}
