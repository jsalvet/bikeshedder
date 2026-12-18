//! Code of libraries that a server reads out of archives, saved so that it can be shown like
//! any other file.

use std::path::{Path, PathBuf};

pub const FOLDER: &str = "library-code";

/// Writes `text`, found at `uri`, to a file named after it.
pub fn save(uri: &str, text: &str) -> std::io::Result<PathBuf> {
    let dir = crate::util::data_dir()
        .join(FOLDER)
        .join(crate::util::short_hash(uri));
    let path = dir.join(name(uri));
    if std::fs::read(&path).is_ok_and(|t| t == text.as_bytes()) {
        return Ok(path);
    }
    std::fs::create_dir_all(path.parent().unwrap_or(&dir))?;
    std::fs::write(&path, text)?;
    Ok(path)
}

/// Package and file: `java.lang/String.java` for both
/// `jdt://contents/java.base/java.lang/String.java?=…` and
/// `jrt:///…/java.base/java/lang/String.class`, more or less.
fn name(uri: &str) -> PathBuf {
    let path = uri.split(['?', '#']).next().unwrap_or_default();
    // Inside an archive: `jar:///…/lib.jar!/kotlin/io/Console.class`.
    let path = path.rsplit_once('!').map_or(path, |(_, inner)| inner);
    let path = urlencoding::decode(path)
        .map(|p| p.into_owned())
        .unwrap_or_default();
    let parts: Vec<&str> = path
        .split('/')
        .filter(|p| !p.is_empty() && *p != "." && *p != "..")
        .collect();
    let (file, folders) = parts
        .split_last()
        .map_or(("code", &[][..]), |(f, d)| (*f, d));
    let extension = Path::new(file)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("");
    // What a class file reads as.
    let file = if extension == "class" {
        format!("{}.java", file.trim_end_matches(".class"))
    } else {
        file.to_string()
    };
    folders
        .iter()
        .rev()
        .take(2)
        .rev()
        .copied()
        .chain([&*file])
        .map(file_name)
        .collect()
}

/// `name` without what Windows doesn't allow in one.
fn file_name(name: &str) -> String {
    if cfg!(windows) {
        name.replace(['<', '>', ':', '"', '|', '?', '*', '\\'], "_")
    } else {
        name.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(
            name(
                "jdt://contents/java.base/java.lang/String.java?=gson/%5C/x=/%3Cjava.lang%28String.class"
            ),
            Path::new("java.base/java.lang/String.java")
        );
        assert_eq!(
            name("jar:///m2/kotlin-stdlib.jar!/kotlin/io/Console.kt"),
            Path::new("kotlin/io/Console.kt")
        );
        assert_eq!(
            name("jrt:///jdk!/java.base/java/lang/String.class"),
            Path::new("java/lang/String.java")
        );
        assert_eq!(
            name("jar:///a.jar!/../../etc/x.kt"),
            Path::new("etc/x.kt"),
            "stays in its folder"
        );
        assert_eq!(
            name("x:"),
            Path::new(if cfg!(windows) { "x_" } else { "x:" })
        );
    }
}
