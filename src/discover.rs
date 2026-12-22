//! Finding bases on disk. Only `mcp` and `main` call this; the rest takes a [`Base`].

#![allow(unused_variables)] // PART0-STUB: remove when the bodies land.

use std::path::Path;

use anyhow::Result;

use crate::base::Base;

/// The bases of `dir` and its ancestors, nearest first. Inside `home` the walk goes up to `home` inclusive,
/// across git roots; outside, up to the outermost git root, or only `dir` when there is none. A config that
/// the current user does not own is skipped.
pub fn bases_above(dir: &Path, home: Option<&Path>) -> Result<Vec<Base>> {
    todo!()
}

/// `dir` and every base below it, respecting `.gitignore`, sorted by path.
pub fn bases_below(dir: &Path) -> Result<Vec<Base>> {
    todo!()
}
