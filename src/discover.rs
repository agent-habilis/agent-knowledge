//! Finding bases on disk. Only `mcp` and `main` call this; the rest takes a [`Base`].

use std::io;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use ignore::WalkBuilder;

use crate::base::Base;
use crate::config::CONFIG_FILE;
use crate::text;

/// What a walk found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Discovery {
    pub bases: Vec<Base>,
    /// The folders whose config was not used, each with the reason: a bad config, or one that another user
    /// owns. The caller reports them; they are never an error and never silent.
    pub skipped: Vec<(PathBuf, String)>,
}

impl Discovery {
    /// Fails when a config nearer than `base` was skipped: a change meant for that folder must not land in
    /// a base further up unless the caller names it. `writes` says which of the two the caller was about to do.
    pub fn refuse_if_shadowed(&self, base: &Base, writes: bool) -> Result<()> {
        let nearer = self.skipped.iter().find(|(folder, _)| folder != base.root() && folder.starts_with(base.root()));
        if let Some((folder, reason)) = nearer {
            bail!(
                "nothing was {}: the config in {} is nearer than the base {} and was skipped: {}. Fix that config, or name the base {} yourself (tools: `base`; CLI: its folder as <dir>)",
                if writes { "changed" } else { "checked" },
                text::path(folder),
                text::path(base.root()),
                text::line(reason),
                text::path(base.root())
            );
        }
        Ok(())
    }

    /// Add the base of `folder`, if it has a config that `uid` owns and that opens.
    fn visit(&mut self, folder: &Path, uid: u32) {
        let reason = match check_config(folder, uid) {
            Ok(false) => return,
            Err(reason) => reason,
            Ok(true) => match Base::open(folder) {
                Ok(base) => return self.bases.push(base),
                Err(error) => format!("{error:#}"),
            },
        };
        self.skipped.push((folder.to_path_buf(), reason));
    }
}

/// Whether `folder` has a config that `uid` may use: `false` when it has none, the reason when it has one
/// that is not usable. `init` refuses what discovery would skip.
pub(crate) fn check_config(folder: &Path, uid: u32) -> Result<bool, String> {
    match std::fs::symlink_metadata(folder.join(CONFIG_FILE)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(format!("cannot read {CONFIG_FILE}: {error}")),
        Ok(metadata) if !metadata.is_file() => Err(format!("{CONFIG_FILE} is not a regular file")),
        Ok(metadata) if metadata.uid() != uid => Err(format!("another user owns {CONFIG_FILE}")),
        Ok(_) => Ok(true),
    }
}

/// The bases of `dir` and its ancestors, nearest first. Inside `home` the walk goes up to `home` inclusive,
/// across git roots; outside, up to the outermost git root, or only `dir` when there is none.
pub fn bases_above(dir: &Path, home: Option<&Path>) -> Result<Discovery> {
    let dir = folder(dir)?;
    // A home that does not resolve holds nothing.
    let home = home.and_then(|home| home.canonicalize().ok());
    let top = match home {
        Some(home) if dir.starts_with(&home) => home,
        _ => outermost_git_root(&dir).unwrap_or_else(|| dir.clone()),
    };
    let uid = current_user();
    let mut found = Discovery::default();
    for ancestor in dir.ancestors().take_while(|ancestor| ancestor.starts_with(&top)) {
        found.visit(ancestor, uid);
    }
    Ok(found)
}

/// `dir` and every base below it, respecting `.gitignore`, sorted by path. Hidden folders and symlinked
/// folders are not entered.
pub fn bases_below(dir: &Path) -> Result<Discovery> {
    let dir = folder(dir)?;
    let uid = current_user();
    let mut found = Discovery::default();
    let walk = WalkBuilder::new(&dir).ignore(false).git_global(false).sort_by_file_name(std::ffi::OsStr::cmp).build();
    for entry in walk {
        match entry {
            Ok(entry) if entry.file_type().is_some_and(|kind| kind.is_dir()) => found.visit(entry.path(), uid),
            Ok(_) => {}
            Err(error) => found.skipped.push((dir.clone(), error.to_string())),
        }
    }
    found.bases.sort_by(|a, b| a.root().cmp(b.root()));
    Ok(found)
}

/// `dir` with symlinks resolved. It must be a folder.
fn folder(dir: &Path) -> Result<PathBuf> {
    let resolved = dir.canonicalize().with_context(|| format!("cannot open {}", dir.display()))?;
    if !resolved.is_dir() {
        bail!("{} is not a folder", dir.display());
    }
    Ok(resolved)
}

/// The highest ancestor of `dir`, itself included, with a `.git` folder or file.
fn outermost_git_root(dir: &Path) -> Option<PathBuf> {
    dir.ancestors().filter(|ancestor| ancestor.join(".git").exists()).last().map(Path::to_path_buf)
}

pub(crate) fn current_user() -> u32 {
    rustix::process::geteuid().as_raw()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A temporary folder by its real path: on macOS the temp folder is behind a symlink.
    fn temp() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().canonicalize().unwrap();
        (dir, path)
    }

    fn make_base(folder: &Path) {
        std::fs::create_dir_all(folder).unwrap();
        std::fs::write(folder.join(CONFIG_FILE), "version = 1\n").unwrap();
    }

    fn roots(found: &Discovery) -> Vec<&Path> {
        found.bases.iter().map(Base::root).collect()
    }

    #[test]
    fn inside_home_the_walk_stops_at_home_and_crosses_git_roots() {
        let (_dir, top) = temp();
        let home = top.join("home");
        let project = home.join("code/project");
        make_base(&top);
        make_base(&home);
        make_base(&project);
        std::fs::create_dir_all(project.join(".git")).unwrap();
        std::fs::create_dir_all(project.join("src")).unwrap();
        let found = bases_above(&project.join("src"), Some(&home)).unwrap();
        assert_eq!(roots(&found), [project.as_path(), home.as_path()]);
        assert!(found.skipped.is_empty());
    }

    #[test]
    fn outside_home_the_walk_stops_at_the_outermost_git_root() {
        let (_dir, top) = temp();
        let outer = top.join("outer");
        let inner = outer.join("inner");
        make_base(&top);
        make_base(&outer);
        make_base(&inner);
        std::fs::create_dir_all(outer.join(".git")).unwrap();
        std::fs::write(inner.join(".git"), "gitdir: elsewhere\n").unwrap();
        let home = top.join("home");
        std::fs::create_dir_all(&home).unwrap();
        for home in [Some(home.as_path()), None] {
            assert_eq!(roots(&bases_above(&inner, home).unwrap()), [inner.as_path(), outer.as_path()]);
        }
    }

    #[test]
    fn outside_home_and_git_only_the_folder_itself_counts() {
        let (_dir, top) = temp();
        make_base(&top);
        make_base(&top.join("a"));
        assert_eq!(roots(&bases_above(&top.join("a"), None).unwrap()), [top.join("a").as_path()]);
        std::fs::create_dir_all(top.join("a/b")).unwrap();
        assert!(bases_above(&top.join("a/b"), None).unwrap().bases.is_empty());
    }

    #[test]
    fn a_bad_config_is_skipped_with_its_reason() {
        let (_dir, top) = temp();
        make_base(&top);
        std::fs::create_dir_all(top.join("bad")).unwrap();
        std::fs::write(top.join("bad").join(CONFIG_FILE), "version = 9\n").unwrap();
        std::fs::create_dir_all(top.join("link")).unwrap();
        std::os::unix::fs::symlink(top.join(CONFIG_FILE), top.join("link").join(CONFIG_FILE)).unwrap();

        let above = bases_above(&top.join("bad"), Some(&top)).unwrap();
        assert_eq!(roots(&above), [top.as_path()]);
        assert_eq!(above.skipped.len(), 1);
        assert!(above.skipped[0].1.contains("version"), "{:?}", above.skipped);

        let below = bases_below(&top).unwrap();
        assert_eq!(roots(&below), [top.as_path()]);
        let skipped: Vec<&Path> = below.skipped.iter().map(|(folder, _)| folder.as_path()).collect();
        assert_eq!(skipped, [top.join("bad").as_path(), top.join("link").as_path()]);
    }

    #[test]
    fn a_config_of_another_user_is_skipped() {
        let (_dir, top) = temp();
        make_base(&top);
        let mut found = Discovery::default();
        found.visit(&top, current_user() + 1);
        assert!(found.bases.is_empty());
        assert!(found.skipped[0].1.contains("another user"), "{:?}", found.skipped);
    }

    #[test]
    fn below_respects_gitignore_and_skips_hidden_folders() {
        let (_dir, top) = temp();
        std::fs::create_dir_all(top.join(".git")).unwrap();
        std::fs::write(top.join(".gitignore"), "target/\n").unwrap();
        for folder in ["b", "a/deep", "target/x", ".hidden/x"] {
            make_base(&top.join(folder));
        }
        let found = bases_below(&top).unwrap();
        assert_eq!(roots(&found), [top.join("a/deep").as_path(), top.join("b").as_path()]);
    }

    #[test]
    fn a_missing_folder_or_a_file_is_an_error() {
        let (_dir, top) = temp();
        std::fs::write(top.join("file"), "").unwrap();
        for bad in [top.join("missing"), top.join("file")] {
            assert!(bases_above(&bad, None).is_err());
            assert!(bases_below(&bad).is_err());
        }
    }
}
