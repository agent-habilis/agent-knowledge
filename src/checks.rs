//! Checks that `write` and `lint` share: secret patterns and git-ignored files.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::io::Write as _;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::LazyLock;

use regex::Regex;

/// One line that looks like a secret. It holds no part of the secret.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Secret {
    /// The name of the pattern.
    pub pattern: &'static str,
    /// Counted from 1.
    pub line: usize,
}

/// Name and expression of each pattern. A placeholder such as `<token>` or `$TOKEN` must not match.
static PATTERNS: LazyLock<Vec<(&str, Regex)>> = LazyLock::new(|| {
    [
        ("private key", r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY( BLOCK)?-----"),
        ("AWS access key id", r"\b(AKIA|ASIA)[0-9A-Z]{16}\b"),
        ("GitHub token", r"\b(gh[pousr]_[A-Za-z0-9]{36,}|github_pat_[A-Za-z0-9_]{50,})"),
        ("GitLab token", r"\bglpat-[A-Za-z0-9_-]{20,}"),
        ("Slack token", r"\bxox[abposr]-[A-Za-z0-9-]{10,}"),
        ("Anthropic API key", r"\bsk-ant-[A-Za-z0-9_-]{20,}"),
        ("OpenAI API key", r"\bsk-(proj-|svcacct-)?[A-Za-z0-9_-]{32,}"),
        ("Google API key", r"\bAIza[0-9A-Za-z_-]{35}"),
        ("Stripe live key", r"\b[sr]k_live_[0-9A-Za-z]{16,}"),
        ("npm token", r"\bnpm_[A-Za-z0-9]{36}"),
        ("JSON web token", r"\beyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}"),
        ("password in a URL", r"\b[a-z][a-z0-9+.-]*://[^\s/:@]+:[^\s/:@$<>{}*]{6,}@[A-Za-z0-9.\[-]"),
        (
            "quoted secret",
            r#"(?i)(password|passwd|secret|token|api[_-]?key)["']?\s*[:=]\s*["'][^"'\s$<>{}*.]{16,}["']"#,
        ),
    ]
    .into_iter()
    .map(|(name, pattern)| (name, Regex::new(pattern).expect("the pattern is valid")))
    .collect()
});

/// Every line of `text` that matches a secret pattern.
pub fn find_secrets(text: &str) -> Vec<Secret> {
    let mut found = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if let Some((pattern, _)) = PATTERNS.iter().find(|(_, regex)| regex.is_match(line)) {
            found.push(Secret { pattern, line: index + 1 });
        }
    }
    found
}

/// Whether git ignores `file`, which is inside the base folder `root`. It may not exist yet.
pub fn git_ignored(root: &Path, file: &Path) -> bool {
    !git_ignored_all(root, &[file.to_path_buf()]).is_empty()
}

/// The `files` that git ignores, with one `git` process. None when there is no `git` or no repository.
pub fn git_ignored_all(root: &Path, files: &[PathBuf]) -> HashSet<PathBuf> {
    if files.is_empty() {
        return HashSet::new();
    }
    let mut command = Command::new("git");
    command.arg("-C").arg(root).args(["check-ignore", "--stdin", "-z"]);
    // A git hook sets these, and they would point git at the repository of the hook.
    for variable in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR"] {
        command.env_remove(variable);
    }
    let Ok(mut child) = command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn() else {
        return HashSet::new();
    };
    let mut input = Vec::new();
    for file in files {
        input.extend_from_slice(file.as_os_str().as_bytes());
        input.push(0);
    }
    let stdin = child.stdin.take();
    // git answers while it reads, so a full output pipe would block a write from this thread.
    let output = std::thread::scope(|scope| {
        scope.spawn(move || stdin.map(|mut stdin| stdin.write_all(&input)));
        child.wait_with_output()
    });
    match output {
        // 0: some are ignored. 1: none are. Other codes: not a repository, or git failed.
        Ok(output) if output.status.success() => output
            .stdout
            .split(|&byte| byte == 0)
            .filter(|name| !name.is_empty())
            .map(|name| PathBuf::from(OsStr::from_bytes(name)))
            .collect(),
        _ => HashSet::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_secrets_with_their_lines() {
        // Built at run time, so this file holds nothing that a secret scanner reports.
        let cases = [
            ("private key", format!("-----BEGIN RSA {} KEY-----", "PRIVATE")),
            ("AWS access key id", format!("key AKIA{}", "ABCDEFGH12345678")),
            ("GitHub token", format!("ghp_{}", "a1".repeat(18))),
            ("Anthropic API key", format!("sk-ant-{}", "api03-abcdefghijklmnopqrst")),
            ("password in a URL", format!("postgres://app:{}@db.local/x", "hunter2hunter2")),
            ("quoted secret", format!("api_key = \"{}\"", "Zm9vYmFyYmF6cXV4")),
        ];
        for (pattern, line) in cases {
            assert_eq!(find_secrets(&format!("ok\n{line}\n")), [Secret { pattern, line: 2 }], "{pattern}");
        }
    }

    #[test]
    fn leaves_placeholders_and_prose_alone() {
        for text in [
            "Set the token in `$GITHUB_TOKEN`.",
            "password = \"<your-password-here>\"",
            "token: \"${TOKEN_FROM_THE_VAULT}\"",
            "api_key = \"config.services.api.key\"",
            "postgres://user:${PASSWORD}@host/db",
            "https://example.com:8080/path@v1",
            "the secret is in the vault, ask for the key",
        ] {
            assert!(find_secrets(text).is_empty(), "{text}");
        }
    }

    fn git(root: &Path, args: &[&str]) {
        assert!(Command::new("git").arg("-C").arg(root).args(args).output().unwrap().status.success());
    }

    #[test]
    fn asks_git_about_ignored_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (kept, ignored) = (root.join("kept.md"), root.join("private/no file yet.md"));
        assert!(!git_ignored(&root, &ignored), "no repository");
        git(&root, &["init", "-q"]);
        std::fs::write(root.join(".gitignore"), "private/\n").unwrap();
        assert!(git_ignored(&root, &ignored));
        assert!(!git_ignored(&root, &kept));
        assert_eq!(git_ignored_all(&root, &[kept, ignored.clone()]), HashSet::from([ignored]));
    }

    #[test]
    fn a_large_batch_does_not_block() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        git(&root, &["init", "-q"]);
        std::fs::write(root.join(".gitignore"), "*.md\n").unwrap();
        let files: Vec<_> = (0..5000).map(|number| root.join(format!("concept-{number}.md"))).collect();
        assert_eq!(git_ignored_all(&root, &files).len(), files.len());
    }
}
