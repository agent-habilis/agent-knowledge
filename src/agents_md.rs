//! The marked block in `AGENTS.md`, and the text it shares with the server instructions.

#![allow(unused_variables)] // PART0-STUB: remove when the bodies land.

use std::path::Path;

use anyhow::Result;

/// When to search and write. The one source for the `AGENTS.md` block and the server instructions.
pub const TRIGGERS: &str = include_str!("triggers.md");

/// Put the marked block in the `AGENTS.md` of the base folder `root`; text outside the markers stays.
/// Returns whether the file changed.
pub fn update(root: &Path) -> Result<bool> {
    todo!()
}

/// A note for the user when `CLAUDE.md` is a separate file that does not import `@AGENTS.md`. Never edits it.
pub fn claude_md_note(root: &Path) -> Option<String> {
    todo!()
}
