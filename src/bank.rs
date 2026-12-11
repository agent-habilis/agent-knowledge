//! The memory bank as OKF v0.2 concepts: what the MCP tools `list`, `read`, `write`, `rename`, and
//! `delete` do. The rules the skills once asked an agent to follow are checked here: a path is a
//! relative `.md` file inside the bank that syncs, a concept has a `type`, and every change keeps
//! the folder `index.md` files and the bank `log.md` up to date.

use std::fmt;
use std::io;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail};
use okf_core::Document;
use okf_core::concept_id::{ConceptId, is_portable_segment};
use okf_core::log::Log;

use crate::sync;

const INDEX: &str = "index.md";
const LOG: &str = "log.md";
const ROOT_INDEX_FRONTMATTER: &str = "---\nokf_version: \"0.2\"\n---\n";
const LOG_TITLE: &str = "Directory Update Log";

/// A file of the bank, by its path relative to the bank root, with `/` between parts.
///
/// Every value names a `.md` file that syncs: no `..`, no hidden part, no absolute path.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct BankPath(String);

impl BankPath {
    pub fn parse(text: &str) -> Result<Self> {
        let text = text.trim().trim_start_matches('/');
        if text.is_empty() {
            bail!("the path is empty");
        }
        if !text.ends_with(".md") {
            bail!("{text:?} is not a .md file: the bank holds OKF concepts only");
        }
        for part in text.split('/') {
            match part {
                "" => bail!("{text:?} has an empty part"),
                "." | ".." => bail!("{text:?} leaves the bank"),
                _ if part.starts_with('.') => bail!("{text:?} has a hidden part, and hidden files do not sync"),
                _ if part.contains('\\') => bail!("{text:?} has a backslash"),
                _ => {}
            }
        }
        Ok(Self(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The folder part, `""` for a file at the root.
    fn dir(&self) -> &str {
        self.0.rfind('/').map_or("", |slash| &self.0[..slash])
    }

    /// The file name, with `.md`.
    fn name(&self) -> &str {
        self.0.rsplit('/').next().unwrap_or(&self.0)
    }

    /// `index.md` or `log.md`: the bank keeps them, so a tool never writes them as a concept.
    fn is_reserved(&self) -> bool {
        matches!(self.name(), INDEX | LOG)
    }

    /// A concept path: one that is not reserved.
    fn concept(text: &str) -> Result<Self> {
        let path = Self::parse(text)?;
        if path.is_reserved() {
            bail!("{} is kept by the bank; write a concept, and the bank updates it", path.0);
        }
        Ok(path)
    }

    /// The path of a concept a tool creates. Each part is portable (`[A-Za-z0-9_][A-Za-z0-9_.-]*`), so the
    /// index and log can link to it as it is, with no `#`, space, or parenthesis to encode.
    fn new_concept(text: &str) -> Result<Self> {
        let path = Self::concept(text)?;
        let stem = path.0.strip_suffix(".md").unwrap_or(&path.0);
        if let Some(part) = stem.split('/').find(|part| !is_portable_segment(part)) {
            bail!("{part:?} in {path} is not a portable name: use letters, digits, '-', '_', and '.'");
        }
        Ok(path)
    }

    fn concept_id(&self) -> Option<ConceptId> {
        ConceptId::parse(self.0.strip_suffix(".md")?).ok()
    }
}

impl fmt::Display for BankPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// One concept, as `list` shows it.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Entry {
    pub path: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub title: String,
    pub description: String,
}

/// What a `write` did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Written {
    Created,
    Updated,
}

/// The bank at `root`: a folder that a share or a mount keeps in sync.
pub struct Bank {
    root: PathBuf,
}

impl Bank {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Every concept that syncs, sorted by path. A file whose frontmatter does not parse is listed with an
    /// empty type, so `lint` can name it.
    pub fn list(&self) -> Result<Vec<Entry>> {
        let ignore = sync::read_ignore(&self.root).context("cannot read the ignore file")?;
        let mut entries = Vec::new();
        let mut stack = vec![self.root.clone()];
        while let Some(dir) = stack.pop() {
            let listing = match std::fs::read_dir(&dir) {
                Ok(listing) => listing,
                // A peer can delete a folder between the listing and the read.
                Err(error) if error.kind() == io::ErrorKind::NotFound && dir != self.root => continue,
                Err(error) => return Err(error).with_context(|| format!("cannot read {}", dir.display())),
            };
            for item in listing {
                let item = item?;
                let path = item.path();
                let Some(rel) = relative(&self.root, &path) else { continue };
                let kind = item.file_type()?;
                if kind.is_dir() && !ignore.is_ignored(&rel, true) {
                    stack.push(path);
                } else if kind.is_file() && !ignore.is_ignored(&rel, false) {
                    let Ok(bank_path) = BankPath::parse(&rel) else { continue };
                    if bank_path.is_reserved() {
                        continue;
                    }
                    let Ok(text) = std::fs::read_to_string(&path) else { continue };
                    entries.push(entry(&bank_path, &text));
                }
            }
        }
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(entries)
    }

    /// The text of a concept, an `index.md`, or the `log.md`.
    pub fn read(&self, path: &str) -> Result<String> {
        let path = BankPath::parse(path)?;
        self.check_syncs(&path)?;
        let file = self.file(&path)?;
        std::fs::read_to_string(&file).with_context(|| format!("cannot read {path}"))
    }

    /// Write the concept at `path`, then list it in its folder `index.md` and log the change. `content` is the
    /// whole file: YAML frontmatter with a `type`, then the body.
    pub fn write(&self, path: &str, content: &str, today: &str) -> Result<Written> {
        let path = BankPath::new_concept(path)?;
        self.check_syncs(&path)?;
        let document = parse_concept(&path, content)?;
        let file = self.file(&path)?;
        self.check_upkeep(&[&path])?;
        let written = if file.exists() { Written::Updated } else { Written::Created };
        write_file(&file, content)?;
        let (title, description) = title_and_description(&path, &document);
        self.list_in_index(&path, &title, &description)?;
        let link = format!("[{title}](/{path})");
        match written {
            Written::Created => self.log(today, "Creation", &format!("Added {link}."))?,
            Written::Updated => self.log(today, "Update", &format!("Updated {link}."))?,
        }
        Ok(written)
    }

    /// Move the concept at `from` to `to`, fix both folder indexes, and log it. Links to `from` in other
    /// concepts are not rewritten: the result names them, so the agent can fix each one.
    pub fn rename(&self, from: &str, to: &str, today: &str) -> Result<Vec<String>> {
        let from = BankPath::concept(from)?;
        let to = BankPath::new_concept(to)?;
        self.check_syncs(&from)?;
        self.check_syncs(&to)?;
        let source = self.file(&from)?;
        let target = self.file(&to)?;
        if !source.is_file() {
            bail!("{from} does not exist");
        }
        let text = std::fs::read_to_string(&source).with_context(|| format!("cannot read {from}"))?;
        let document = parse_concept(&from, &text)?;
        self.check_upkeep(&[&from, &to])?;
        create_file(&target, &text).with_context(|| format!("cannot create {to}"))?;
        std::fs::remove_file(&source).with_context(|| format!("cannot remove {from}"))?;
        self.unlist_in_index(&from)?;
        let (title, description) = title_and_description(&to, &document);
        self.list_in_index(&to, &title, &description)?;
        self.log(today, "Rename", &format!("Moved {title} from /{from} to [/{to}](/{to})."))?;
        self.linking_to(&from)
    }

    /// Delete the concept at `path`, take it out of its folder index, and log it. Returns the concepts that
    /// still link to it.
    pub fn delete(&self, path: &str, today: &str) -> Result<Vec<String>> {
        let path = BankPath::concept(path)?;
        self.check_syncs(&path)?;
        let file = self.file(&path)?;
        let text = std::fs::read_to_string(&file).with_context(|| format!("cannot read {path}"))?;
        self.check_upkeep(&[&path])?;
        let title = Document::parse(&text)
            .ok()
            .and_then(|document| document.frontmatter.title().map(|title| title.into_owned()))
            .unwrap_or_else(|| stem(&path).to_owned());
        std::fs::remove_file(&file).with_context(|| format!("cannot remove {path}"))?;
        self.unlist_in_index(&path)?;
        self.log(today, "Deletion", &format!("Removed {title} (/{path})."))?;
        self.linking_to(&path)
    }

    /// The file of `path`, after checking that no part of it is a symlink that leads out of the bank.
    fn file(&self, path: &BankPath) -> Result<PathBuf> {
        let mut at = self.root.clone();
        for part in path.as_str().split('/') {
            at.push(part);
            if at.is_symlink() {
                bail!("{path} goes through a symlink, and symlinks do not sync");
            }
        }
        Ok(at)
    }

    /// Fails unless every `index.md` that a change to `paths` rewrites, and the `log.md`, is a regular file or
    /// missing. Checked before the change, so a bad one fails the tool with nothing changed rather than halfway.
    fn check_upkeep(&self, paths: &[&BankPath]) -> Result<()> {
        let mut files = vec![self.file(&BankPath(LOG.to_owned()))?];
        for path in paths {
            let parts: Vec<&str> = path.dir().split('/').filter(|part| !part.is_empty()).collect();
            for depth in 0..=parts.len() {
                files.push(self.index_file(&parts[..depth].join("/"))?);
            }
        }
        for file in files {
            match std::fs::symlink_metadata(&file) {
                Ok(metadata) if !metadata.is_file() => {
                    bail!("{} is not a regular file; fix it, then try again", file.display())
                }
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error).with_context(|| format!("cannot read {}", file.display())),
            }
        }
        Ok(())
    }

    /// Fails if the ignore file keeps `path` from syncing: a write there would reach no peer.
    fn check_syncs(&self, path: &BankPath) -> Result<()> {
        let ignore = sync::read_ignore(&self.root).context("cannot read the ignore file")?;
        let dir = path.dir();
        let mut prefix = String::new();
        for part in dir.split('/').filter(|part| !part.is_empty()) {
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(part);
            if ignore.is_ignored(&prefix, true) {
                bail!("{path} is excluded by .agentignore, so it would not sync");
            }
        }
        if ignore.is_ignored(path.as_str(), false) {
            bail!("{path} is excluded by .agentignore, so it would not sync");
        }
        Ok(())
    }

    /// Add or update the line of `path` in its folder `index.md`, and list each folder above it in its
    /// parent's index, down from the root.
    fn list_in_index(&self, path: &BankPath, title: &str, description: &str) -> Result<()> {
        let dir = path.dir();
        let line = index_line(title, path.name(), description);
        self.edit_index(dir, |lines| upsert(lines, &format!("]({})", path.name()), &line))?;
        let parts: Vec<&str> = dir.split('/').filter(|part| !part.is_empty()).collect();
        for depth in 0..parts.len() {
            let parent = parts[..depth].join("/");
            let child = parts[depth];
            let link = format!("{child}/");
            let line = format!("* [{}]({link})", group_title(child));
            self.edit_index(&parent, |lines| {
                if !lines.iter().any(|existing| existing.contains(&format!("]({link})"))) {
                    lines.push(line.clone());
                }
            })?;
        }
        Ok(())
    }

    fn unlist_in_index(&self, path: &BankPath) -> Result<()> {
        let needle = format!("]({})", path.name());
        let file = self.index_file(path.dir())?;
        if !file.exists() {
            return Ok(());
        }
        self.edit_index(path.dir(), |lines| lines.retain(|line| !line.contains(&needle)))
    }

    /// The `index.md` of `dir`, through no symlink.
    fn index_file(&self, dir: &str) -> Result<PathBuf> {
        let path = if dir.is_empty() { INDEX.to_owned() } else { format!("{dir}/{INDEX}") };
        self.file(&BankPath(path))
    }

    /// Rewrite the bullet lines of the `index.md` of `dir` with `edit`; other lines stay. The root index
    /// starts with the `okf_version` frontmatter.
    fn edit_index(&self, dir: &str, edit: impl FnOnce(&mut Vec<String>)) -> Result<()> {
        let file = self.index_file(dir)?;
        let text = match std::fs::read_to_string(&file) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if dir.is_empty() {
                    ROOT_INDEX_FRONTMATTER.to_owned()
                } else {
                    String::new()
                }
            }
            Err(error) => return Err(error).with_context(|| format!("cannot read {}", file.display())),
        };
        let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
        edit(&mut lines);
        let mut out = lines.join("\n");
        out.push('\n');
        write_file(&file, &out)
    }

    fn log(&self, today: &str, kind: &str, text: &str) -> Result<()> {
        let file = self.file(&BankPath(LOG.to_owned()))?;
        let mut log = match std::fs::read_to_string(&file) {
            Ok(existing) => Log::parse(&existing),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                Log { title: Some(LOG_TITLE.to_owned()), ..Log::default() }
            }
            Err(error) => return Err(error).with_context(|| format!("cannot read {LOG}")),
        };
        log.append_entry(today, Some(kind), text);
        write_file(&file, &log.to_markdown())
    }

    /// The concepts with a link to `path`: bank-absolute or relative, literal or percent-encoded.
    fn linking_to(&self, path: &BankPath) -> Result<Vec<String>> {
        let Some(target) = path.concept_id() else { return Ok(Vec::new()) };
        let mut found = Vec::new();
        for entry in self.list()? {
            let Ok(text) = std::fs::read_to_string(self.root.join(&entry.path)) else { continue };
            let Ok(document) = Document::parse(&text) else { continue };
            let Some(from) = BankPath(entry.path.clone()).concept_id() else { continue };
            let links = document.links().iter().any(|link| link.resolve_all(&from).contains(&target));
            if links {
                found.push(entry.path);
            }
        }
        Ok(found)
    }
}

/// Today in UTC, as `YYYY-MM-DD`.
pub fn today() -> String {
    let secs = i64::try_from(crate::status::now()).unwrap_or(0);
    let (year, month, day, ..) = agent_sync::conflict::civil_utc(secs);
    format!("{year:04}-{month:02}-{day:02}")
}

fn parse_concept(path: &BankPath, content: &str) -> Result<Document> {
    let document = Document::parse(content).map_err(|error| anyhow::anyhow!("{path}: {error}"))?;
    document.validate().map_err(|error| anyhow::anyhow!("{path}: {error}"))?;
    Ok(document)
}

fn entry(path: &BankPath, text: &str) -> Entry {
    let document = Document::parse(text).ok();
    let field = |get: fn(&Document) -> Option<String>| document.as_ref().and_then(get).unwrap_or_default();
    Entry {
        path: path.0.clone(),
        kind: field(|doc| doc.frontmatter.type_().map(|value| value.into_owned())),
        title: document
            .as_ref()
            .and_then(|doc| doc.frontmatter.title().map(|value| value.into_owned()))
            .unwrap_or_else(|| stem(path).to_owned()),
        description: field(|doc| doc.frontmatter.description().map(|value| value.into_owned())),
    }
}

fn title_and_description(path: &BankPath, document: &Document) -> (String, String) {
    let title = document.frontmatter.title().map_or_else(|| stem(path).to_owned(), |title| title.into_owned());
    let description = document.frontmatter.description().map(|value| value.into_owned()).unwrap_or_default();
    (one_line(&title), one_line(&description))
}

fn stem(path: &BankPath) -> &str {
    path.name().strip_suffix(".md").unwrap_or(path.name())
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn index_line(title: &str, name: &str, description: &str) -> String {
    if description.is_empty() { format!("* [{title}]({name})") } else { format!("* [{title}]({name}) - {description}") }
}

/// `decisions` → `Decisions`, `how-to` → `How to`.
fn group_title(dir: &str) -> String {
    let words = dir.replace(['-', '_'], " ");
    let mut chars = words.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

/// Replace the line holding `needle` with `line`, or append `line`.
fn upsert(lines: &mut Vec<String>, needle: &str, line: &str) {
    match lines.iter_mut().find(|existing| existing.contains(needle)) {
        Some(existing) => line.clone_into(existing),
        None => lines.push(line.to_owned()),
    }
}

/// Write through a temp file and a rename, so a peer never syncs half a file.
fn write_file(path: &Path, text: &str) -> Result<()> {
    staged(path, text)?.persist(path).with_context(|| format!("cannot write {}", path.display()))?;
    Ok(())
}

/// Like [`write_file`], but fails if `path` exists, even one that a peer created a moment ago.
fn create_file(path: &Path, text: &str) -> Result<()> {
    staged(path, text)?.persist_noclobber(path).with_context(|| format!("{} already exists", path.display()))?;
    Ok(())
}

fn staged(path: &Path, text: &str) -> Result<tempfile::NamedTempFile> {
    let parent = path.parent().context("a bank file has a folder")?;
    std::fs::create_dir_all(parent).with_context(|| format!("cannot make {}", parent.display()))?;
    let mut staged = tempfile::Builder::new()
        .prefix(".agent-knowledge-")
        .suffix(".tmp")
        .tempfile_in(parent)
        .with_context(|| format!("cannot write in {}", parent.display()))?;
    io::Write::write_all(&mut staged, text.as_bytes())?;
    Ok(staged)
}

fn relative(root: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    let parts: Vec<&str> = rel
        .components()
        .map(|part| match part {
            Component::Normal(name) => name.to_str(),
            _ => None,
        })
        .collect::<Option<_>>()?;
    Some(parts.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: &str = "2026-12-10";

    fn concept(title: &str, description: &str) -> String {
        format!("---\ntype: Decision\ntitle: {title}\ndescription: \"{description}\"\n---\n\n# Summary\n\nText.\n")
    }

    #[test]
    fn paths_stay_inside_the_bank_and_sync() {
        for good in ["a.md", "decisions/retry.md", "/decisions/retry.md", "a/b/c.md"] {
            assert!(BankPath::parse(good).is_ok(), "{good}");
        }
        for bad in ["", "a.txt", "../a.md", "a/../../b.md", ".hidden.md", "a/.git/b.md", "a//b.md", "a\\b.md"] {
            assert!(BankPath::parse(bad).is_err(), "{bad}");
        }
        assert!(BankPath::concept("index.md").is_err());
        assert!(BankPath::concept("decisions/log.md").is_err());
    }

    #[test]
    fn write_lists_the_concept_and_logs_it() {
        let dir = tempfile::tempdir().unwrap();
        let bank = Bank::new(dir.path());
        let written = bank.write("decisions/retry-policy.md", &concept("Retry policy", "When to retry."), DAY).unwrap();
        assert_eq!(written, Written::Created);
        let group = bank.read("decisions/index.md").unwrap();
        assert_eq!(group, "* [Retry policy](retry-policy.md) - When to retry.\n");
        let root = bank.read("index.md").unwrap();
        assert!(root.starts_with(ROOT_INDEX_FRONTMATTER), "{root}");
        assert!(root.contains("* [Decisions](decisions/)"), "{root}");
        let log = bank.read("log.md").unwrap();
        assert!(log.contains("## 2026-12-10"), "{log}");
        assert!(log.contains("**Creation**: Added [Retry policy](/decisions/retry-policy.md)."), "{log}");

        let written = bank.write("decisions/retry-policy.md", &concept("Retry policy", "Retry twice."), DAY).unwrap();
        assert_eq!(written, Written::Updated);
        assert_eq!(bank.read("decisions/index.md").unwrap(), "* [Retry policy](retry-policy.md) - Retry twice.\n");
        assert!(bank.read("index.md").unwrap().matches("](decisions/)").count() == 1);
        assert!(bank.read("log.md").unwrap().contains("**Update**"));
        let listed = bank.list().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!((listed[0].kind.as_str(), listed[0].title.as_str()), ("Decision", "Retry policy"));
    }

    #[test]
    fn write_refuses_a_concept_with_no_type() {
        let dir = tempfile::tempdir().unwrap();
        let bank = Bank::new(dir.path());
        let error = bank.write("notes/a.md", "---\ntitle: A\n---\nbody\n", DAY).unwrap_err();
        assert!(format!("{error:#}").contains("type"), "{error:#}");
        assert!(!dir.path().join("notes/a.md").exists());
    }

    #[test]
    fn write_refuses_an_ignored_path_and_a_symlink() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".agentignore"), "drafts/\n").unwrap();
        let bank = Bank::new(dir.path());
        assert!(bank.write("drafts/a.md", &concept("A", "a"), DAY).is_err());
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("link")).unwrap();
        assert!(bank.write("link/a.md", &concept("A", "a"), DAY).is_err());
        assert!(!outside.path().join("a.md").exists());
    }

    #[test]
    fn rename_moves_the_index_line_and_names_the_links() {
        let dir = tempfile::tempdir().unwrap();
        let bank = Bank::new(dir.path());
        bank.write("notes/a.md", &concept("A", "a"), DAY).unwrap();
        let linker = "---\ntype: Note\ntitle: B\n---\n\nSee [a](/notes/a.md) and [again](a.md).\n";
        bank.write("notes/b.md", linker, DAY).unwrap();
        let links = bank.rename("notes/a.md", "guides/a.md", DAY).unwrap();
        assert_eq!(links, vec!["notes/b.md".to_owned()]);
        assert!(!bank.read("notes/index.md").unwrap().contains("](a.md)"));
        assert!(bank.read("guides/index.md").unwrap().contains("* [A](a.md) - a"));
        assert!(
            bank.read("log.md")
                .unwrap()
                .contains("**Rename**: Moved A from /notes/a.md to [/guides/a.md](/guides/a.md).")
        );
        assert!(bank.rename("notes/b.md", "guides/a.md", DAY).is_err(), "the target exists");
    }

    #[test]
    fn new_names_are_portable_so_links_need_no_encoding() {
        let dir = tempfile::tempdir().unwrap();
        let bank = Bank::new(dir.path());
        for bad in ["notes/a#b.md", "notes/my notes.md", "notes/a(1).md", "my group/a.md"] {
            assert!(bank.write(bad, &concept("A", "a"), DAY).is_err(), "{bad}");
        }
    }

    #[test]
    fn an_excluded_source_is_neither_read_nor_published() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("drafts")).unwrap();
        std::fs::write(dir.path().join("drafts/private.md"), concept("P", "p")).unwrap();
        std::fs::write(dir.path().join(".agentignore"), "drafts/\n").unwrap();
        let bank = Bank::new(dir.path());
        assert!(bank.read("drafts/private.md").is_err());
        assert!(bank.delete("drafts/private.md", DAY).is_err());
        assert!(bank.rename("drafts/private.md", "notes/private.md", DAY).is_err());
        assert!(!dir.path().join("notes/private.md").exists());
    }

    #[test]
    fn a_bad_index_or_log_fails_before_any_change() {
        let dir = tempfile::tempdir().unwrap();
        let bank = Bank::new(dir.path());
        bank.write("notes/a.md", &concept("A", "a"), DAY).unwrap();
        std::fs::remove_file(dir.path().join("log.md")).unwrap();
        std::fs::create_dir(dir.path().join("log.md")).unwrap();
        assert!(bank.delete("notes/a.md", DAY).is_err());
        assert!(dir.path().join("notes/a.md").exists(), "nothing changed");
        assert!(bank.rename("notes/a.md", "notes/b.md", DAY).is_err());
        assert!(!dir.path().join("notes/b.md").exists());

        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.txt"), "secret").unwrap();
        std::fs::remove_dir(dir.path().join("log.md")).unwrap();
        std::fs::remove_file(dir.path().join("notes/index.md")).unwrap();
        std::os::unix::fs::symlink(outside.path().join("secret.txt"), dir.path().join("notes/index.md")).unwrap();
        assert!(bank.write("notes/c.md", &concept("C", "c"), DAY).is_err());
        assert!(dir.path().join("notes/index.md").is_symlink(), "the link is not replaced with its target's text");
    }

    #[test]
    fn backlinks_count_percent_encoded_links() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("notes")).unwrap();
        std::fs::write(dir.path().join("notes/my notes.md"), concept("M", "m")).unwrap();
        let bank = Bank::new(dir.path());
        bank.write("notes/b.md", "---\ntype: Note\n---\n\n[M](/notes/my%20notes.md)\n", DAY).unwrap();
        assert_eq!(bank.delete("notes/my notes.md", DAY).unwrap(), ["notes/b.md"]);
    }

    #[test]
    fn delete_unlists_and_logs() {
        let dir = tempfile::tempdir().unwrap();
        let bank = Bank::new(dir.path());
        bank.write("notes/a.md", &concept("A", "a"), DAY).unwrap();
        assert!(bank.delete("notes/a.md", DAY).unwrap().is_empty());
        assert!(!dir.path().join("notes/a.md").exists());
        assert_eq!(bank.read("notes/index.md").unwrap(), "\n");
        assert!(bank.read("log.md").unwrap().contains("**Deletion**: Removed A (/notes/a.md)."));
        assert!(bank.delete("notes/a.md", DAY).is_err());
        assert!(bank.delete("index.md", DAY).is_err());
    }

    #[test]
    fn list_skips_hidden_reserved_and_ignored_files() {
        let dir = tempfile::tempdir().unwrap();
        let bank = Bank::new(dir.path());
        bank.write("a.md", &concept("A", "a"), DAY).unwrap();
        std::fs::create_dir_all(dir.path().join(".obsidian")).unwrap();
        std::fs::write(dir.path().join(".obsidian/x.md"), "x").unwrap();
        std::fs::write(dir.path().join("photo.png"), "x").unwrap();
        let paths: Vec<String> = bank.list().unwrap().into_iter().map(|entry| entry.path).collect();
        assert_eq!(paths, vec!["a.md".to_owned()]);
    }

    #[test]
    fn today_is_an_iso_date() {
        let day = today();
        assert!(okf_core::log::is_iso_date(&day), "{day}");
    }
}
