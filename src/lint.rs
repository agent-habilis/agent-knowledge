//! OKF validation of a base, plus the rules of this project.

use std::fmt;
use std::fs::Permissions;
use std::io::Read as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use okf_core::bundle::NonConceptReason;
use okf_core::markdown::{LinkRewriteAction, rewrite_markdown_links};
use okf_core::{Bundle, DateTime, Link, LinkKind};
use okf_validator::Severity;

use crate::base::{Base, Loaded, read_checked};
use crate::{checks, index};

/// The most links to a `#` heading of another file that are checked in one note. The validator reads every
/// heading of the target once for each such link, so their number bounds the time.
const MAX_ANCHOR_LINKS: usize = 100;
/// The most of one file that is scanned for secrets.
const MAX_SECRET_SCAN: u64 = 16 << 20;
/// The start of the validator's own messages that this module replaces: it has stricter rules for both.
const REPLACED: [&str; 2] = ["not a concept:", "index.md is out of sync"];

/// One problem in a base.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub severity: Severity,
    /// Relative to the content folder, or `None` for a problem of the whole bundle.
    pub path: Option<String>,
    pub message: String,
}

impl fmt::Display for Finding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {} {}", self.severity, self.path.as_deref().unwrap_or("-"), self.message)
    }
}

/// What [`lint()`] found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub findings: Vec<Finding>,
    /// The number of `.md` files checked.
    pub files: usize,
    /// The indexes that `fix` rewrote.
    pub fixed: Vec<PathBuf>,
}

impl Report {
    /// The number of errors. Only these fail the CLI.
    pub fn errors(&self) -> usize {
        self.count(Severity::Error)
    }

    pub fn summary(&self) -> String {
        let counted = |count: usize, noun: &str| format!("{count} {noun}{}", if count == 1 { "" } else { "s" });
        format!(
            "{}, {}, {} info in {}",
            counted(self.errors(), "error"),
            counted(self.count(Severity::Warning), "warning"),
            self.count(Severity::Info),
            counted(self.files, "file")
        )
    }

    fn count(&self, severity: Severity) -> usize {
        self.findings.iter().filter(|finding| finding.severity == severity).count()
    }
}

/// Check one base at the instant `now`; the concepts come from [`Base::load`]. With `fix`, it takes
/// [`Base::lock`] itself, once, and first rewrites the indexes that differ.
pub fn lint(base: &Base, fix: bool, now: DateTime) -> Result<Report> {
    let fixed = if fix { index::update(base, &base.lock()?)? } else { Vec::new() };
    let content = base.content();
    let loaded = base.load()?;
    let mut findings = Vec::new();
    // `root` is the folder that `path` is in: the content folder, or the copy that the validator read.
    let mut report = |severity, root: &Path, path: Option<&Path>, message: String| {
        let path = path.and_then(|path| path.strip_prefix(root).ok());
        findings.push(Finding { severity, path: path.map(|path| path.to_string_lossy().into_owned()), message });
    };

    if content.is_dir() && !loaded.skipped.iter().any(|(path, _)| path == content) {
        let crowded: Vec<_> = loaded
            .concepts
            .iter()
            .filter(|concept| anchor_links(&concept.document.body) > MAX_ANCHOR_LINKS)
            .map(|concept| concept.path.as_path())
            .collect();
        for path in &crowded {
            let message = format!(
                "more than {MAX_ANCHOR_LINKS} links to a `#` heading of another file: those headings are not checked"
            );
            report(Severity::Warning, content, Some(path), message);
        }
        // okf-core loads a whole folder. It must not see a skipped file, and must see a crowded one without
        // its anchors: then it reads a copy.
        let copy = if loaded.skipped.is_empty() && crowded.is_empty() {
            None
        } else {
            Some(copy_for_validator(content, &loaded, &crowded)?)
        };
        let folder = copy.as_ref().map_or(content, |copy| copy.path());
        let bundle = Bundle::load(folder).with_context(|| format!("cannot load {}", content.display()))?;
        for diagnostic in okf_validator::validate_bundle_at_instant(&bundle, Some(now)).diagnostics {
            if REPLACED.iter().any(|start| diagnostic.message.starts_with(start)) {
                continue;
            }
            // A broken link names its concept, not its file.
            let concept = diagnostic.concept.as_ref().and_then(|id| bundle.get(id));
            let file = diagnostic.path.as_deref().or(concept.map(|concept| concept.path.as_path()));
            report(diagnostic.severity, folder, file, diagnostic.message);
        }
    }
    for other in &loaded.non_concepts {
        let (severity, message) = match other.reason {
            NonConceptReason::NoType => (Severity::Error, "the frontmatter has no `type`"),
            _ => (Severity::Warning, "no frontmatter: not a concept, so consumers skip it"),
        };
        report(severity, content, Some(&other.path), message.to_owned());
    }
    for (path, reason) in &loaded.skipped {
        let message = format!("not read: {reason}; the index of its folder is not updated until this is fixed");
        report(Severity::Error, content, Some(path), message);
    }

    for path in index::stale(base)? {
        report(Severity::Error, content, Some(&path), "the index is stale: run lint with fix".to_owned());
    }
    for path in &loaded.files {
        let mut bytes = Vec::new();
        // An unreadable file is already reported.
        let Ok(file) = std::fs::File::open(path) else { continue };
        if file.take(MAX_SECRET_SCAN).read_to_end(&mut bytes).is_err() {
            continue;
        }
        for secret in checks::find_secrets(&String::from_utf8_lossy(&bytes)) {
            let message = format!("line {} looks like a secret ({})", secret.line, secret.pattern);
            report(Severity::Warning, content, Some(path), message);
        }
    }
    for path in checks::git_ignored_all(base.root(), &loaded.files) {
        let message = "git ignores this file: it will not be committed".to_owned();
        report(Severity::Warning, content, Some(&path), message);
    }

    findings.sort_by(|a, b| (&a.path, b.severity, &a.message).cmp(&(&b.path, a.severity, &b.message)));
    Ok(Report { findings, files: loaded.files.len(), fixed })
}

/// The number of links in `body` that make the validator read the headings of another file.
fn anchor_links(body: &str) -> usize {
    okf_core::links::extract_links(body).iter().filter(|link| is_anchor_link(link)).count()
}

fn is_anchor_link(link: &Link) -> bool {
    matches!(link.kind, LinkKind::Absolute | LinkKind::Relative) && link.target.contains('#')
}

/// `text` with the `#` part taken off each link to another file. It stays a link to the same file.
fn without_anchors(text: &str) -> String {
    let rewrite = |link: &Link, _: &str| match link.target.split_once('#') {
        Some((target, _)) if is_anchor_link(link) => LinkRewriteAction::Rewrite(target.to_owned()),
        _ => LinkRewriteAction::Keep,
    };
    let (rewritten, _) = rewrite_markdown_links(text, rewrite);
    // A link inside the text of another link is not rewritten. Then the validator gets no body at all.
    if anchor_links(&rewritten) <= MAX_ANCHOR_LINKS {
        return rewritten;
    }
    let first = text.lines().take(1);
    let frontmatter: Vec<_> = first.chain(text.lines().skip(1).take_while(|line| *line != "---")).collect();
    format!("{}\n---\n", frontmatter.join("\n"))
}

/// A temporary folder that only this user can open: it holds copies of notes, and the system temporary folder
/// is shared on Linux.
pub(crate) fn private_tempdir() -> Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.permissions(Permissions::from_mode(0o700));
    builder.tempdir().context("cannot make a temporary folder")
}

/// A copy of the content folder for the validator, without the skipped files and without the anchors of the
/// `crowded` ones. A file that is not Markdown only needs to exist, so it is left empty.
fn copy_for_validator(content: &Path, loaded: &Loaded, crowded: &[&Path]) -> Result<tempfile::TempDir> {
    let copy = private_tempdir()?;
    let skipped = |path: &Path| loaded.skipped.iter().any(|(skipped, _)| skipped == path);
    let walk = ignore::WalkBuilder::new(content).standard_filters(false).hidden(true).build();
    for entry in walk.filter_map(Result::ok) {
        let path = entry.path();
        let Ok(relative) = path.strip_prefix(content) else { continue };
        let target = copy.path().join(relative);
        if entry.file_type().is_some_and(|kind| kind.is_dir()) {
            std::fs::create_dir_all(&target)?;
        } else if path.extension().is_none_or(|extension| extension != "md") {
            std::fs::write(&target, "")?;
        } else if crowded.contains(&path) {
            let text = read_checked(path).map_err(|reason| anyhow::anyhow!("{}: {reason}", path.display()))?;
            std::fs::write(&target, without_anchors(&text))?;
        } else if !skipped(path) && loaded.files.binary_search_by(|file| file.as_path().cmp(path)).is_ok() {
            std::fs::copy(path, &target).with_context(|| format!("cannot read {}", path.display()))?;
        }
    }
    Ok(copy)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base::write_atomic;
    use crate::config::CONFIG_FILE;

    fn base() -> (tempfile::TempDir, Base) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(CONFIG_FILE), "version = 1\n").unwrap();
        let base = Base::open(dir.path()).unwrap();
        (dir, base)
    }

    fn put(base: &Base, path: &str, text: &str) {
        write_atomic(&base.content().join(path), text).unwrap();
    }

    fn run(base: &Base, fix: bool) -> Report {
        lint(base, fix, DateTime::parse("2026-12-22T00:00:00Z").unwrap()).unwrap()
    }

    fn has(report: &Report, severity: Severity, path: &str, message: &str) -> bool {
        report.findings.iter().any(|finding| {
            finding.severity == severity && finding.path.as_deref() == Some(path) && finding.message.contains(message)
        })
    }

    const CONCEPT: &str = "---\ntype: Note\ntitle: A\ndescription: B.\ngenerated: { by: agent/1, at: \"2026-01-01T00:00:00Z\" }\n---\n\nText.\n";

    #[test]
    fn a_missing_content_folder_is_a_stale_index() {
        let (_dir, base) = base();
        let report = run(&base, false);
        assert_eq!((report.errors(), report.files), (1, 0), "{:?}", report.findings);
        assert!(has(&report, Severity::Error, "index.md", "stale"));
    }

    #[test]
    fn fix_rewrites_the_indexes_and_leaves_a_clean_base() {
        let (_dir, base) = base();
        put(&base, "a/b.md", CONCEPT);
        assert_eq!(run(&base, false).errors(), 2);
        let report = run(&base, true);
        assert_eq!(report.fixed.len(), 2);
        assert!(report.findings.is_empty(), "{:?}", report.findings);
        assert_eq!(report.files, 3);
        assert!(run(&base, true).fixed.is_empty());
    }

    #[test]
    fn reports_files_that_are_not_concepts() {
        let (_dir, base) = base();
        put(&base, "untyped.md", "---\ntitle: x\n---\n");
        put(&base, "readme.md", "Hello.\n");
        put(&base, "broken.md", "---\ntype: [\n---\n");
        let report = run(&base, true);
        assert!(has(&report, Severity::Error, "untyped.md", "no `type`"));
        assert!(has(&report, Severity::Warning, "readme.md", "no frontmatter"));
        assert!(has(&report, Severity::Error, "broken.md", "does not parse"));
        assert_eq!(report.errors(), 2, "{:?}", report.findings);
        let readme = report.findings.iter().filter(|finding| finding.path.as_deref() == Some("readme.md"));
        assert_eq!(readme.count(), 1, "the validator's own warning is replaced");
    }

    #[test]
    fn survives_and_names_files_that_cannot_be_loaded() {
        use std::os::unix::fs::PermissionsExt as _;
        let (_dir, base) = base();
        put(&base, "a.md", CONCEPT);
        run(&base, true);
        put(&base, "deep.md", &format!("---\ntype: Note\nx-a: {}\n---\n", "[".repeat(20_000)));
        put(&base, "locked.md", CONCEPT);
        let locked = base.content().join("locked.md");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let report = run(&base, true);
        assert!(has(&report, Severity::Error, "deep.md", "nests too deep"), "{:?}", report.findings);
        assert!(has(&report, Severity::Error, "locked.md", "cannot read"), "{:?}", report.findings);
        assert_eq!((report.errors(), report.files), (2, 4), "{:?}", report.findings);
    }

    #[test]
    fn the_summary_counts_in_singular_and_plural() {
        let finding = |severity| Finding { severity, path: None, message: String::new() };
        let mut report = Report::default();
        assert_eq!(report.summary(), "0 errors, 0 warnings, 0 info in 0 files");
        report.findings = vec![finding(Severity::Error), finding(Severity::Warning)];
        report.files = 1;
        assert_eq!(report.summary(), "1 error, 1 warning, 0 info in 1 file");
    }

    #[test]
    fn a_note_with_very_many_anchor_links_is_still_linted() {
        let (_dir, base) = base();
        put(&base, "b.md", &format!("{CONCEPT}\n# H\n\nText.\n"));
        let many = "[b](b.md#none) and [c][r]\n".repeat(60);
        put(&base, "a.md", &format!("{CONCEPT}\n{many}[gone](gone.md)\n\n[r]: b.md#none\n"));
        put(&base, "few.md", &format!("{CONCEPT}\n[b](b.md#none)\n"));
        let report = run(&base, true);
        assert!(has(&report, Severity::Warning, "a.md", "more than 100"), "{:?}", report.findings);
        assert!(has(&report, Severity::Info, "a.md", "gone"), "the rest is checked: {:?}", report.findings);
        assert!(!has(&report, Severity::Warning, "a.md", "does not match any heading"), "{:?}", report.findings);
        assert!(has(&report, Severity::Warning, "few.md", "does not match any heading"), "{:?}", report.findings);
        assert_eq!(report.errors(), 0, "{:?}", report.findings);
        let text = without_anchors(&format!("---\ntype: N\n---\n{}", "[[a](b.md#c)](d.md)\n".repeat(300)));
        assert!(anchor_links(&text) <= MAX_ANCHOR_LINKS);
    }

    #[test]
    fn the_copies_of_notes_are_private_to_the_user() {
        let (_dir, base) = base();
        put(&base, "a.md", CONCEPT);
        let copy = copy_for_validator(base.content(), &base.load().unwrap(), &[]).unwrap();
        for folder in [copy.path(), private_tempdir().unwrap().path()] {
            let mode = std::fs::metadata(folder).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700, "{}", folder.display());
        }
    }

    #[test]
    fn a_hand_edited_index_is_stale() {
        let (_dir, base) = base();
        put(&base, "a.md", CONCEPT);
        run(&base, true);
        put(&base, "index.md", "---\nokf_version: \"0.3\"\n---\n");
        let report = run(&base, false);
        assert_eq!(report.findings.len(), 1, "{:?}", report.findings);
        assert!(has(&report, Severity::Error, "index.md", "stale"));
    }

    #[test]
    fn warns_about_secrets_and_ignored_files_without_failing() {
        let (dir, base) = base();
        let secret = format!("AKIA{}", "ABCDEFGH12345678");
        put(&base, "a.md", &format!("{CONCEPT}{secret}\n"));
        let git = std::process::Command::new("git").arg("-C").arg(dir.path()).args(["init", "-q"]).status();
        assert!(git.unwrap().success());
        std::fs::write(dir.path().join(".gitignore"), "a.md\n").unwrap();
        let report = run(&base, true);
        assert_eq!(report.errors(), 0, "{:?}", report.findings);
        assert!(has(&report, Severity::Warning, "a.md", "AWS access key id"));
        assert!(has(&report, Severity::Warning, "a.md", "git ignores"));
        assert!(report.findings.iter().all(|finding| !finding.to_string().contains(&secret)));
    }
}
