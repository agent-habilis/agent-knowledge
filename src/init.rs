//! `init`: create what a base needs and is missing. Safe to run again.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::agents_md::{self, Update};
use crate::base::{Base, Lock, create_atomic};
use crate::config::{CONFIG_FILE, Config, DEFAULT_CONTENT};
use crate::discover::{check_config, current_user};
use crate::index;

/// The input of [`init()`].
#[derive(Clone, Debug)]
pub struct Request {
    /// The folder to make a base.
    pub dir: PathBuf,
    /// The content folder, relative to `dir`. Default: [`crate::config::DEFAULT_CONTENT`].
    pub path: Option<PathBuf>,
    pub title: Option<String>,
    pub description: Option<String>,
}

/// What [`init()`] did.
#[derive(Clone, Debug)]
pub struct Outcome {
    pub base: Base,
    /// The files it created or changed.
    pub changed: Vec<PathBuf>,
    /// Things the user must do by hand.
    pub notes: Vec<String>,
}

/// Create the config, the content folder, the root `index.md`, and the `AGENTS.md` block, each only if
/// missing. It takes [`Base::lock`] itself, once; the caller must not hold it. The root `index.md` is
/// created with its frontmatter only, through [`crate::base::create_atomic`]; then
/// [`crate::index::update`] fills the body and keeps that frontmatter as raw text. `above` are the bases that
/// [`crate::discover::bases_above`] finds for `dir`: a `dir` inside the content folder of one of them is
/// refused, and so is a `dir` with a config that discovery would skip, such as one that another user owns.
/// An `AGENTS.md` that leads out of `dir` is not written: a note says what to add by hand.
pub fn init(request: &Request, above: &[Base]) -> Result<Outcome> {
    let (mut outcome, lock) = create(request, above, current_user())?;
    for index in index::update(&outcome.base, &lock)? {
        if !outcome.changed.contains(&index) {
            outcome.changed.push(index);
        }
    }
    Ok(outcome)
}

/// Everything of [`init()`] but the index bodies. Returns the lock of the base, still held.
fn create(request: &Request, above: &[Base], user: u32) -> Result<(Outcome, Lock)> {
    let dir = request.dir.canonicalize().with_context(|| format!("cannot open {}", request.dir.display()))?;
    if !dir.is_dir() {
        bail!("{} is not a folder", request.dir.display());
    }
    if let Some(outer) = above.iter().find(|base| dir.starts_with(base.content())) {
        bail!(
            "{} is inside the content folder of the base {}: a base cannot hold another base there",
            dir.display(),
            outer.root().display()
        );
    }

    let mut changed = Vec::new();
    let mut notes = Vec::new();
    let config_file = dir.join(CONFIG_FILE);
    let has_config =
        check_config(&dir, user).map_err(|reason| anyhow::anyhow!("cannot init {}: {reason}", dir.display()))?;
    if !has_config {
        let config = Config::new(request.path.clone().unwrap_or_else(|| PathBuf::from(DEFAULT_CONTENT)))?;
        check_inside(&dir, &config.path)?;
        create_missing(&config_file, &config.to_toml(), &mut changed)?;
    }
    let base = Base::open(&dir)?;
    let lock = base.lock()?;

    if let Some(path) = &request.path
        && dir.join(path).components().ne(dir.join(Config::load(&dir)?.path).components())
    {
        notes.push(format!(
            "{} already names another content folder, so the path {} was not used",
            config_file.display(),
            path.display()
        ));
    }

    std::fs::create_dir_all(base.content()).with_context(|| format!("cannot make {}", base.content().display()))?;
    let index = base.content().join("index.md");
    if !create_missing(&index, &root_index(&dir, request), &mut changed)?
        && (request.title.is_some() || request.description.is_some())
    {
        notes.push(format!("{} exists, so the title and description were not changed", index.display()));
    }

    match agents_md::update(&dir)? {
        Update::Written => changed.push(dir.join("AGENTS.md")),
        Update::Unchanged => {}
        Update::Refused(note) => notes.push(note),
    }
    notes.extend(agents_md::claude_md_note(&dir));
    Ok((Outcome { base, changed, notes }, lock))
}

/// Fail before a config is written when its content folder could not be used: a part of it that exists is
/// not a folder, or leads out of `dir` or back to it. [`Base::open`] checks the same on the finished base.
fn check_inside(dir: &Path, path: &Path) -> Result<()> {
    let mut at = dir.to_path_buf();
    for part in path.components() {
        at.push(part);
        if std::fs::symlink_metadata(&at).is_ok() {
            at = at.canonicalize().with_context(|| format!("cannot open {}", at.display()))?;
            if !at.is_dir() {
                bail!("{} is not a folder", at.display());
            }
        }
    }
    if at == dir || !at.starts_with(dir) {
        bail!("the content folder {} is not inside {}", path.display(), dir.display());
    }
    Ok(())
}

/// Create `file` with `text`. A file that is already there, from before or from another `init` that runs
/// now, counts as done. Returns whether this call created it.
fn create_missing(file: &Path, text: &str, changed: &mut Vec<PathBuf>) -> Result<bool> {
    if file.is_file() {
        return Ok(false);
    }
    match create_atomic(file, text) {
        Ok(()) => {
            changed.push(file.to_path_buf());
            Ok(true)
        }
        Err(_) if file.is_file() => Ok(false),
        Err(error) => Err(error),
    }
}

/// The root `index.md` with its frontmatter only. A JSON string is a YAML double-quoted scalar.
fn root_index(dir: &Path, request: &Request) -> String {
    let quoted = |text: &str| serde_json::Value::from(text).to_string();
    let title = request.title.clone().or_else(|| dir.file_name().map(|name| name.to_string_lossy().into_owned()));
    let mut text = "---\nokf_version: \"0.3\"\n".to_owned();
    for (key, value) in [("title", title), ("description", request.description.clone())] {
        if let Some(value) = value {
            text.push_str(&format!("{key}: {}\n", quoted(&value)));
        }
    }
    text.push_str("---\n");
    text
}

#[cfg(test)]
mod tests {
    use okf_core::Frontmatter;

    use super::*;

    fn temp() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().canonicalize().unwrap();
        (dir, path)
    }

    fn request(dir: &Path) -> Request {
        Request { dir: dir.to_path_buf(), path: None, title: None, description: None }
    }

    /// `create` without its lock, which a second call would wait for.
    fn run(request: &Request) -> Result<Outcome> {
        create(request, &[], current_user()).map(|(outcome, _lock)| outcome)
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    #[test]
    fn creates_what_is_missing_once() {
        let (_dir, top) = temp();
        let outcome = run(&request(&top)).unwrap();
        assert_eq!(outcome.changed, [top.join(CONFIG_FILE), top.join("knowledge/index.md"), top.join("AGENTS.md")]);
        assert!(outcome.notes.is_empty(), "{:?}", outcome.notes);
        assert_eq!(outcome.base.content(), top.join("knowledge"));
        let again = run(&request(&top)).unwrap();
        assert!(again.changed.is_empty(), "{:?}", again.changed);
        assert!(again.notes.is_empty(), "{:?}", again.notes);
    }

    #[test]
    fn the_root_index_has_frontmatter_that_parses_back() {
        let (_dir, top) = temp();
        let title = "A \"quoted\": title #1\nsecond line".to_owned();
        let asked = Request {
            title: Some(title.clone()),
            description: Some("yes".to_owned()),
            path: Some("docs/kb".into()),
            ..request(&top)
        };
        run(&asked).unwrap();
        let document = okf_core::Document::parse(&read(&top.join("docs/kb/index.md"))).unwrap();
        let frontmatter: Frontmatter = document.frontmatter;
        assert_eq!(frontmatter.title().as_deref(), Some(title.as_str()));
        assert_eq!(frontmatter.description().as_deref(), Some("yes"));
        assert_eq!(frontmatter.get("okf_version").and_then(|value| value.as_str()), Some("0.3"));
    }

    #[test]
    fn what_exists_stays_and_is_reported() {
        let (_dir, top) = temp();
        std::fs::write(top.join(CONFIG_FILE), "# mine\nversion = 1\npath = \"kb\"\n").unwrap();
        std::fs::create_dir_all(top.join("kb")).unwrap();
        std::fs::write(top.join("kb/index.md"), "mine\n").unwrap();
        std::fs::write(top.join("CLAUDE.md"), "# Claude\n").unwrap();
        let asked = Request { path: Some("other".into()), title: Some("New".into()), ..request(&top) };
        let outcome = run(&asked).unwrap();
        assert_eq!(outcome.changed, [top.join("AGENTS.md")]);
        assert_eq!(outcome.notes.len(), 3, "{:?}", outcome.notes);
        assert_eq!(read(&top.join("kb/index.md")), "mine\n");
        assert!(read(&top.join(CONFIG_FILE)).starts_with("# mine\n"));
        assert!(!top.join("other").exists());
        let same = Request { path: Some("./kb".into()), ..request(&top) };
        assert!(!run(&same).unwrap().notes.iter().any(|note| note.contains("content folder")));
    }

    #[test]
    fn refuses_a_dir_inside_the_content_folder_of_another_base() {
        let (_dir, top) = temp();
        let outer = run(&request(&top)).unwrap().base;
        for inner in [top.join("knowledge"), top.join("knowledge/sub")] {
            std::fs::create_dir_all(&inner).unwrap();
            assert!(create(&request(&inner), std::slice::from_ref(&outer), current_user()).is_err());
            assert!(!inner.join(CONFIG_FILE).exists());
        }
        std::fs::create_dir_all(top.join("sub")).unwrap();
        assert!(
            create(&request(&top.join("sub")), &[outer], current_user()).is_ok(),
            "beside the content folder is fine"
        );
    }

    #[test]
    fn a_bad_content_folder_leaves_no_config() {
        let (_dir, top) = temp();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), top.join("out")).unwrap();
        std::os::unix::fs::symlink(&top, top.join("back")).unwrap();
        std::os::unix::fs::symlink(top.join("nowhere"), top.join("dangling")).unwrap();
        std::fs::write(top.join("file"), "").unwrap();
        for bad in ["out", "out/kb", "back", "dangling", "file", "file/kb", "../x", "."] {
            let asked = Request { path: Some(bad.into()), ..request(&top) };
            assert!(run(&asked).is_err(), "{bad}");
            assert!(!top.join(CONFIG_FILE).exists(), "{bad}");
        }
        assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_bad_config_or_folder_is_an_error() {
        let (_dir, top) = temp();
        assert!(run(&request(&top.join("missing"))).is_err());
        std::fs::write(top.join(CONFIG_FILE), "version = 9\n").unwrap();
        assert!(run(&request(&top)).is_err());
        assert!(!top.join("knowledge").exists());
    }

    #[test]
    fn refuses_a_config_that_another_user_owns() {
        let (_dir, top) = temp();
        std::fs::write(top.join(CONFIG_FILE), "version = 1\n").unwrap();
        let error = create(&request(&top), &[], current_user() + 1).unwrap_err();
        assert!(error.to_string().contains("another user owns"), "{error:#}");
        assert!(!top.join("knowledge").exists() && !top.join("AGENTS.md").exists());
    }

    #[test]
    fn an_agents_md_that_leads_outside_gets_a_note() {
        let (_dir, top) = temp();
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("rc");
        std::fs::write(&target, "mine\n").unwrap();
        std::os::unix::fs::symlink(&target, top.join("AGENTS.md")).unwrap();
        let outcome = run(&request(&top)).unwrap();
        assert_eq!(outcome.changed, [top.join(CONFIG_FILE), top.join("knowledge/index.md")]);
        assert_eq!(outcome.notes.len(), 1, "{:?}", outcome.notes);
        assert_eq!(read(&target), "mine\n");
    }

    #[test]
    fn a_file_that_is_already_there_counts_as_done() {
        let (_dir, top) = temp();
        let file = top.join("a");
        std::fs::write(&file, "first").unwrap();
        let mut changed = Vec::new();
        assert!(!create_missing(&file, "second", &mut changed).unwrap());
        assert!(changed.is_empty());
        assert_eq!(read(&file), "first");
        std::fs::create_dir(top.join("folder")).unwrap();
        assert!(create_missing(&top.join("folder"), "x", &mut changed).is_err());
    }

    #[test]
    fn two_runs_at_once_both_succeed() {
        let (_dir, top) = temp();
        let outcomes: Vec<Outcome> = std::thread::scope(|scope| {
            let runs: Vec<_> = (0..4).map(|_| scope.spawn(|| run(&request(&top)).unwrap())).collect();
            runs.into_iter().map(|run| run.join().unwrap()).collect()
        });
        let created: usize = outcomes.iter().map(|outcome| outcome.changed.len()).sum();
        assert_eq!(created, 3, "each file is created by one run");
    }

    #[test]
    fn init_fills_the_index_and_keeps_its_frontmatter() {
        let (_dir, top) = temp();
        std::fs::create_dir_all(top.join("knowledge")).unwrap();
        std::fs::write(top.join("knowledge/a.md"), "---\ntype: Note\ntitle: Alpha\n---\n").unwrap();
        let outcome = init(&Request { title: Some("Mine".into()), ..request(&top) }, &[]).unwrap();
        let index = read(&top.join("knowledge/index.md"));
        assert!(index.starts_with("---\nokf_version: \"0.3\"\ntitle: \"Mine\"\n---\n"), "{index}");
        assert!(index.contains("[Alpha](a.md)"), "{index}");
        assert_eq!(outcome.changed.iter().filter(|path| path.ends_with("index.md")).count(), 1);
    }

    #[test]
    fn init_again_changes_nothing() {
        let (_dir, top) = temp();
        init(&request(&top), &[]).unwrap();
        let again = init(&request(&top), &[]).unwrap();
        assert!(again.changed.is_empty(), "{:?}", again.changed);
    }
}
