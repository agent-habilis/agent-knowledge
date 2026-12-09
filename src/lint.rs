//! Check a memory bank against OKF v0.2, as its peers get it: hidden files do not sync, so they are not checked.

use std::fmt;
use std::io;
use std::path::Path;

use anyhow::{Context, Result};
use okf_core::Bundle;
use okf_validator::Severity;

use crate::scan;

/// One problem in the bank.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub severity: Severity,
    /// The file, relative to the bank, or `None` for a problem of the whole bank.
    pub path: Option<String>,
    pub message: String,
}

impl fmt::Display for Finding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {} {}", self.severity, self.path.as_deref().unwrap_or("-"), self.message)
    }
}

/// What `lint` found, and how many files it checked.
#[derive(Clone, Debug)]
pub struct Report {
    pub findings: Vec<Finding>,
    pub files: usize,
}

impl Report {
    /// The number of conformance violations. A bank with none is conformant, whatever its warnings and info.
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

/// Check the `.md` files of the bank at `root` that sync. It reads `root` and never writes to it.
///
/// The `okf` crate reads every folder, hidden ones too, so the synced files are copied to a temporary folder first.
/// Thus a link to a hidden file is broken, as it is for a peer.
pub fn lint(root: &Path) -> Result<Report> {
    let copy = tempfile::tempdir().context("cannot make a temporary folder")?;
    let mut files = 0;
    let synced = scan::scan(root).with_context(|| format!("cannot read {}", root.display()))?;
    for rel in synced.into_keys().filter(|rel| rel.ends_with(".md")) {
        if copy_file(&root.join(&rel), &copy.path().join(&rel))? {
            files += 1;
        }
    }
    let bundle = Bundle::load(copy.path()).map_err(|error| anyhow::anyhow!("{error}"))?;
    let findings = okf_validator::validate_bundle(&bundle)
        .diagnostics
        .into_iter()
        .map(|diagnostic| {
            // A broken link names its concept, not its file.
            let file = diagnostic.path.or_else(|| {
                let concept = diagnostic.concept.as_ref().and_then(|id| bundle.get(id))?;
                Some(concept.path.clone())
            });
            let path = file.and_then(|file| scan::relative(copy.path(), &file));
            Finding { severity: diagnostic.severity, path, message: diagnostic.message }
        })
        .collect();
    Ok(Report { findings, files })
}

/// Copy `from` to `to`. Returns `false` if `from` is gone: a peer can delete a file between the scan and the copy.
fn copy_file(from: &Path, to: &Path) -> Result<bool> {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("cannot make {}", parent.display()))?;
    }
    match std::fs::copy(from, to) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).with_context(|| format!("cannot read {}", from.display())),
    }
}
