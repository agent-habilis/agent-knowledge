//! The `index.md` files of a bundle: whole file, sorted, no folder descriptions. The root frontmatter is
//! kept as raw text (OKF 8.1). The concepts come from [`Base::bundle`].
//!
//! The root `index.md`: `init` creates it with its frontmatter only, through [`crate::base::create_atomic`],
//! then calls [`update()`], which fills the body and keeps the frontmatter. With no root index, [`update()`]
//! creates one whose frontmatter is `okf_version: "0.3"` only.

#![allow(unused_variables)] // PART0-STUB: remove when the bodies land.

use std::path::PathBuf;

use anyhow::Result;

use crate::base::{Base, Lock};

/// The `index.md` files whose generated text differs from the file, missing ones included, sorted.
pub fn stale(base: &Base) -> Result<Vec<PathBuf>> {
    todo!()
}

/// Rewrite, atomically, each index that [`stale`] names, and return those paths. `lock` is the
/// [`Base::lock`] of `base`, which `write`, `init`, and `lint --fix` take themselves, once; it is not
/// re-entrant. The root index follows the contract in the module docs.
pub fn update(base: &Base, lock: &Lock) -> Result<Vec<PathBuf>> {
    todo!()
}
