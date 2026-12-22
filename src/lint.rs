//! OKF validation of a base, plus the rules of this project.

#![allow(unused_variables)] // PART0-STUB: remove when the bodies land.

use std::fmt;
use std::path::PathBuf;

use anyhow::Result;
use okf_core::DateTime;
use okf_validator::Severity;

use crate::base::Base;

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
    todo!()
}
