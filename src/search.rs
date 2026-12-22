//! In-memory BM25 search over one or more bases, ranked per base. No index on disk.

#![allow(unused_variables)] // PART0-STUB: remove when the bodies land.

use std::path::PathBuf;

use anyhow::Result;
use okf_core::DateTime;

use crate::base::Base;
use crate::flags::Flags;

/// The default number of hits.
pub const DEFAULT_LIMIT: usize = 10;
/// The hits each base gets before the rest fills nearest first.
pub const HITS_PER_BASE: usize = 3;

/// One matching concept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    /// The root of the base.
    pub base: PathBuf,
    /// The absolute path of the file.
    pub path: PathBuf,
    pub title: String,
    pub description: String,
    pub snippet: String,
    pub flags: Flags,
}

/// What [`search()`] found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Results {
    pub hits: Vec<Hit>,
    /// For each base with more matches than shown: its root and how many more.
    pub more: Vec<(PathBuf, usize)>,
}

/// Search `bases`, which are ordered nearest first. Each base gets up to [`HITS_PER_BASE`] hits, then the
/// rest of `limit` fills nearest first. The concepts come from [`Base::bundle`].
pub fn search(bases: &[Base], query: &str, limit: usize, now: DateTime) -> Result<Results> {
    todo!()
}
