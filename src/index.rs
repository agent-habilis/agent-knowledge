//! The `index.md` files of a bundle: whole file, sorted, no folder descriptions. The root frontmatter is
//! kept as raw text (OKF 8.1). The concepts come from [`Base::bundle`].
//!
//! The root `index.md`: `init` creates it with its frontmatter only, through [`crate::base::create_atomic`],
//! then calls [`update()`], which fills the body and keeps the frontmatter. With no root index, [`update()`]
//! creates one whose frontmatter is `okf_version: "0.3"` only. A root index that opens a frontmatter block
//! and never closes it is left alone, so no text is lost; `lint` reports it.
//!
//! A folder has an index when a concept is in it or below it. An index in a folder that lost its last concept
//! is emptied, so it lists nothing that is gone.
//!
//! An index of a folder with a file that [`Base::load`] skipped is left as it is, so a concept never leaves
//! the committed index only because it could not be read. `lint` reports each such file as an error.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use okf_core::Concept;
use okf_core::index::{IndexEntry, build_index_text};

use crate::base::{Base, Lock, write_atomic};

const INDEX_FILE: &str = "index.md";
const DEFAULT_FRONTMATTER: &str = "---\nokf_version: \"0.3\"\n---\n";

/// The files and folders that [`Base::load`] skipped, each with the reason.
type Skipped = Vec<(PathBuf, String)>;

/// The `index.md` files whose generated text differs from the file, missing ones included, sorted.
pub fn stale(base: &Base) -> Result<Vec<PathBuf>> {
    Ok(plan(base)?.0.into_keys().collect())
}

/// Rewrite, atomically, each index that [`stale`] names, and return those paths. `lock` is the
/// [`Base::lock`] of `base`, which `write`, `init`, and `lint --fix` take themselves, once; it is not
/// re-entrant. The root index follows the contract in the module docs.
pub fn update(base: &Base, lock: &Lock) -> Result<Vec<PathBuf>> {
    Ok(update_reporting(base, lock)?.0)
}

/// [`update()`], which also returns what was skipped, so a caller can say which indexes were left as they are.
pub(crate) fn update_reporting(base: &Base, _lock: &Lock) -> Result<(Vec<PathBuf>, Skipped)> {
    let (planned, skipped) = plan(base)?;
    let mut written = Vec::new();
    for (path, text) in planned {
        write_atomic(&path, &text)?;
        written.push(path);
    }
    Ok((written, skipped))
}

/// The indexes that differ, each with its new text.
fn plan(base: &Base) -> Result<(BTreeMap<PathBuf, String>, Skipped)> {
    let loaded = base.load()?;
    let root = base.content();

    // Every folder that needs an index, with its concepts and its child folders.
    let mut folders: BTreeMap<PathBuf, (Vec<&Concept>, BTreeSet<String>)> = BTreeMap::new();
    folders.entry(root.to_path_buf()).or_default();
    for concept in &loaded.concepts {
        let mut folder = concept.path.parent().context("a concept is in a folder")?;
        folders.entry(folder.to_path_buf()).or_default().0.push(concept);
        while folder != root {
            let name = folder.file_name().context("a folder below the content folder has a name")?;
            let name = name.to_string_lossy().into_owned();
            folder = folder.parent().context("a folder below the content folder has a parent")?;
            folders.entry(folder.to_path_buf()).or_default().1.insert(name);
        }
    }
    // Indexes that are left in folders with nothing to list.
    for index in loaded.files.iter().filter(|file| file_name(file) == INDEX_FILE) {
        if let Some(folder) = index.parent() {
            folders.entry(folder.to_path_buf()).or_default();
        }
    }

    // A folder with a skipped file keeps its index as it is, so no entry is lost. Its parents still list it.
    let mut frozen = BTreeSet::new();
    for (path, _) in &loaded.skipped {
        let mut folder = if path.is_dir() { path.as_path() } else { path.parent().unwrap_or(root) };
        frozen.insert(folder.to_path_buf());
        if folder.join(INDEX_FILE).symlink_metadata().is_err() && !path.is_dir() {
            continue;
        }
        while folder != root {
            let name = file_name(folder);
            folder = folder.parent().context("a folder below the content folder has a parent")?;
            folders.entry(folder.to_path_buf()).or_default().1.insert(name);
        }
    }

    let mut planned = BTreeMap::new();
    for (folder, (concepts, subfolders)) in folders {
        if frozen.contains(&folder) {
            continue;
        }
        // On a file system that ignores case, writing `index.md` would replace a concept named `Index.md`.
        if concepts.iter().any(|concept| file_name(&concept.path).eq_ignore_ascii_case(INDEX_FILE)) {
            continue;
        }
        let path = folder.join(INDEX_FILE);
        let current = read_regular(&path)?;
        let body = body(&concepts, &subfolders);
        let text = if folder == root {
            let Some(text) = root_text(current.as_deref(), &body) else { continue };
            text
        } else {
            body
        };
        // A checkout can turn line endings into CRLF; that alone is not a change.
        if current.is_none_or(|current| current.replace("\r\n", "\n") != text.replace("\r\n", "\n")) {
            planned.insert(path, text);
        }
    }
    Ok((planned, loaded.skipped))
}

/// The list of an index, or an empty string when there is nothing to list.
fn body(concepts: &[&Concept], subfolders: &BTreeSet<String>) -> String {
    if concepts.is_empty() && subfolders.is_empty() {
        return String::new();
    }
    let listed = concepts.iter().map(|concept| {
        let frontmatter = &concept.document.frontmatter;
        let title = frontmatter.title().filter(|title| !title.trim().is_empty());
        IndexEntry {
            type_: concept.type_().unwrap_or_default().into_owned(),
            title: title.map_or_else(|| concept.id.name().to_owned(), |title| title.into_owned()),
            link: file_name(&concept.path),
            description: frontmatter.description().unwrap_or_default().into_owned(),
        }
    });
    let folders = subfolders.iter().map(|name| IndexEntry {
        type_: "Subdirectories".to_owned(),
        title: name.clone(),
        link: format!("{name}/{INDEX_FILE}"),
        description: String::new(),
    });
    build_index_text(&listed.chain(folders).collect::<Vec<_>>())
}

/// The root index: the frontmatter as it is in `current`, then `body`. `None` when `current` must be left
/// alone because its frontmatter block never closes.
fn root_text(current: Option<&str>, body: &str) -> Option<String> {
    let mut block = match current {
        Some(text) => frontmatter_block(text)?.unwrap_or(DEFAULT_FRONTMATTER).to_owned(),
        None => DEFAULT_FRONTMATTER.to_owned(),
    };
    let crlf = block.contains("\r\n");
    if !block.ends_with('\n') {
        block.push_str(if crlf { "\r\n" } else { "\n" });
    }
    if !body.is_empty() {
        let body = format!("\n{body}");
        block.push_str(&if crlf { body.replace('\n', "\r\n") } else { body });
    }
    Some(block)
}

/// The frontmatter block at the start of `text`, byte for byte, both delimiters included. `Some(None)` when
/// there is no block, and `None` when the block never closes.
fn frontmatter_block(text: &str) -> Option<Option<&str>> {
    let delimiter = |line: &str| line.trim_end() == "---";
    let mut lines = text.split_inclusive('\n');
    let first = lines.next().unwrap_or_default();
    if !delimiter(first.strip_prefix('\u{feff}').unwrap_or(first)) {
        return Some(None);
    }
    let mut end = first.len();
    for line in lines {
        end += line.len();
        if delimiter(line) {
            return Some(Some(&text[..end]));
        }
    }
    None
}

/// The text of `path`, or `None` when it is missing or not a regular file. A symlink is never followed: it
/// can lead out of the content folder, and the rename of an update replaces the link itself.
fn read_regular(path: &Path) -> Result<Option<String>> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => {
            let bytes = std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
            Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
        }
        Ok(_) => Ok(None),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("cannot read {}", path.display())),
    }
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::CONFIG_FILE;

    fn fixture() -> (tempfile::TempDir, Base) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(CONFIG_FILE), "version = 1\n").unwrap();
        let base = Base::open(dir.path()).unwrap();
        (dir, base)
    }

    fn put(base: &Base, path: &str, text: &str) {
        write_atomic(&base.content().join(path), text).unwrap();
    }

    fn text(base: &Base, path: &str) -> String {
        std::fs::read_to_string(base.content().join(path)).unwrap()
    }

    fn run(base: &Base) -> Vec<PathBuf> {
        update(base, &base.lock().unwrap()).unwrap()
    }

    #[test]
    fn an_empty_base_gets_a_root_index() {
        let (_dir, base) = fixture();
        assert_eq!(stale(&base).unwrap(), [base.content().join(INDEX_FILE)]);
        run(&base);
        assert_eq!(text(&base, INDEX_FILE), DEFAULT_FRONTMATTER);
        assert!(stale(&base).unwrap().is_empty());
    }

    #[test]
    fn lists_concepts_and_folders_and_skips_the_rest() {
        let (_dir, base) = fixture();
        put(&base, "b.md", "---\ntype: Note\ntitle: Beta\ndescription: Second.\n---\n");
        put(&base, "a b.md", "---\ntype: Note\n---\n");
        put(&base, "deep/er/c.md", "---\ntype: Guide\ntitle: C\n---\n");
        put(&base, "readme.md", "no frontmatter\n");
        put(&base, ".hidden/d.md", "---\ntype: Note\n---\n");
        assert_eq!(run(&base).len(), 3);
        assert_eq!(
            text(&base, INDEX_FILE),
            format!(
                "{DEFAULT_FRONTMATTER}\n# Note\n\n* [a b](a%20b.md)\n* [Beta](b.md) - Second.\n\n\
                 # Subdirectories\n\n* [deep](deep/index.md)\n"
            )
        );
        assert_eq!(text(&base, "deep/index.md"), "# Subdirectories\n\n* [er](er/index.md)\n");
        assert_eq!(text(&base, "deep/er/index.md"), "# Guide\n\n* [C](c.md)\n");
        assert!(stale(&base).unwrap().is_empty());
        assert!(run(&base).is_empty());
    }

    #[test]
    fn keeps_the_root_frontmatter_byte_for_byte() {
        let (_dir, base) = fixture();
        let block = "---\n# a comment\nokf_version:   '0.3'\ntitle: Kept\n---\n";
        put(&base, INDEX_FILE, &format!("{block}\nold text\n"));
        put(&base, "a.md", "---\ntype: Note\n---\n");
        run(&base);
        assert_eq!(text(&base, INDEX_FILE), format!("{block}\n# Note\n\n* [a](a.md)\n"));
    }

    #[test]
    fn crlf_line_endings_alone_are_not_stale() {
        let (_dir, base) = fixture();
        put(&base, "a.md", "---\ntype: Note\n---\n");
        run(&base);
        put(&base, INDEX_FILE, &text(&base, INDEX_FILE).replace('\n', "\r\n"));
        assert!(stale(&base).unwrap().is_empty());
    }

    #[test]
    fn leaves_a_root_index_with_an_open_block_alone() {
        let (_dir, base) = fixture();
        put(&base, INDEX_FILE, "---\ntitle: never closed\n");
        assert!(run(&base).is_empty());
        assert_eq!(text(&base, INDEX_FILE), "---\ntitle: never closed\n");
    }

    #[test]
    fn empties_the_index_of_a_folder_with_no_concept() {
        let (_dir, base) = fixture();
        put(&base, "old/a.md", "---\ntype: Note\n---\n");
        run(&base);
        std::fs::remove_file(base.content().join("old/a.md")).unwrap();
        assert_eq!(run(&base).len(), 2);
        assert_eq!(text(&base, "old/index.md"), "");
        assert_eq!(text(&base, INDEX_FILE), DEFAULT_FRONTMATTER);
    }

    #[test]
    fn a_skipped_concept_keeps_its_index_entry() {
        let (_dir, base) = fixture();
        put(&base, "sub/a.md", "---\ntype: Note\n---\n");
        run(&base);
        let (root, sub) = (text(&base, INDEX_FILE), text(&base, "sub/index.md"));
        put(&base, "sub/a.md", "---\ntype: [\n---\n");
        put(&base, "sub/b.md", "---\ntype: Note\n---\n");
        put(&base, "c.md", "---\ntype: Note\n---\n");
        run(&base);
        assert_eq!(text(&base, "sub/index.md"), sub, "frozen");
        assert!(text(&base, INDEX_FILE).contains("(sub/index.md)"), "the parent still lists it: {root}");
        assert!(text(&base, INDEX_FILE).contains("(c.md)"), "other folders are updated");
    }

    #[test]
    fn never_reads_or_writes_through_a_symlink() {
        let (_dir, base) = fixture();
        let outside = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(outside.path(), "---\ntitle: outside\n---\n").unwrap();
        std::fs::create_dir_all(base.content()).unwrap();
        std::os::unix::fs::symlink(outside.path(), base.content().join(INDEX_FILE)).unwrap();
        run(&base);
        assert_eq!(text(&base, INDEX_FILE), DEFAULT_FRONTMATTER);
        assert_eq!(std::fs::read_to_string(outside.path()).unwrap(), "---\ntitle: outside\n---\n");
    }
}
