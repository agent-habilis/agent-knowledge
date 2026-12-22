//! A resolved knowledge base, and the operations on its files: paths, read, and write.
//!
//! Everything below `mcp` and `main` takes a [`Base`]; only those two call [`crate::discover`].

#![allow(unused_variables)] // PART0-STUB: remove when the bodies land.

use std::fs::File;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use okf_core::{DateTime, Source};

use crate::config::{CONFIG_FILE, Config};
use crate::flags::Flags;

/// A base folder with its content folder, both absolute and with symlinks resolved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Base {
    root: PathBuf,
    content: PathBuf,
}

/// The advisory lock of a base. Dropping it releases the lock.
#[derive(Debug)]
pub struct Lock(#[allow(dead_code)] File);

/// What [`read()`] returns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Read {
    /// The root of the base that holds the file.
    pub base: PathBuf,
    /// The absolute path of the file.
    pub path: PathBuf,
    pub text: String,
    pub flags: Flags,
    /// [`revision`] of `text`.
    pub revision: String,
}

/// The input of [`write()`].
#[derive(Clone, Debug)]
pub struct WriteRequest {
    /// The concept path in the bundle, such as `decisions/retry.md`.
    pub path: String,
    pub type_: String,
    pub title: String,
    pub description: String,
    pub body: String,
    /// The OKF actor that writes.
    pub by: String,
    /// `None` keeps the value that the file has.
    pub tags: Option<Vec<String>>,
    pub sources: Option<Vec<Source>>,
    /// `draft`, `stable`, or `deprecated`. A new concept without one is a draft.
    pub status: Option<String>,
    pub superseded_by: Option<String>,
    /// `None` creates and fails if the file exists. `Some` updates and fails if the file changed.
    pub revision: Option<String>,
    pub now: DateTime,
}

/// What a [`write()`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Written {
    pub path: PathBuf,
    pub created: bool,
    pub revision: String,
    pub warnings: Vec<String>,
}

impl Base {
    /// Open the base at the folder `root`, which must hold a config file. The content folder may be missing;
    /// if it exists, or any part of it does, it must stay inside `root` after symlinks resolve.
    pub fn open(root: &Path) -> Result<Self> {
        let root = root.canonicalize().with_context(|| format!("cannot open {}", root.display()))?;
        if !std::fs::symlink_metadata(root.join(CONFIG_FILE)).is_ok_and(|metadata| metadata.is_file()) {
            bail!("{} has no regular file {CONFIG_FILE}", root.display());
        }
        let config = Config::load(&root)?;
        let mut content = root.clone();
        for part in config.path.components() {
            content.push(part);
            if std::fs::symlink_metadata(&content).is_ok() {
                content = content.canonicalize().with_context(|| format!("cannot open {}", content.display()))?;
            }
        }
        if content == root || !content.starts_with(&root) {
            bail!("the content folder of {} is not inside it", root.display());
        }
        Ok(Self { root, content })
    }

    /// The base folder. Its path names the base.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The content folder: the OKF bundle.
    pub fn content(&self) -> &Path {
        &self.content
    }

    /// Wait for the advisory lock of this base, on the config file itself.
    pub fn lock(&self) -> Result<Lock> {
        let path = self.root.join(CONFIG_FILE);
        let file = File::open(&path).with_context(|| format!("cannot open {}", path.display()))?;
        file.lock().with_context(|| format!("cannot lock {}", path.display()))?;
        Ok(Lock(file))
    }

    /// The file of `path`, a bundle path or an absolute path. Fails unless it is inside the content folder
    /// after symlinks resolve. The file may be missing.
    pub fn resolve(&self, path: &str) -> Result<PathBuf> {
        todo!()
    }
}

/// The base that `wanted` names in `bases`, or the first (nearest) one.
pub fn select<'a>(bases: &'a [Base], wanted: Option<&Path>) -> Result<&'a Base> {
    todo!()
}

/// Read one file. `path` is absolute or a bundle path (the first base that has it wins); without one, the
/// index of the selected base. `base` narrows to one of `bases`, which are ordered nearest first.
pub fn read(bases: &[Base], path: Option<&str>, base: Option<&Path>, now: DateTime) -> Result<Read> {
    todo!()
}

/// Create or update one concept, under the lock of the base, then update the indexes with
/// [`crate::index::update`].
pub fn write(base: &Base, request: &WriteRequest) -> Result<Written> {
    todo!()
}

/// The revision of a file: a hash of its content.
pub fn revision(text: &str) -> String {
    blake3::hash(text.as_bytes()).to_hex().to_string()
}

/// Write `path` through a temp file and a rename, so no reader sees half a file.
pub fn write_atomic(path: &Path, text: &str) -> Result<()> {
    let staged = staged(path, text)?;
    if let Ok(metadata) = std::fs::metadata(path) {
        std::fs::set_permissions(staged.path(), metadata.permissions())?;
    }
    staged.persist(path).with_context(|| format!("cannot write {}", path.display()))?;
    Ok(())
}

/// Like [`write_atomic`], but fails if `path` exists.
pub fn create_atomic(path: &Path, text: &str) -> Result<()> {
    staged(path, text)?.persist_noclobber(path).with_context(|| format!("cannot create {}", path.display()))?;
    Ok(())
}

fn staged(path: &Path, text: &str) -> Result<tempfile::NamedTempFile> {
    let parent = path.parent().context("a file path has a folder")?;
    std::fs::create_dir_all(parent).with_context(|| format!("cannot make {}", parent.display()))?;
    let mut staged = tempfile::Builder::new()
        .prefix(".agent-knowledge-")
        .suffix(".tmp")
        .permissions(default_permissions())
        .tempfile_in(parent)
        .with_context(|| format!("cannot write in {}", parent.display()))?;
    staged.write_all(text.as_bytes())?;
    Ok(staged)
}

/// The mode of a new file before the umask: a temp file is private by default, and these files are
/// for git and the team.
fn default_permissions() -> std::fs::Permissions {
    std::os::unix::fs::PermissionsExt::from_mode(0o666)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_with(config: &str) -> (tempfile::TempDir, Result<Base>) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(CONFIG_FILE), config).unwrap();
        let base = Base::open(dir.path());
        (dir, base)
    }

    #[test]
    fn opens_with_or_without_the_content_folder() {
        let (dir, base) = base_with("version = 1\npath = \"docs/kb\"\n");
        let base = base.unwrap();
        assert_eq!(base.content(), dir.path().canonicalize().unwrap().join("docs/kb"));
        assert!(base.lock().is_ok());
    }

    #[test]
    fn refuses_a_content_folder_that_leaves_the_base() {
        let outside = tempfile::tempdir().unwrap();
        let (dir, _) = base_with("version = 1\n");
        std::os::unix::fs::symlink(outside.path(), dir.path().join("knowledge")).unwrap();
        assert!(Base::open(dir.path()).is_err());
        std::fs::remove_file(dir.path().join("knowledge")).unwrap();
        std::os::unix::fs::symlink(dir.path(), dir.path().join("knowledge")).unwrap();
        assert!(Base::open(dir.path()).is_err(), "the content folder is the base itself");
    }

    #[test]
    fn create_does_not_replace_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a/b.md");
        create_atomic(&file, "one").unwrap();
        assert!(create_atomic(&file, "two").is_err());
        write_atomic(&file, "three").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "three");
    }
}
