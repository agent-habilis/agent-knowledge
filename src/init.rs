//! `init`: create what a base needs and is missing. Safe to run again.

#![allow(unused_variables)] // PART0-STUB: remove when the bodies land.

use std::path::PathBuf;

use anyhow::Result;

use crate::base::Base;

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
/// [`crate::index::update`] fills the body and keeps that frontmatter as raw text. `above` are the bases that [`crate::discover::bases_above`] finds for `dir`: a `dir` inside the
/// content folder of one of them is refused.
pub fn init(request: &Request, above: &[Base]) -> Result<Outcome> {
    todo!()
}
