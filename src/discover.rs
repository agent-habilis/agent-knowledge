//! Finding bases on disk. Only `mcp` and `main` call this; the rest takes a [`Base`].

#![allow(unused_variables)] // PART0-STUB: remove when the bodies land.

use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::base::Base;

/// What a walk found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Discovery {
    pub bases: Vec<Base>,
    /// The folders whose config was not used, each with the reason: a bad config, or one that another user
    /// owns. The caller reports them; they are never an error and never silent.
    pub skipped: Vec<(PathBuf, String)>,
}

/// The bases of `dir` and its ancestors, nearest first. Inside `home` the walk goes up to `home` inclusive,
/// across git roots; outside, up to the outermost git root, or only `dir` when there is none.
pub fn bases_above(dir: &Path, home: Option<&Path>) -> Result<Discovery> {
    todo!()
}

/// `dir` and every base below it, respecting `.gitignore`, sorted by path.
pub fn bases_below(dir: &Path) -> Result<Discovery> {
    todo!()
}
