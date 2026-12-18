//! Installed packages are never committed, so a worktree lacks them. The user's own clone
//! usually has them: this lets servers use those.

use super::server::{Project, is_ignored};
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

/// Where a package manager puts packages.
pub struct Packages {
    /// The file it puts them next to.
    manifest: &'static str,
    folder: &'static str,
    /// Whether a folder in there holds packages, rather than being one.
    is_scope: fn(&str) -> bool,
}

pub const NPM: Packages = Packages {
    manifest: "package.json",
    folder: "node_modules",
    is_scope: |name| name.starts_with('@'),
};
pub const COMPOSER: Packages = Packages {
    manifest: "composer.json",
    folder: "vendor",
    is_scope: |_| true,
};

/// Marks a packages folder that this made, as opposed to one that was installed.
const MARK: &str = ".linked-by-bikeshedder";

/// Fills a packages folder next to each manifest of the worktree with links to what the same
/// folder of the clone has. Links to the repository's own packages (workspaces) lead to the
/// worktree instead, so that they show the code under review.
pub fn link(packages: &Packages, project: &Project) {
    let folders = project
        .files
        .iter()
        .filter_map(|f| match f.strip_suffix(packages.manifest)? {
            "" => Some(""),
            folder => folder.strip_suffix('/'),
        });
    for folder in folders.filter(|d| !is_ignored(d)) {
        let (from, to) = (
            project.main.join(folder).join(packages.folder),
            project.root.join(folder).join(packages.folder),
        );
        let ours = to.join(MARK).is_file();
        if !from.is_dir() || !ours && to.symlink_metadata().is_ok() {
            continue;
        }
        let linked = std::fs::create_dir_all(&to)
            .and_then(|_| std::fs::write(to.join(MARK), ""))
            .and_then(|_| link_all(packages, &from, &to, project, packages.is_scope));
        if let Err(e) = linked {
            let hint = if cfg!(windows) {
                " (Windows allows links once Developer Mode is on, in its settings)"
            } else {
                ""
            };
            log::warn!("could not link {}: {e}{hint}", from.display());
        }
    }
}

fn link_all(
    packages: &Packages,
    from: &Path,
    to: &Path,
    project: &Project,
    is_scope: fn(&str) -> bool,
) -> std::io::Result<()> {
    // Links of an earlier run: packages come and go. Only links are ever removed.
    for entry in std::fs::read_dir(to)?.flatten() {
        if entry.file_type()?.is_symlink() {
            // On Windows, a link to a folder is removed like a folder.
            std::fs::remove_file(entry.path()).or_else(|_| std::fs::remove_dir(entry.path()))?;
        }
    }
    let clone = crate::util::canonicalize(&project.main)?;
    for entry in std::fs::read_dir(from)?.flatten() {
        let (name, path) = (entry.file_name(), entry.path());
        let name = name.to_string_lossy();
        if name.starts_with('.') || !path.is_dir() {
            continue;
        }
        if is_scope(&name) {
            let scope = to.join(&*name);
            std::fs::create_dir_all(&scope)?;
            link_all(packages, &path, &scope, project, |_| false)?;
            continue;
        }
        let installed = |p: &Path| {
            p.components()
                .any(|c| c == Component::Normal(packages.folder.as_ref()))
        };
        let own = crate::util::canonicalize(&path)?
            .strip_prefix(&clone)
            .ok()
            .filter(|p| !installed(p))
            .map(|p| project.root.join(p));
        symlink(
            &own.filter(|p| p.is_dir()).unwrap_or(path),
            &to.join(&*name),
        )?;
    }
    Ok(())
}

#[cfg(unix)]
fn symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

/// Not a junction, which needs no permission: Git deletes what those lead to when it removes a
/// worktree.
#[cfg(windows)]
fn symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    // Links don't work with `/` in them.
    std::os::windows::fs::symlink_dir(target.components().collect::<PathBuf>(), link)
}

/// Ruby LSP needs a `Gemfile.lock`, which libraries tend not to commit: takes the clone's, or
/// makes one.
pub fn lock_gems(project: &Project) {
    let (gemfile, lock) = (
        project.root.join("Gemfile"),
        project.root.join("Gemfile.lock"),
    );
    if !gemfile.is_file()
        || lock.exists()
        || std::fs::copy(project.main.join("Gemfile.lock"), &lock).is_ok()
    {
        return;
    }
    let bundle = super::server::on_path("bundle")
        .next()
        .unwrap_or_else(|| "bundle".into());
    let out = Command::new(bundle)
        .arg("lock")
        .current_dir(&project.root)
        .stdin(std::process::Stdio::null())
        .output();
    if !out.as_ref().is_ok_and(|o| o.status.success()) {
        log::warn!("could not lock gems: {out:?}");
    }
}

/// Runs `server` as if the clone's virtual environment were active.
pub fn activate_virtual_env(project: &Project, server: &mut Command) {
    let Some(env) = virtual_env(project) else {
        return;
    };
    let paths = std::env::var_os("PATH").unwrap_or_default();
    if let Ok(path) = std::env::join_paths(
        std::iter::once(env.join(if cfg!(windows) { "Scripts" } else { "bin" }))
            .chain(std::env::split_paths(&paths)),
    ) {
        server.env("PATH", path);
    }
    server.env("VIRTUAL_ENV", env).env_remove("PYTHONHOME");
}

/// The clone's environment nearest to the changed Python files, else the outermost one.
fn virtual_env(project: &Project) -> Option<PathBuf> {
    let parents = |f: &'_ str| {
        Path::new(f)
            .ancestors()
            .skip(1)
            .map(Path::to_path_buf)
            .collect::<Vec<_>>()
    };
    let changed = project
        .changed
        .iter()
        .filter(|f| f.ends_with(".py") || f.ends_with(".pyi"))
        .flat_map(|f| parents(f));
    let is_project = |f: &&String| {
        matches!(
            f.rsplit('/').next(),
            Some("pyproject.toml" | "setup.py" | "setup.cfg" | "requirements.txt" | "Pipfile")
        )
    };
    let mut projects: Vec<PathBuf> = project
        .files
        .iter()
        .filter(is_project)
        .filter_map(|f| Path::new(f).parent().map(Path::to_path_buf))
        .collect();
    projects.sort_by_key(|p| (p.components().count(), p.clone()));
    let mut seen = HashSet::new();
    changed
        .chain([PathBuf::new()])
        .chain(projects)
        .filter(|d| seen.insert(d.clone()))
        .flat_map(|d| [".venv", "venv", "env"].map(|name| project.main.join(&d).join(name)))
        .find(|env| env.join("pyvenv.cfg").is_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn project(dir: &Path, files: &[&str], changed: &[&str]) -> Project {
        let own = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let project = Project {
            root: dir.join("wt"),
            main: dir.join("main"),
            files: Arc::new(own(files)),
            changed: own(changed),
            ..Default::default()
        };
        for f in files {
            for side in [&project.root, &project.main] {
                write(&side.join(f));
            }
        }
        project
    }

    fn write(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "").unwrap();
    }

    #[test]
    fn packages_are_linked() {
        let dir = tempfile::tempdir().unwrap();
        let dir = crate::util::canonicalize(dir.path()).unwrap();
        let p = project(
            &dir,
            &[
                "package.json",
                "packages/a/package.json",
                "packages/b/package.json",
            ],
            &[],
        );
        write(&p.main.join("node_modules/dep/index.d.ts"));
        write(&p.main.join("node_modules/@types/node/index.d.ts"));
        write(&p.main.join("node_modules/.bin/tsc"));
        write(&p.main.join("packages/b/node_modules/old/index.js"));
        symlink(Path::new("../packages/a"), &p.main.join("node_modules/a")).unwrap();

        link(&NPM, &p);
        let to = |l: &str| std::fs::read_link(p.root.join(l)).ok();
        assert_eq!(
            to("node_modules/dep"),
            Some(p.main.join("node_modules/dep"))
        );
        assert_eq!(
            to("node_modules/@types/node"),
            Some(p.main.join("node_modules/@types/node"))
        );
        assert_eq!(
            to("node_modules/a"),
            Some(p.root.join("packages/a")),
            "the code under review"
        );
        assert_eq!(
            to("packages/b/node_modules/old"),
            Some(p.main.join("packages/b/node_modules/old"))
        );
        assert!(!p.root.join("node_modules/.bin").exists());
        assert!(!p.root.join("packages/a/node_modules").exists());

        // Again, after the clone's packages changed. What the links led to stays.
        std::fs::rename(
            p.main.join("node_modules/dep"),
            p.main.join("node_modules/dep2"),
        )
        .unwrap();
        link(&NPM, &p);
        assert!(p.root.join("node_modules/dep").symlink_metadata().is_err());
        assert!(p.root.join("node_modules/dep2/index.d.ts").is_file());
        assert!(
            p.main.join("node_modules/@types/node/index.d.ts").is_file()
                && p.main.join("packages/a/package.json").is_file()
        );
    }

    /// Cleaning up a review must not reach through the links into the clone's packages.
    #[test]
    fn removing_the_worktree_keeps_the_clone_s_packages() {
        let dir = tempfile::tempdir().unwrap();
        let (main, root) = (dir.path().join("main"), dir.path().join("wt"));
        write(&main.join("package.json"));
        let git = |args: &[&str]| crate::git::git(&main, args).unwrap();
        git(&["init", "-q"]);
        git(&["add", "-A"]);
        git(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "x",
        ]);
        write(&main.join("node_modules/dep/index.js"));
        write(&main.join("node_modules/@s/dep/index.js"));
        crate::git::ensure_worktree(&main, &root, git(&["rev-parse", "HEAD"]).trim()).unwrap();
        link(
            &NPM,
            &Project {
                root: root.clone(),
                main: main.clone(),
                files: Arc::new(vec!["package.json".into()]),
                changed: vec![],
                ..Default::default()
            },
        );
        assert!(root.join("node_modules/dep/index.js").is_file());

        crate::git::remove_worktree(&main, &root).unwrap();
        assert!(!root.exists());
        assert!(
            main.join("node_modules/dep/index.js").is_file()
                && main.join("node_modules/@s/dep/index.js").is_file()
        );
    }

    #[test]
    fn composer_packages_are_linked() {
        let dir = tempfile::tempdir().unwrap();
        let p = project(dir.path(), &["api/composer.json"], &[]);
        write(&p.main.join("api/vendor/acme/dep/src/Dep.php"));
        write(&p.main.join("api/vendor/autoload.php"));
        link(&COMPOSER, &p);
        assert_eq!(
            std::fs::read_link(p.root.join("api/vendor/acme/dep")).unwrap(),
            p.main.join("api/vendor/acme/dep")
        );
    }

    #[test]
    fn installed_packages_are_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let p = project(dir.path(), &["package.json"], &[]);
        write(&p.main.join("node_modules/dep/index.js"));
        write(&p.root.join("node_modules/own/index.js"));
        link(&NPM, &p);
        assert!(!p.root.join("node_modules/dep").exists());
        assert!(p.root.join("node_modules/own/index.js").is_file());
    }

    #[test]
    fn the_nearest_virtual_env_is_used() {
        let dir = tempfile::tempdir().unwrap();
        let files = ["a/pyproject.toml", "b/pyproject.toml", "b/src/x.py", "c.py"];
        let with = |changed: &[&str]| virtual_env(&project(dir.path(), &files, changed));
        assert_eq!(with(&[]), None);
        let main = dir.path().join("main");
        write(&main.join("a/.venv/pyvenv.cfg"));
        write(&main.join("b/venv/pyvenv.cfg"));
        assert_eq!(with(&["b/src/x.py"]), Some(main.join("b/venv")));
        assert_eq!(with(&["c.py"]), Some(main.join("a/.venv")));
        write(&main.join(".venv/pyvenv.cfg"));
        assert_eq!(with(&["c.py"]), Some(main.join(".venv")));
    }
}
