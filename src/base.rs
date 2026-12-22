//! A resolved knowledge base, and the operations on its files: paths, read, and write.
//!
//! Everything below `mcp` and `main` takes a [`Base`]; only those two call [`crate::discover`].

use std::fs::{File, TryLockError};
use std::io::{Read as _, Write as _};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use okf_core::bundle::{NonConcept, NonConceptReason};
use okf_core::concept_id::is_portable_segment;
use okf_core::links::path_candidates_in;
use okf_core::yaml::Mapping;
use okf_core::{Actor, Concept, ConceptId, DateTime, Document, Frontmatter, Source, Value};
use sha2::{Digest, Sha256};

use crate::config::{CONFIG_FILE, Config};
use crate::flags::Flags;
use crate::{checks, index};

/// How long [`Base::lock`] waits for another holder.
const LOCK_TIMEOUT: Duration = Duration::from_secs(10);
/// The pause between two tries of [`Base::lock`].
const LOCK_RETRY: Duration = Duration::from_millis(20);
/// The length of a [`revision()`], in hex characters.
const REVISION_LEN: usize = 16;
const INDEX_FILE: &str = "index.md";
/// The largest body that [`write()`] takes.
const MAX_BODY_BYTES: usize = 256 * 1024;
/// The largest `index.md` or `log.md` that is read. They grow with the base.
const MAX_RESERVED_BYTES: usize = 8 << 20;
/// The names of the temp files of [`write_atomic`] and [`create_atomic`].
const TEMP_PREFIX: &str = ".agent-knowledge-";
const TEMP_SUFFIX: &str = ".tmp";

/// A base folder with its content folder, both absolute and with symlinks resolved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Base {
    root: PathBuf,
    content: PathBuf,
}

/// What [`Base::load`] read.
#[derive(Debug, Default)]
pub struct Loaded {
    /// The concepts, sorted by path.
    pub concepts: Vec<Concept>,
    /// The Markdown files without a frontmatter `type`.
    pub non_concepts: Vec<NonConcept>,
    /// Every Markdown file of the bundle, the skipped ones included, sorted.
    pub files: Vec<PathBuf>,
    /// The files and folders that could not be used, each with the reason: unreadable, unsafe to parse, or
    /// frontmatter that does not parse.
    pub skipped: Vec<(PathBuf, String)>,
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
    /// Why [`Base::load`] skips the file; then `flags` say nothing about it.
    pub skipped: Option<String>,
}

impl Read {
    /// The flags, or that they are unknown and why: a skipped file must not pass for a current note.
    pub fn flags_line(&self) -> String {
        match &self.skipped {
            Some(reason) => format!("unknown, this file is skipped by search: {reason}"),
            None => self.flags.to_string(),
        }
    }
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

    /// Read the concepts of this base; nothing when the content folder is missing. `search`, `index`, and
    /// `lint` all read concepts through it, so they agree on what a concept is. One bad file never fails the
    /// load: it goes to [`Loaded::skipped`].
    pub fn load(&self) -> Result<Loaded> {
        let mut loaded = Loaded::default();
        match std::fs::symlink_metadata(&self.content) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(loaded),
            Ok(metadata) if !metadata.is_dir() => bail!("{} is not a folder", self.content.display()),
            _ => {}
        }
        walk(&self.content, &self.content, &mut loaded);
        loaded.files.sort();
        for path in loaded.files.clone() {
            self.load_file(path, &mut loaded);
        }
        loaded.skipped.sort();
        Ok(loaded)
    }

    /// Sort one file into `loaded`, as okf-core's loader does, but only after [`read_checked`].
    fn load_file(&self, path: PathBuf, loaded: &mut Loaded) {
        let text = match read_checked(&path) {
            Ok(text) => text,
            Err(reason) => return loaded.skipped.push((path, reason)),
        };
        if path.file_name().is_some_and(|name| name == INDEX_FILE || name == "log.md") {
            return;
        }
        let document = match Document::parse(&text) {
            Ok(document) => document,
            Err(error) => return loaded.skipped.push((path, format!("frontmatter does not parse: {error}"))),
        };
        let reason = if !Document::has_frontmatter_block(&text) {
            Some(NonConceptReason::NoFrontmatter)
        } else if !document.is_concept() {
            Some(NonConceptReason::NoType)
        } else {
            None
        };
        if let Some(reason) = reason {
            return loaded.non_concepts.push(NonConcept { path, reason });
        }
        match ConceptId::from_path(&self.content, &path) {
            Ok(id) => loaded.concepts.push(Concept { id, path, document }),
            Err(error) => loaded.skipped.push((path, error.to_string())),
        }
    }

    /// Take the advisory lock of this base, on the base folder itself: a config replaced by rename cannot give
    /// two locks. Fails after 10 seconds. `write`, `init`, and `lint --fix` take it themselves, once each. It
    /// is not re-entrant: a holder that asks again waits and fails.
    pub fn lock(&self) -> Result<Lock> {
        self.lock_within(LOCK_TIMEOUT)
    }

    fn lock_within(&self, timeout: Duration) -> Result<Lock> {
        let root = self.root.display();
        let file = File::open(&self.root).with_context(|| format!("cannot open {root}"))?;
        let started = Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => {
                    sweep(&self.content);
                    return Ok(Lock(file));
                }
                Err(TryLockError::WouldBlock) if started.elapsed() < timeout => std::thread::sleep(LOCK_RETRY),
                Err(TryLockError::WouldBlock) => {
                    bail!("timed out after {timeout:?} waiting for another writer of {root}")
                }
                Err(TryLockError::Error(error)) => {
                    return Err(error).with_context(|| format!("cannot lock {root}"));
                }
            }
        }
    }

    /// The file of `path`, a bundle path or an absolute path. Fails unless it is inside the content folder
    /// after symlinks resolve. The file may be missing.
    ///
    /// An absolute path that is not inside the content folder is read as a bundle path, as in OKF, only when
    /// that file exists.
    pub fn resolve(&self, path: &str) -> Result<PathBuf> {
        let given = Path::new(path);
        if !given.is_absolute() {
            return self.inside(&self.content.join(given));
        }
        self.inside(given).or_else(|error| {
            let rooted = self.inside(&self.content.join(path.trim_start_matches('/')));
            rooted.ok().filter(|file| file.is_file()).ok_or(error)
        })
    }

    /// `path`, which is absolute, with its symlinks resolved as far as it exists, if that is inside the content
    /// folder.
    fn inside(&self, path: &Path) -> Result<PathBuf> {
        let resolved = resolve_existing(path)?;
        if resolved == self.content || !resolved.starts_with(&self.content) {
            bail!("{} is not inside the content folder {}", path.display(), self.content.display());
        }
        Ok(resolved)
    }
}

/// The text of a file that is safe to give to okf-core, or why it is not.
pub(crate) fn read_checked(path: &Path) -> Result<String, String> {
    let reserved = path.file_name().is_some_and(|name| name == INDEX_FILE || name == "log.md");
    let cap = if reserved { MAX_RESERVED_BYTES } else { checks::MAX_FILE_BYTES };
    let cannot = |error: std::io::Error| format!("cannot read: {error}");
    let mut bytes = Vec::new();
    let file = File::open(path).map_err(cannot)?;
    // One byte more than the cap, so a larger file is seen as such without reading all of it.
    file.take(cap as u64 + 1).read_to_end(&mut bytes).map_err(cannot)?;
    if bytes.len() > cap {
        return Err(format!("larger than {} KiB", cap / 1024));
    }
    let text = String::from_utf8(bytes).map_err(|_| "not UTF-8".to_owned())?;
    match checks::unsafe_content(&text) {
        Some(reason) => Err(reason.to_owned()),
        None => Ok(text),
    }
}

/// Collect the Markdown files of the bundle below `folder`, by the rules of okf-core: no dot names, no
/// symlinked folders, and a symlinked file only when it stays inside `root`.
fn walk(folder: &Path, root: &Path, loaded: &mut Loaded) {
    let entries = std::fs::read_dir(folder).and_then(|entries| entries.collect::<std::io::Result<Vec<_>>>());
    let entries = match entries {
        Ok(entries) => entries,
        Err(error) => return loaded.skipped.push((folder.to_path_buf(), format!("cannot read: {error}"))),
    };
    for entry in entries {
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let path = entry.path();
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() {
            walk(&path, root, loaded);
        } else if path.extension().is_some_and(|extension| extension == "md")
            && (kind.is_file()
                || kind.is_symlink()
                    && path.canonicalize().is_ok_and(|target| target.is_file() && target.starts_with(root)))
        {
            loaded.files.push(path);
        }
    }
}

/// Canonicalize the deepest existing ancestor of `path`, then add the missing names. A `..` is refused, and so
/// is a symlink with no target: a write through it would leave the folder that the caller checks.
fn resolve_existing(path: &Path) -> Result<PathBuf> {
    let mut resolved = PathBuf::new();
    let mut missing = false;
    for part in path.components() {
        if part == Component::ParentDir {
            bail!("the path {} must have no `..`", path.display());
        }
        resolved.push(part);
        if missing {
            continue;
        }
        match std::fs::symlink_metadata(&resolved) {
            Ok(_) => {
                resolved = resolved.canonicalize().with_context(|| format!("cannot open {}", resolved.display()))?;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => missing = true,
            Err(error) => return Err(error).with_context(|| format!("cannot open {}", resolved.display())),
        }
    }
    Ok(resolved)
}

/// Remove the temp files that a killed write left below `folder`. Only the holder of the lock may call it:
/// every write to the content folder holds it, so no such file is in use. A failure leaves the file.
fn sweep(folder: &Path) {
    let Ok(entries) = std::fs::read_dir(folder) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() && !name.starts_with('.') {
            sweep(&entry.path());
        } else if kind.is_file() && is_temp_name(&name) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Whether `name` is one that [`staged`] makes: the prefix, 6 random characters, the suffix.
fn is_temp_name(name: &str) -> bool {
    let random = name.strip_prefix(TEMP_PREFIX).and_then(|rest| rest.strip_suffix(TEMP_SUFFIX));
    random.is_some_and(|random| random.len() == 6 && random.bytes().all(|byte| byte.is_ascii_alphanumeric()))
}

/// The base that `wanted` names in `bases`, or the first (nearest) one.
pub fn select<'a>(bases: &'a [Base], wanted: Option<&Path>) -> Result<&'a Base> {
    let Some(wanted) = wanted else {
        return bases.first().context("no knowledge base: pass the dir of the worktree, or run init");
    };
    let canonical = wanted.canonicalize().with_context(|| format!("cannot open {}", wanted.display()))?;
    bases.iter().find(|base| base.root == canonical).with_context(|| {
        let known: Vec<_> = bases.iter().map(|base| base.root.display().to_string()).collect();
        format!("{} is not one of the bases found: [{}]", wanted.display(), known.join(", "))
    })
}

/// Read one file. `path` is absolute or a bundle path (the first base that has it wins); without one, the
/// index of the selected base. `base` narrows to one of `bases`, which are ordered nearest first.
pub fn read(bases: &[Base], path: Option<&str>, base: Option<&Path>, now: DateTime) -> Result<Read> {
    let selected = select(bases, base)?;
    let candidates = if base.is_some() { std::slice::from_ref(selected) } else { bases };
    let (base, file) = match path {
        None => (selected, selected.resolve(INDEX_FILE)?),
        Some(path) => find(candidates, path)?,
    };
    let text = read_text(&file)?;
    let mut loaded = Loaded::default();
    if file.extension().is_some_and(|extension| extension == "md") {
        base.load_file(file.clone(), &mut loaded);
    }
    let skipped = loaded.skipped.pop().map(|(_, reason)| reason);
    let safe = skipped.is_none() && checks::unsafe_to_parse(&text).is_none();
    let document = safe.then(|| Document::parse(&text).ok()).flatten();
    let flags = document.map_or_else(Flags::default, |doc| Flags::of(&doc.frontmatter, now));
    Ok(Read { base: base.root.clone(), path: file, revision: revision(&text), text, flags, skipped })
}

/// The first base with a file at `path`: as a file system path first, then as a bundle path.
fn find<'a>(bases: &'a [Base], path: &str) -> Result<(&'a Base, PathBuf)> {
    let given = Path::new(path);
    let absolute = bases.iter().filter(|_| given.is_absolute()).map(|base| (base, base.inside(given)));
    let bundle = bases.iter().map(|base| (base, base.inside(&base.content.join(path.trim_start_matches('/')))));
    let mut refused = None;
    for (base, resolved) in absolute.chain(bundle) {
        match resolved {
            Ok(file) if file.is_file() => return Ok((base, file)),
            Ok(_) => {}
            Err(error) => {
                refused.get_or_insert(error);
            }
        }
    }
    match refused {
        Some(error) => Err(error),
        None => bail!("no file {path} in a knowledge base"),
    }
}

fn read_text(file: &Path) -> Result<String> {
    std::fs::read_to_string(file).with_context(|| format!("cannot read {}", file.display()))
}

/// Create or update one concept, then update the indexes with [`crate::index::update`]. It takes
/// [`Base::lock`] itself, once; the caller must not hold it.
pub fn write(base: &Base, request: &WriteRequest) -> Result<Written> {
    let absolute = Path::new(&request.path).is_absolute();
    let relative = if absolute { bundle_path(base, &request.path)? } else { request.path.clone() };
    let relative = concept_path(&relative)?;
    check_fields(request)?;
    check_secrets(request)?;
    let lock = base.lock()?;

    let logical = base.content.join(relative);
    let path = base.inside(&logical)?;
    if path != logical {
        bail!(
            "{relative} resolves to {}, through a symlink or a different letter case; write that path",
            path.display()
        );
    }
    let existing = match std::fs::symlink_metadata(&path) {
        Ok(_) => Some(
            read_checked(&path)
                .map_err(|reason| anyhow::anyhow!("cannot update {relative}: {reason}; fix the file by hand"))?,
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error).with_context(|| format!("cannot open {}", path.display())),
    };
    let text = match (&request.revision, &existing) {
        (None, Some(_)) => bail!("{relative} exists: read it, then pass its revision to update it"),
        (Some(_), None) if absolute => bail!("{} does not exist", path.display()),
        (Some(_), None) => bail!("{relative} does not exist: omit the revision to create it"),
        (Some(wanted), Some(old)) if *wanted != revision(old) => {
            bail!("{relative} changed since that revision: read it again")
        }
        (_, old) => concept_text(request, old.as_deref()).with_context(|| format!("cannot write {relative}"))?,
    };
    if request.superseded_by.is_some() {
        check_replacement(base, &path, request)?;
    }

    if let Some(reason) = checks::unsafe_to_parse(&text) {
        bail!("refused: the note would not load again: {reason}");
    }

    match &existing {
        None => create_atomic(&path, &text)?,
        Some(old) if *old != text => write_atomic(&path, &text)?,
        Some(_) => {}
    }
    let mut warnings = Vec::new();
    match index::update_reporting(base, &lock) {
        Ok((_, skipped)) => {
            let folder = path.parent().unwrap_or(&base.content);
            for (file, reason) in skipped.iter().filter(|(file, _)| file.parent() == Some(folder)) {
                warnings
                    .push(format!("the index of this folder was not updated, because of {}: {reason}", file.display()));
            }
        }
        Err(error) => warnings.push(format!("the concept is written, but the indexes are not up to date: {error:#}")),
    }
    if checks::git_ignored(&base.root, &path) {
        warnings.push(format!("git ignores {}: it will not be committed", path.display()));
    }
    Ok(Written { revision: revision(&text), created: existing.is_none(), path, warnings })
}

/// The bundle path of an absolute `path`, which must be inside the content folder. An absolute path is what
/// `search` and `read` return, so it is never read as a bundle path: that would make a new note from a typo.
fn bundle_path(base: &Base, path: &str) -> Result<String> {
    let given = Path::new(path);
    // Keep the given spelling below the content folder, so `write` still sees a symlink there.
    let file = if given.starts_with(&base.content) { given.to_path_buf() } else { base.inside(given)? };
    let relative = file.strip_prefix(&base.content).ok().and_then(Path::to_str);
    let relative = relative.with_context(|| format!("{path} is not inside {}", base.content.display()))?;
    Ok(relative.to_owned())
}

/// A bundle path of a concept that `write` may make.
fn concept_path(relative: &str) -> Result<&str> {
    let path = relative;
    let segments: Vec<_> = relative.split('/').collect();
    if !segments.iter().all(|segment| is_portable_segment(segment) && !segment.starts_with('.')) {
        bail!("bad path {path}: each part needs ASCII letters, digits, `_`, `-`, or `.`, and no leading `.`");
    }
    let name = segments.last().copied().unwrap_or_default();
    if !name.ends_with(".md") {
        bail!("bad path {path}: a concept ends in .md");
    }
    if name.eq_ignore_ascii_case(INDEX_FILE) || name.eq_ignore_ascii_case("log.md") {
        bail!("bad path {path}: index.md and log.md are reserved");
    }
    Ok(relative)
}

fn check_fields(request: &WriteRequest) -> Result<()> {
    for (name, value) in [("type", &request.type_), ("title", &request.title), ("description", &request.description)] {
        if value.trim().is_empty() {
            bail!("{name} must not be empty");
        }
    }
    check_body(&request.body)?;
    if !Actor::parse(request.by.as_str()).is_conventional() {
        bail!("by must be an actor, `<producer>/<version>` or `<scheme>:<id>`, not {:?}", request.by);
    }
    if let Some(status) = &request.status
        && !["draft", "stable", "deprecated"].contains(&status.as_str())
    {
        bail!("status must be draft, stable, or deprecated, not {status:?}");
    }
    Ok(())
}

fn check_body(body: &str) -> Result<()> {
    if body.len() > MAX_BODY_BYTES {
        bail!("the body is larger than 256 KiB: split the note");
    }
    if body.contains('\0') {
        bail!("the body must not hold NUL bytes");
    }
    // `read` returns the frontmatter and the body as one text, so a caller can send both back.
    if opens_with_frontmatter(body) {
        bail!("the body starts with a frontmatter block: body is without frontmatter");
    }
    Ok(())
}

/// Whether `body` opens with two `---` lines around a YAML mapping. A thematic break with text below it is not.
fn opens_with_frontmatter(body: &str) -> bool {
    let delimiter = |line: &str| line.trim_end() == "---";
    let mut lines = body.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}').lines();
    if !lines.next().is_some_and(delimiter) {
        return false;
    }
    let mut block = String::new();
    for line in lines {
        if delimiter(line) {
            // A block that is unsafe to parse counts as frontmatter.
            return checks::unsafe_content(&format!("---\n{block}---\n")).is_some()
                || Frontmatter::parse(&block).is_ok_and(|frontmatter| !frontmatter.is_empty());
        }
        block.push_str(line);
        block.push('\n');
    }
    false
}

/// Refuse a request that holds a secret. The message names the field, pattern, and line, never the value.
fn check_secrets(request: &WriteRequest) -> Result<()> {
    let mut fields = vec![
        ("path", request.path.clone()),
        ("type", request.type_.clone()),
        ("title", request.title.clone()),
        ("description", request.description.clone()),
        ("body", request.body.clone()),
        ("by", request.by.clone()),
        ("superseded_by", request.superseded_by.clone().unwrap_or_default()),
        ("tags", request.tags.iter().flatten().cloned().collect::<Vec<_>>().join("\n")),
    ];
    for source in request.sources.iter().flatten() {
        fields.push(("sources", source.to_yaml_value().to_yaml_string()));
    }
    for (field, value) in fields {
        if let Some(secret) = checks::find_secrets(&value).first() {
            bail!(
                "refused: {field} line {} looks like a secret ({}); remove it and write again",
                secret.line,
                secret.pattern
            );
        }
    }
    Ok(())
}

/// `superseded_by` must name a concept of this base other than the file itself.
fn check_replacement(base: &Base, path: &Path, request: &WriteRequest) -> Result<()> {
    let wanted = request.superseded_by.as_deref().unwrap_or_default();
    let folder = path.parent().and_then(|folder| folder.strip_prefix(&base.content).ok()).unwrap_or(Path::new(""));
    let folder: Vec<String> = folder.iter().map(|part| part.to_string_lossy().into_owned()).collect();
    let concepts = base.load()?.concepts;
    let found = path_candidates_in(wanted, &folder).iter().any(|candidate| {
        let target = base.content.join(candidate);
        target != path && concepts.iter().any(|concept| concept.path == target)
    });
    if !found {
        bail!("superseded_by {wanted:?} is not another concept of this base");
    }
    Ok(())
}

/// The text of the concept after `request`, from the text that the file has.
fn concept_text(request: &WriteRequest, old: Option<&str>) -> Result<String> {
    let mut document = match old {
        Some(old) => Document::parse(old).context("the file does not parse; fix it by hand")?,
        None => Document::default(),
    };
    let frontmatter = &mut document.frontmatter;
    let title_changed = frontmatter.title().as_deref() != Some(&request.title);
    let description_changed = frontmatter.description().as_deref() != Some(&request.description);
    let body = request.body.replace("\r\n", "\n");
    let body_changed = old.is_none() || document.body.trim_matches('\n') != body.trim_matches('\n');

    // A key is set only when its value differs, so the others keep their text.
    if frontmatter.type_().as_deref() != Some(&request.type_) {
        frontmatter.set("type", request.type_.as_str().into());
    }
    if title_changed {
        frontmatter.set("title", request.title.as_str().into());
    }
    if description_changed {
        frontmatter.set("description", request.description.as_str().into());
    }
    if let Some(tags) = &request.tags
        && frontmatter.tags() != *tags
    {
        frontmatter.set("tags", tags.clone().into_iter().map(Value::from).collect::<Vec<_>>().into());
    }
    let status = request.status.as_deref().or(old.is_none().then_some("draft"));
    if let Some(status) = status
        && frontmatter.get("status").and_then(Value::as_str) != Some(status)
    {
        frontmatter.set("status", status.into());
    }
    if let Some(by) = &request.superseded_by {
        if !frontmatter.status().is_deprecated() {
            bail!("superseded_by needs status deprecated");
        }
        if frontmatter.superseded_by().as_deref() != Some(by) {
            frontmatter.set("superseded_by", by.as_str().into());
        }
    }
    if old.is_none() || title_changed || description_changed || body_changed {
        let mut generated = frontmatter.get("generated").and_then(Value::as_mapping).cloned().unwrap_or_default();
        generated.insert("by", request.by.as_str().into());
        generated.insert("at", timestamp(request.now).into());
        frontmatter.set("generated", generated.into());
    }
    if let Some(sources) = &request.sources
        && frontmatter.sources() != *sources
    {
        let merged = merge_sources(frontmatter.get("sources"), sources);
        frontmatter.set("sources", merged);
    }
    if body_changed {
        document.body = body;
    }

    let text = document.serialize();
    // `parse` drops a byte order mark.
    let mark = if old.is_some_and(|old| old.starts_with('\u{feff}')) { "\u{feff}" } else { "" };
    Ok(format!("{mark}{text}"))
}

/// The new `sources`, each with the keys of the old entry of the same `id` or `resource` that [`Source`] does
/// not know (OKF 4.1: a producer keeps them).
fn merge_sources(old: Option<&Value>, new: &[Source]) -> Value {
    const KNOWN: [&str; 7] = ["id", "resource", "title", "author", "usage_count", "last_modified", "usage_window"];
    let old = old.map(Value::as_list).unwrap_or_default();
    let entries = new.iter().map(|source| {
        let previous = old.iter().filter_map(|entry| entry.as_mapping()).find(|entry| {
            let same = |key: &str, value: &Option<String>| {
                value.is_some() && entry.get(key).and_then(Value::as_str) == value.as_deref()
            };
            if source.id.is_some() { same("id", &source.id) } else { same("resource", &source.resource) }
        });
        let mut merged: Mapping = source.to_yaml_value().as_mapping().cloned().unwrap_or_default();
        for (key, value) in previous.into_iter().flat_map(Mapping::iter) {
            if let Some(key) = key.as_str()
                && !KNOWN.contains(&key)
            {
                merged.insert(key, value.clone());
            }
        }
        Value::Mapping(merged)
    });
    entries.collect::<Vec<_>>().into()
}

/// `now` to the second.
fn timestamp(now: DateTime) -> String {
    let mut text = now.to_string();
    if let Some(dot) = text.find('.') {
        let digits = text[dot + 1..].bytes().take_while(u8::is_ascii_digit).count();
        text.replace_range(dot..=dot + digits, "");
    }
    text
}

/// The revision of a file: the first 16 hex characters of the SHA-256 of its content.
pub fn revision(text: &str) -> String {
    let hash = Sha256::digest(text.as_bytes());
    hash.iter().take(REVISION_LEN / 2).map(|byte| format!("{byte:02x}")).collect()
}

/// Write `path` through a temp file and a rename, so no reader sees half a file.
pub fn write_atomic(path: &Path, text: &str) -> Result<()> {
    let staged = staged(path, text)?;
    if let Ok(metadata) = std::fs::metadata(path) {
        std::fs::set_permissions(staged.path(), metadata.permissions())?;
    }
    sync(&staged, path)?;
    staged.persist(path).with_context(|| format!("cannot write {}", path.display()))?;
    Ok(())
}

/// Like [`write_atomic`], but fails if `path` exists.
pub fn create_atomic(path: &Path, text: &str) -> Result<()> {
    let staged = staged(path, text)?;
    sync(&staged, path)?;
    staged.persist_noclobber(path).with_context(|| format!("cannot create {}", path.display()))?;
    Ok(())
}

/// Put the staged text on disk before the rename, so a crash never leaves an empty file at `path`.
fn sync(staged: &tempfile::NamedTempFile, path: &Path) -> Result<()> {
    staged.as_file().sync_all().with_context(|| format!("cannot write {}", path.display()))
}

fn staged(path: &Path, text: &str) -> Result<tempfile::NamedTempFile> {
    let parent = path.parent().context("a file path has a folder")?;
    std::fs::create_dir_all(parent).with_context(|| format!("cannot make {}", parent.display()))?;
    let mut staged = tempfile::Builder::new()
        .prefix(TEMP_PREFIX)
        .suffix(TEMP_SUFFIX)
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
        assert!(base.load().unwrap().concepts.is_empty());
    }

    #[test]
    fn the_lock_has_one_holder() {
        let (_dir, base) = base_with("version = 1\n");
        let base = base.unwrap();
        let held = base.lock().unwrap();
        let error = base.lock_within(Duration::from_millis(50)).unwrap_err();
        assert!(error.to_string().contains("timed out"), "{error:#}");
        drop(held);
        assert!(base.lock().is_ok());
    }

    #[test]
    fn load_reads_the_concepts_of_the_content_folder() {
        let (dir, base) = base_with("version = 1\n");
        write_atomic(&dir.path().join("knowledge/a.md"), "---\ntype: Note\n---\n").unwrap();
        assert_eq!(base.unwrap().load().unwrap().concepts.len(), 1);
    }

    #[test]
    fn a_revision_is_16_hex_characters() {
        assert_eq!(revision("abc"), "ba7816bf8f01cfea");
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

    fn base() -> (tempfile::TempDir, Base) {
        let (dir, base) = base_with("version = 1\n");
        (dir, base.unwrap())
    }

    fn now(text: &str) -> DateTime {
        DateTime::parse(text).unwrap()
    }

    fn request(path: &str) -> WriteRequest {
        WriteRequest {
            path: path.to_owned(),
            type_: "Note".to_owned(),
            title: "A title".to_owned(),
            description: "One line.".to_owned(),
            body: "Body.".to_owned(),
            by: "agent/1".to_owned(),
            tags: None,
            sources: None,
            status: None,
            superseded_by: None,
            revision: None,
            now: now("2026-12-22T10:00:00.5Z"),
        }
    }

    fn update(path: &str, old: &Written) -> WriteRequest {
        WriteRequest { revision: Some(old.revision.clone()), now: now("2027-01-01T00:00:00Z"), ..request(path) }
    }

    fn text(written: &Written) -> String {
        std::fs::read_to_string(&written.path).unwrap()
    }

    fn refusal(base: &Base, request: &WriteRequest) -> String {
        format!("{:#}", write(base, request).unwrap_err())
    }

    #[test]
    fn creates_a_draft_and_its_indexes() {
        let (_dir, base) = base();
        let written = write(&base, &request("a/b.md")).unwrap();
        assert!(written.created && written.warnings.is_empty());
        assert_eq!(written.path, base.content().join("a/b.md"));
        assert_eq!(
            text(&written),
            "---\ntype: Note\ntitle: A title\ndescription: One line.\nstatus: draft\ngenerated:\n  by: agent/1\n  \
             at: \"2026-12-22T10:00:00Z\"\n---\n\nBody.\n"
        );
        assert!(index::stale(&base).unwrap().is_empty());
        assert_eq!(written.revision, revision(&text(&written)));
        assert!(refusal(&base, &request("a/b.md")).contains("exists"));
    }

    const HAND_WRITTEN: &str = "\u{feff}---\r\n# mine\r\ntype: 'Note'\r\ntitle:   A title\r\n\
        description: \"One line.\"\r\nx-owner: { team: a }\r\ngenerated: { by: human:me, at: \"2026-01-01T00:00:00Z\", x-run: 7 }\r\n\
        verified: { by: human:me, at: \"2026-02-01T00:00:00Z\" }\r\n---\r\n\r\nBody.\r\n";

    #[test]
    fn an_update_leaves_what_it_does_not_change_byte_for_byte() {
        let (_dir, base) = base();
        write_atomic(&base.content().join("a.md"), HAND_WRITTEN).unwrap();
        let old = read(std::slice::from_ref(&base), Some("a.md"), None, now("2026-12-22T00:00:00Z")).unwrap();
        let same = WriteRequest { revision: Some(old.revision), ..request("a.md") };
        let written = write(&base, &same).unwrap();
        assert_eq!(text(&written), HAND_WRITTEN);

        let tagged =
            write(&base, &WriteRequest { tags: Some(vec!["x".to_owned()]), ..update("a.md", &written) }).unwrap();
        assert_eq!(
            text(&tagged),
            HAND_WRITTEN.replace("\r\n---\r\n\r\n", "\r\ntags:\r\n  - x\r\n---\r\n\r\n"),
            "a new tag keeps the review current"
        );
    }

    #[test]
    fn generated_changes_with_body_title_or_description_only() {
        let (_dir, base) = base();
        write_atomic(&base.content().join("a.md"), HAND_WRITTEN).unwrap();
        for (index, field) in ["body", "title", "description"].into_iter().enumerate() {
            write_atomic(&base.content().join("a.md"), HAND_WRITTEN).unwrap();
            let mut change = request("a.md");
            change.revision = Some(revision(HAND_WRITTEN));
            match index {
                0 => change.body = "New.".to_owned(),
                1 => change.title = "New".to_owned(),
                _ => change.description = "New.".to_owned(),
            }
            let written = text(&write(&base, &change).unwrap());
            let document = Document::parse(&written).unwrap();
            let generated = document.frontmatter.generated().unwrap();
            assert_eq!(generated.by.unwrap().as_str(), "agent/1", "{field}");
            assert_eq!(generated.at.unwrap().raw, "2026-12-22T10:00:00Z", "{field}");
            assert!(written.contains("x-run"), "{field}: unknown keys stay");
            assert!(written.contains("x-owner: { team: a }"), "{field}");
        }
    }

    #[test]
    fn new_sources_keep_the_unknown_keys_of_old_ones() {
        let (_dir, base) = base();
        let old = "---\ntype: Note\nsources:\n- id: a\n  resource: https://a\n  x-note: keep\n---\n";
        write_atomic(&base.content().join("a.md"), old).unwrap();
        let source = Source { id: Some("a".to_owned()), resource: Some("https://b".to_owned()), ..Source::default() };
        let change = WriteRequest { sources: Some(vec![source]), revision: Some(revision(old)), ..request("a.md") };
        let written = text(&write(&base, &change).unwrap());
        assert!(written.contains("https://b") && written.contains("x-note: keep"), "{written}");
    }

    #[test]
    fn refuses_stale_revisions_and_missing_files() {
        let (_dir, base) = base();
        let written = write(&base, &request("a.md")).unwrap();
        write_atomic(&written.path, "edited by hand\n").unwrap();
        assert!(refusal(&base, &update("a.md", &written)).contains("changed since"));
        assert!(refusal(&base, &update("b.md", &written)).contains("does not exist"));
        assert_eq!(text(&written), "edited by hand\n");
    }

    #[test]
    fn refuses_bad_paths_and_fields() {
        let (_dir, base) = base();
        for path in [
            "",
            "a",
            "a.txt",
            "../a.md",
            "a/../../b.md",
            "a//b.md",
            ".a.md",
            ".git/a.md",
            "a b.md",
            "index.md",
            "x/Index.md",
            "log.md",
            "a/.md",
        ] {
            assert!(write(&base, &request(path)).is_err(), "{path:?}");
        }
        for bad in [
            WriteRequest { type_: " ".to_owned(), ..request("a.md") },
            WriteRequest { by: "somebody".to_owned(), ..request("a.md") },
            WriteRequest { status: Some("done".to_owned()), ..request("a.md") },
        ] {
            assert!(write(&base, &bad).is_err());
        }
        assert!(!base.content().join("a.md").exists());
    }

    #[test]
    fn a_secret_refusal_never_prints_the_secret() {
        let (_dir, base) = base();
        let secret = format!("AKIA{}", "ABCDEFGH12345678");
        let message = refusal(&base, &WriteRequest { body: format!("one\n{secret}"), ..request("a.md") });
        assert!(message.contains("body line 2") && message.contains("AWS access key id"), "{message}");
        assert!(!message.contains(&secret));
        let message = refusal(&base, &WriteRequest { tags: Some(vec![secret.clone()]), ..request("a.md") });
        assert!(message.contains("tags") && !message.contains(&secret), "{message}");
    }

    #[test]
    fn superseded_by_names_another_concept() {
        let (_dir, base) = base();
        let old = write(&base, &request("x/old.md")).unwrap();
        write(&base, &request("new.md")).unwrap();
        let deprecate = |by: &str| WriteRequest {
            status: Some("deprecated".to_owned()),
            superseded_by: Some(by.to_owned()),
            ..update("x/old.md", &old)
        };
        for bad in ["/none.md", "new.md", "/x/old.md", "/index.md", "../../outside.md", "https://a/b.md"] {
            assert!(write(&base, &deprecate(bad)).is_err(), "{bad}");
        }
        let not_deprecated = WriteRequest { status: None, ..deprecate("/new.md") };
        assert!(refusal(&base, &not_deprecated).contains("deprecated"));
        assert!(write(&base, &deprecate("../new.md")).is_ok());
    }

    #[test]
    fn nothing_escapes_through_a_symlink() {
        let (dir, base) = base();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("a.md"), "outside").unwrap();
        write(&base, &request("in.md")).unwrap();
        std::os::unix::fs::symlink(outside.path(), base.content().join("out")).unwrap();
        std::os::unix::fs::symlink(outside.path().join("none"), base.content().join("dangling")).unwrap();
        std::os::unix::fs::symlink(base.content().join("in.md"), base.content().join("alias.md")).unwrap();
        std::fs::write(dir.path().join("root.md"), "not content").unwrap();

        for path in ["out/a.md", "out/new.md", "dangling/a.md", "alias.md"] {
            assert!(write(&base, &request(path)).is_err(), "{path}");
        }
        let bases = std::slice::from_ref(&base);
        let at = now("2026-12-22T00:00:00Z");
        let absolute = outside.path().join("a.md").display().to_string();
        for path in ["out/a.md", "../root.md", "/etc/hosts", absolute.as_str()] {
            assert!(read(bases, Some(path), None, at).is_err(), "{path}");
        }
        assert!(base.resolve("out/none.md").is_err());
        assert!(base.resolve("new/../../x.md").is_err());
        assert_eq!(base.resolve("new/x.md").unwrap(), base.content().join("new/x.md"));
        assert_eq!(std::fs::read_to_string(outside.path().join("a.md")).unwrap(), "outside");
    }

    #[test]
    fn reads_from_the_nearest_base_that_has_the_file() {
        let (near_dir, near) = base();
        let (far_dir, far) = base();
        write(&near, &request("both.md")).unwrap();
        write(&far, &request("both.md")).unwrap();
        write(&far, &request("far.md")).unwrap();
        let bases = [near.clone(), far.clone()];
        let at = now("2026-12-22T00:00:00Z");
        let from = |path, wanted: Option<&Path>| read(&bases, path, wanted, at).map(|read| read.base);
        assert_eq!(from(Some("both.md"), None).unwrap(), near.root());
        assert_eq!(from(Some("/far.md"), None).unwrap(), far.root());
        assert_eq!(from(Some("both.md"), Some(far_dir.path())).unwrap(), far.root());
        let absolute = far.content().join("both.md").display().to_string();
        assert_eq!(from(Some(&absolute), None).unwrap(), far.root());
        assert!(from(Some("far.md"), Some(near_dir.path())).is_err());
        let index = read(&bases, None, None, at).unwrap();
        assert_eq!(index.path, near.content().join("index.md"));
        assert!(read(&bases, Some("both.md"), None, at).unwrap().flags.draft);
        let other = tempfile::tempdir().unwrap();
        assert!(select(&bases, Some(other.path())).is_err());
        assert!(select(&[], None).is_err());
    }

    #[test]
    fn warns_when_git_ignores_the_concept() {
        let (dir, base) = base();
        let git = std::process::Command::new("git").arg("-C").arg(dir.path()).args(["init", "-q"]).status();
        assert!(git.unwrap().success());
        std::fs::write(dir.path().join(".gitignore"), "knowledge/private/\n").unwrap();
        let written = write(&base, &request("private/a.md")).unwrap();
        assert!(written.warnings[0].contains("git ignores"), "{:?}", written.warnings);
    }

    #[test]
    fn concurrent_writers_do_not_lose_work() {
        let (_dir, base) = base();
        let race = |requests: Vec<WriteRequest>| {
            std::thread::scope(|scope| {
                let writers: Vec<_> = requests.iter().map(|request| scope.spawn(|| write(&base, request))).collect();
                writers.into_iter().filter_map(|writer| writer.join().unwrap().ok()).collect::<Vec<_>>()
            })
        };
        let created = race(vec![request("same.md"); 8]);
        assert_eq!(created.len(), 1, "one create wins");

        let updates = (0..8).map(|n| WriteRequest { body: format!("{n}"), ..update("same.md", &created[0]) });
        let updated = race(updates.collect());
        assert_eq!(updated.len(), 1, "one update wins");
        assert_eq!(revision(&text(&updated[0])), updated[0].revision);

        assert_eq!(race((0..8).map(|n| request(&format!("c{n}.md"))).collect()).len(), 8);
        assert!(index::stale(&base).unwrap().is_empty(), "the index lists every concept");
    }

    #[test]
    fn one_bad_file_never_fails_the_load() {
        use std::os::unix::fs::PermissionsExt as _;
        let (_dir, base) = base();
        let put = |name: &str, text: &str| write_atomic(&base.content().join(name), text).unwrap();
        put("good.md", "---\ntype: Note\n---\n");
        put("flow.md", &format!("---\ntype: Note\nx-a: {}\n---\n", "[".repeat(20_000)));
        put("dash.md", &format!("---\ntype: Note\nx-a: {}1\n---\n", "- ".repeat(20_000)));
        let indented: String = (0..2000).map(|n| format!("{}k:\n", " ".repeat(n))).collect();
        put("indent.md", &format!("---\ntype: Note\n{indented}---\n"));
        put("brackets.md", &format!("---\ntype: Note\n---\n{}]\n", "[".repeat(300_000)));
        put("huge.md", &"x".repeat(checks::MAX_FILE_BYTES + 1));
        put("broken.md", "---\ntype: [\n---\n");
        put("sub/index.md", &format!("---\nx: {}\n---\n", "[".repeat(20_000)));
        put("locked.md", "---\ntype: Note\n---\n");
        put("shut/a.md", "---\ntype: Note\n---\n");
        let mode = |name: &str, mode| {
            std::fs::set_permissions(base.content().join(name), std::fs::Permissions::from_mode(mode)).unwrap();
        };
        mode("locked.md", 0o000);
        mode("shut", 0o000);
        // On a thread with the stack of a server worker.
        let loaded = std::thread::scope(|scope| {
            let thread = std::thread::Builder::new().stack_size(2 << 20);
            thread.spawn_scoped(scope, || base.load()).unwrap().join().unwrap()
        });
        mode("shut", 0o755);
        let loaded = loaded.unwrap();
        assert_eq!(loaded.concepts.len(), 1);
        let skipped: Vec<_> = loaded
            .skipped
            .iter()
            .map(|(path, _)| path.strip_prefix(base.content()).unwrap().to_str().unwrap())
            .collect();
        assert_eq!(
            skipped,
            [
                "brackets.md",
                "broken.md",
                "dash.md",
                "flow.md",
                "huge.md",
                "indent.md",
                "locked.md",
                "shut",
                "sub/index.md"
            ]
        );
    }

    #[test]
    fn an_unsafe_file_is_not_parsed_by_write_or_read() {
        let (_dir, base) = base();
        let text = format!("---\ntype: Note\nx-a: {}\n---\n", "[".repeat(20_000));
        write_atomic(&base.content().join("a.md"), &text).unwrap();
        let change = WriteRequest { revision: Some(revision(&text)), ..request("a.md") };
        let message = refusal(&base, &change);
        assert!(message.contains("nests too deep") && message.contains("by hand"), "{message}");
        let bases = std::slice::from_ref(&base);
        assert!(read(bases, Some("a.md"), None, now("2026-12-22T00:00:00Z")).is_ok());
        assert!(write(&base, &request("b.md")).is_ok(), "one bad file does not stop other writes");
    }

    #[test]
    fn an_absolute_path_is_the_file_it_names_or_nothing() {
        let (dir, base) = base();
        let old = write(&base, &request("ok.md")).unwrap();
        let absolute = old.path.display().to_string();
        let updated = write(&base, &WriteRequest { body: "New.".to_owned(), ..update(&absolute, &old) }).unwrap();
        assert_eq!((updated.path, updated.created), (old.path.clone(), false));
        // The same file through a path that is not canonical.
        let given = dir.path().join("knowledge/ok.md").display().to_string();
        assert!(refusal(&base, &request(&given)).contains("exists"));

        let outside = tempfile::tempdir().unwrap();
        let away = outside.path().join("x.md").display().to_string();
        for path in [away.as_str(), "/x.md", "/a/b.md", &base.root().join("x.md").display().to_string()] {
            for request in [request(path), update(path, &old)] {
                let message = refusal(&base, &request);
                assert!(!message.contains("omit"), "{message}");
            }
        }
        let missing = base.content().join("none.md").display().to_string();
        let message = refusal(&base, &update(&missing, &old));
        assert!(message.contains("does not exist") && !message.contains("omit"), "{message}");
        assert_eq!(base.load().unwrap().concepts.len(), 1, "nothing else was made");
        assert!(!base.content().join("x.md").exists() && !base.content().join("private").exists());
    }

    #[test]
    fn refuses_bodies_that_would_not_load_or_are_not_bodies() {
        let (_dir, base) = base();
        for (body, reason) in [
            ("x".repeat(MAX_BODY_BYTES + 1), "larger than 256 KiB"),
            ("a\0b".to_owned(), "NUL"),
            ("---\ntype: Injected\n---\nbody".to_owned(), "without frontmatter"),
            ("\n\u{feff}---\r\ntype: Injected\r\n---\r\n".to_owned(), "without frontmatter"),
            (format!("{}]", "[".repeat(300_000)), "larger than 256 KiB"),
            (format!("{}]", "[".repeat(30_000)), "too many `[`"),
            (format!("---\nx: {}\n---\n", "[".repeat(20_000)), "without frontmatter"),
        ] {
            let message = refusal(&base, &WriteRequest { body, ..request("a.md") });
            assert!(message.contains(reason), "{reason}: {message}");
        }
        assert!(!base.content().join("a.md").exists());
        for (index, body) in [
            "---\nA thematic break.",
            "---\nText between two rules.\n\n---\nMore.",
            "---\n\n## A heading\n\n---\n",
            "---\n---\n",
        ]
        .into_iter()
        .enumerate()
        {
            let rule = WriteRequest { body: body.to_owned(), ..request(&format!("rule{index}.md")) };
            assert!(write(&base, &rule).is_ok(), "{body:?}");
        }
    }

    /// The worst bodies that are accepted must not hold the lock for long, in a debug build too.
    #[test]
    fn the_largest_accepted_bracket_bodies_are_fast() {
        let (_dir, base) = base();
        let bodies = [
            "[".repeat(14_100),
            "[a](".repeat(3500),
            "[^".repeat(5000),
            format!("{}\n", "[".repeat(100)).repeat(1900),
            "[a](a.md)\n".repeat(20_000),
            format!("# h\n{}", "[a](b0.md#h)\n".repeat(1000)),
        ];
        let started = Instant::now();
        for (index, body) in bodies.into_iter().enumerate() {
            write(&base, &WriteRequest { body, ..request(&format!("b{index}.md")) }).unwrap();
        }
        crate::lint::lint(&base, false, now("2026-12-22T00:00:00Z")).unwrap();
        assert!(started.elapsed() < Duration::from_secs(30), "{:?}", started.elapsed());
        println!("bracket bodies: {:?}", started.elapsed());
    }

    #[test]
    fn the_lock_sweeps_the_temp_files_of_killed_writes() {
        let (_dir, base) = base();
        write(&base, &request("sub/a.md")).unwrap();
        let left = staged(&base.content().join("sub/a.md"), "half").unwrap().keep().unwrap().1;
        let others = ["sub/.agent-knowledge-notes.tmp", "sub/.other.tmp", "sub/agent-knowledge-abc123.tmp"];
        for other in others {
            std::fs::write(base.content().join(other), "mine").unwrap();
        }
        drop(base.lock().unwrap());
        assert!(!left.exists(), "{}", left.display());
        assert!(others.iter().all(|other| base.content().join(other).exists()));
    }

    #[test]
    fn read_says_why_a_file_is_skipped() {
        let (_dir, base) = base();
        let put = |name: &str, text: &str| write_atomic(&base.content().join(name), text).unwrap();
        put("good.md", "---\ntype: Note\n---\n");
        put("broken.md", "---\ntype: [\n---\n");
        put("huge.md", &format!("---\ntype: Note\n---\n{}", "x".repeat(checks::MAX_FILE_BYTES)));
        let line = |name| {
            let bases = std::slice::from_ref(&base);
            read(bases, Some(name), None, now("2026-12-22T00:00:00Z")).unwrap().flags_line()
        };
        assert_eq!(line("good.md"), "unverified");
        for (name, reason) in [("broken.md", "does not parse"), ("huge.md", "larger than 512 KiB")] {
            let line = line(name);
            assert!(line.starts_with("unknown") && line.contains(reason), "{line}");
        }
    }
}
