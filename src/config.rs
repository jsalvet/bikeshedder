//! Changing the files the user configures the app with, which they may also write themselves.

use anyhow::{Context as _, Result};
use std::path::{Path, PathBuf};
use toml_edit::{DocumentMut, Item, TableLike, Value};

/// The text of a file in `util::config_dir`; empty if there is none.
pub fn read(path: &Path) -> std::io::Result<String> {
    match std::fs::read_to_string(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        text => text,
    }
}

/// Change a TOML file, keeping what else is in it. `change` also gets the text as it is now.
pub fn edit(path: &Path, change: impl FnOnce(&str, &mut DocumentMut)) -> Result<()> {
    // Follow a link, such as into a folder of dotfiles, rather than replace it.
    let path = crate::util::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let text = read(&path).with_context(|| format!("reading {}", path.display()))?;
    let mut doc: DocumentMut = text
        .parse()
        .with_context(|| format!("{} has a mistake in it. Fix it there first", path.display()))?;
    change(&text, &mut doc);
    std::fs::create_dir_all(path.parent().context("a path in a folder")?)?;
    let tmp = path.with_extension(format!("toml.{}", std::process::id()));
    std::fs::write(&tmp, doc.to_string())
        .and_then(|()| std::fs::rename(&tmp, &path))
        .with_context(|| format!("writing {}", path.display()))
}

/// Set a value, keeping the comment after it.
pub fn set(table: &mut dyn TableLike, name: &str, mut value: Value) {
    match table.get_mut(name).and_then(Item::as_value_mut) {
        Some(old) => {
            *value.decor_mut() = old.decor().clone();
            *old = value;
        }
        None => {
            table.insert(name, value.into());
        }
    }
}

/// The table `name`, made if there is none.
pub fn table<'a>(parent: &'a mut dyn TableLike, name: &str) -> &'a mut dyn TableLike {
    if !parent.get(name).is_some_and(Item::is_table_like) {
        parent.insert(name, toml_edit::table());
    }
    parent
        .get_mut(name)
        .and_then(Item::as_table_like_mut)
        .expect("a table")
}

/// A path as the user writes it, where `~` is their home folder.
pub fn expand(path: &str) -> PathBuf {
    let inner = path
        .strip_prefix("~/")
        .or_else(|| path.strip_prefix(r"~\").filter(|_| cfg!(windows)));
    match (inner, dirs::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => path.into(),
    }
}

/// A path as people write it, with `~` for their home folder.
pub fn shorten(path: &Path) -> String {
    let rest =
        dirs::home_dir().and_then(|h| Some(path.strip_prefix(h).ok()?.display().to_string()));
    rest.map_or_else(
        || path.display().to_string(),
        |rest| format!("~{}{rest}", std::path::MAIN_SEPARATOR),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_is_a_tilde() {
        let path = dirs::home_dir().unwrap().join("bin").join("ty");
        assert_eq!(
            shorten(&path),
            if cfg!(windows) {
                r"~\bin\ty"
            } else {
                "~/bin/ty"
            }
        );
        assert_eq!(expand(&shorten(&path)), path);
        assert_eq!(expand("~/bin/ty"), path);
        assert_eq!(expand("~other/ty"), Path::new("~other/ty"));
    }
}
