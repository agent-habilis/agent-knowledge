//! Checks that `write` and `lint` share: secret patterns and git-ignored files.

#![allow(unused_variables)] // PART0-STUB: remove when the bodies land.

use std::path::Path;

/// One line that looks like a secret. It holds no part of the secret.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Secret {
    /// The name of the pattern.
    pub pattern: &'static str,
    /// Counted from 1.
    pub line: usize,
}

/// Every line of `text` that matches a secret pattern.
pub fn find_secrets(text: &str) -> Vec<Secret> {
    todo!()
}

/// Whether git ignores `file`, which is inside the base folder `root`. It may not exist yet.
pub fn git_ignored(root: &Path, file: &Path) -> bool {
    todo!()
}
