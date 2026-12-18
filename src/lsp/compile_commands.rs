//! clangd needs to know how each file is compiled. Builds write that down in
//! `compile_commands.json`, which is rarely committed, so a worktree lacks it. The user's own
//! clone often has one: this makes a copy that points at the worktree.

use super::server::Project;
use serde_json::Value;
use std::path::{Component, Path, PathBuf};

const NAME: &str = "compile_commands.json";

fn committed(project: &Project) -> bool {
    project.files.iter().any(|f| {
        matches!(
            f.rsplit('/').next(),
            Some(NAME | "compile_flags.txt" | ".clangd")
        )
    })
}

pub fn exist(project: &Project) -> bool {
    committed(project) || find(&project.main).is_some()
}

/// Arguments for clangd to find the compile commands, or why it can't.
pub fn args(project: &Project) -> Result<Vec<String>, String> {
    if committed(project) {
        return Ok(vec![]); // clangd finds it
    }
    let source = find(&project.main).ok_or_else(|| format!("needs a {NAME} in your clone"))?;
    let failed = |e: String| format!("could not use {}: {e}", source.display());
    let text = std::fs::read(&source).map_err(|e| failed(e.to_string()))?;
    let mut commands: Value = serde_json::from_slice(&text).map_err(|e| failed(e.to_string()))?;
    let entries = commands
        .as_array_mut()
        .map(Vec::as_mut_slice)
        .unwrap_or_default();
    let clone = as_written(entries, &project.main).unwrap_or_else(|| project.main.clone());
    for entry in entries {
        relocate_entry(entry, &clone, &project.root);
    }
    let dir = crate::util::data_dir()
        .join("compile-commands")
        .join(crate::util::short_hash(&project.root.to_string_lossy()));
    std::fs::create_dir_all(&dir).map_err(|e| failed(e.to_string()))?;
    std::fs::write(dir.join(NAME), commands.to_string()).map_err(|e| failed(e.to_string()))?;
    Ok(vec![format!("--compile-commands-dir={}", dir.display())])
}

/// The newest one in `clone` or a folder right inside it, such as `build/`.
fn find(clone: &Path) -> Option<PathBuf> {
    let dirs = std::fs::read_dir(clone)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path());
    let found = std::iter::once(clone.to_path_buf())
        .chain(dirs)
        .map(|d| d.join(NAME))
        .filter(|p| p.is_file());
    found.max_by_key(|p| p.metadata().and_then(|m| m.modified()).ok())
}

/// `clone` the way the commands spell it: the build may have reached it through a symlink.
fn as_written(entries: &[Value], clone: &Path) -> Option<PathBuf> {
    let real = clone.canonicalize().ok()?;
    entries.iter().find_map(|e| {
        let file = normalize(&Path::new(e["directory"].as_str()?).join(e["file"].as_str()?));
        let inner = file
            .canonicalize()
            .ok()?
            .strip_prefix(&real)
            .ok()?
            .to_path_buf();
        file.ends_with(&inner).then(|| {
            file.ancestors()
                .nth(inner.components().count())
                .map(Path::to_path_buf)
        })?
    })
}

fn relocate_entry(entry: &mut Value, from: &Path, to: &Path) {
    // A relative file is relative to the build folder, which stays where it is.
    let file = entry["file"].as_str().unwrap_or_default().to_string();
    if let (Some(dir), true) = (entry["directory"].as_str(), Path::new(&file).is_relative()) {
        let full = normalize(&Path::new(dir).join(&file))
            .to_string_lossy()
            .into_owned();
        for arg in entry
            .get_mut("arguments")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
            .filter(|a| **a == *file)
        {
            *arg = full.clone().into();
        }
        entry["file"] = full.into();
    }
    let relocate = |v: &mut Value| {
        if let Some(s) = v.as_str() {
            *v = relocate(s, from, to).into();
        }
    };
    for key in ["directory", "file", "command"] {
        if let Some(v) = entry.get_mut(key) {
            relocate(v);
        }
    }
    entry
        .get_mut("arguments")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
        .for_each(relocate);
}

/// Points paths in `text` that are inside `from` at the same place in `to`, if there is such a
/// file. Build outputs, generated headers among them, exist only in `from` and keep their path.
fn relocate(text: &str, from: &Path, to: &Path) -> String {
    let from = alike(&from.to_string_lossy());
    let (mut out, mut rest) = (String::new(), text);
    while let Some(at) = alike(rest).find(&from) {
        let (before, path) = rest.split_at(at);
        let end = path[from.len()..]
            .find([' ', '"', '\'', ';'])
            .map_or(path.len(), |i| i + from.len());
        let inner = &path[from.len()..end];
        out.push_str(before);
        let separators: &[char] = if cfg!(windows) { &['/', '\\'] } else { &['/'] };
        let moved = to.join(inner.trim_start_matches(separators));
        if (inner.is_empty() || inner.starts_with(separators)) && moved.exists() {
            out.push_str(&moved.to_string_lossy());
        } else {
            out.push_str(&path[..end]);
        }
        rest = &path[end..];
    }
    out + rest
}

/// `text` so that spellings of the same path compare equal, at the same length: builds on Windows
/// write `C:\a`, `C:/a` and `c:/a`.
fn alike(text: &str) -> String {
    if cfg!(windows) {
        text.replace('\\', "/").to_ascii_lowercase()
    } else {
        text.to_string()
    }
}

fn normalize(path: &Path) -> PathBuf {
    path.components().fold(PathBuf::new(), |mut out, c| {
        match c {
            Component::ParentDir => drop(out.pop()),
            Component::CurDir => {}
            c => out.push(c),
        }
        out
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn entries_point_at_the_worktree() {
        let dir = tempfile::tempdir().unwrap();
        let (main, wt) = (dir.path().join("main"), dir.path().join("wt"));
        for d in [
            main.join("build/gen"),
            main.join("src"),
            main.join("include"),
            wt.join("src"),
            wt.join("include"),
        ] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(wt.join("src/a.cpp"), "").unwrap();
        let (m, w) = (crate::util::slashes(&main), crate::util::slashes(&wt));
        let slashes = |e: Value| {
            if cfg!(windows) {
                serde_json::from_str(&e.to_string().replace(r"\\", "/")).unwrap()
            } else {
                e
            }
        };

        let mut e = json!({ "directory": format!("{m}/build"), "file": format!("{m}/src/a.cpp"), "command": format!("c++ -I{m}/include -I{m}/build/gen -c {m}/src/a.cpp") });
        relocate_entry(&mut e, &main, &wt);
        assert_eq!(
            slashes(e),
            json!({ "directory": format!("{m}/build"), "file": format!("{w}/src/a.cpp"), "command": format!("c++ -I{w}/include -I{m}/build/gen -c {w}/src/a.cpp") })
        );

        let mut e = json!({ "directory": format!("{m}/build"), "file": "../src/a.cpp", "arguments": ["c++", "-c", "../src/a.cpp"] });
        relocate_entry(&mut e, &main, &wt);
        assert_eq!(
            slashes(e),
            json!({ "directory": format!("{m}/build"), "file": format!("{w}/src/a.cpp"), "arguments": ["c++", "-c", format!("{w}/src/a.cpp")] })
        );
        // Not a path inside the clone, only one that starts alike.
        assert_eq!(
            relocate(&format!("{m}-old/src"), &main, &wt),
            format!("{m}-old/src")
        );
    }

    #[test]
    #[cfg(unix)]
    fn a_clone_behind_a_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().canonicalize().unwrap().join("real");
        std::fs::create_dir_all(real.join("src")).unwrap();
        std::fs::write(real.join("src/a.c"), "").unwrap();
        let link = real.with_file_name("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let entries = [json!({ "directory": link.join("build"), "file": "../src/a.c" })];
        assert_eq!(as_written(&entries, &real), Some(link));
        let entries = [json!({ "directory": &real, "file": real.join("src/a.c") })];
        assert_eq!(as_written(&entries, &real), Some(real));
    }

    #[test]
    fn the_clone_s_build_folder_is_searched() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(find(dir.path()), None);
        std::fs::create_dir(dir.path().join("build")).unwrap();
        std::fs::write(dir.path().join("build").join(NAME), "[]").unwrap();
        assert_eq!(find(dir.path()), Some(dir.path().join("build").join(NAME)));
    }
}
