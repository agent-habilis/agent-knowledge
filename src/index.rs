//! The `index.md` files of a bundle: whole file, sorted, no folder descriptions. The root frontmatter is
//! kept as raw text (OKF 8.1).

#![allow(unused_variables)] // PART0-STUB: remove when the bodies land.

use std::path::PathBuf;

use anyhow::Result;

use crate::base::Base;

/// The `index.md` files whose generated text differs from the file, missing ones included, sorted.
pub fn stale(base: &Base) -> Result<Vec<PathBuf>> {
    todo!()
}

/// Rewrite, atomically, each index that [`stale`] names, and return those paths. The caller holds
/// [`Base::lock`]. `init`, `write`, and `lint --fix` all call this.
pub fn update(base: &Base) -> Result<Vec<PathBuf>> {
    todo!()
}
