//! OKF validation of a base, plus the rules of this project.

use std::fmt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use okf_core::DateTime;
use okf_core::bundle::{NonConceptReason, markdown_files};
use okf_validator::Severity;

use crate::base::Base;
use crate::{checks, index};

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
        format!(
            "{} errors, {} warnings, {} info in {} files",
            self.errors(),
            self.count(Severity::Warning),
            self.count(Severity::Info),
            self.files
        )
    }

    fn count(&self, severity: Severity) -> usize {
        self.findings.iter().filter(|finding| finding.severity == severity).count()
    }
}

/// Check one base at the instant `now`; the concepts come from [`Base::bundle`]. With `fix`, it takes
/// [`Base::lock`] itself, once, and first rewrites the indexes that differ.
pub fn lint(base: &Base, fix: bool, now: DateTime) -> Result<Report> {
    let fixed = if fix { index::update(base, &base.lock()?)? } else { Vec::new() };
    let content = base.content();
    let relative = |path: &Path| path.strip_prefix(content).ok().map(|path| path.to_string_lossy().into_owned());
    let mut findings = Vec::new();
    let mut report = |severity, path: Option<&Path>, message: String| {
        findings.push(Finding { severity, path: path.and_then(relative), message });
    };

    let mut files = Vec::new();
    if std::fs::symlink_metadata(content).is_ok() {
        files = markdown_files(content).with_context(|| format!("cannot read {}", content.display()))?;
        let bundle = base.bundle()?;
        for diagnostic in okf_validator::validate_bundle_at_instant(&bundle, Some(now)).diagnostics {
            if REPLACED.iter().any(|start| diagnostic.message.starts_with(start)) {
                continue;
            }
            // A broken link names its concept, not its file.
            let concept = diagnostic.concept.as_ref().and_then(|id| bundle.get(id));
            let file = diagnostic.path.as_deref().or(concept.map(|concept| concept.path.as_path()));
            report(diagnostic.severity, file, diagnostic.message);
        }
        for other in bundle.non_concepts() {
            let (severity, message) = match other.reason {
                NonConceptReason::NoType => (Severity::Error, "the frontmatter has no `type`"),
                _ => (Severity::Warning, "no frontmatter: not a concept, so consumers skip it"),
            };
            report(severity, Some(&other.path), message.to_owned());
        }
    }

    for path in index::stale(base)? {
        report(Severity::Error, Some(&path), "the index is stale: run lint with fix".to_owned());
    }
    for path in &files {
        let bytes = std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
        for secret in checks::find_secrets(&String::from_utf8_lossy(&bytes)) {
            let message = format!("line {} looks like a secret ({})", secret.line, secret.pattern);
            report(Severity::Warning, Some(path), message);
        }
    }
    for path in checks::git_ignored_all(base.root(), &files) {
        report(Severity::Warning, Some(&path), "git ignores this file: it will not be committed".to_owned());
    }

    findings.sort_by(|a, b| (&a.path, b.severity, &a.message).cmp(&(&b.path, a.severity, &b.message)));
    Ok(Report { findings, files: files.len(), fixed })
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
