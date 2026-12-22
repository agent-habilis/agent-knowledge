//! Checks on the files of a base: what is safe to parse, secret patterns, and git-ignored files.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::io::Write as _;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::LazyLock;

use regex::Regex;

/// The largest Markdown file that is loaded.
pub const MAX_FILE_BYTES: usize = 512 * 1024;
/// The most `[` and `{` in one frontmatter, so no flow collection nests deeper.
const MAX_OPENERS: usize = 500;
/// The most indentation plus `- ` markers on one frontmatter line, so no block collection nests much deeper.
/// The YAML parser of okf-core recurses once per level: a stack overflow, which cannot be caught, needs about
/// 1000 levels on a 2 MiB thread.
const MAX_NESTING: usize = 200;
/// The most work of okf-core's link scan, which reads the rest of a line once for each `[` in it: the sum over
/// all lines of the number of `[` times the length. This much takes well under a second.
const MAX_SCAN: usize = 20_000_000;

/// The most `[` in a file that has a link to a `#` anchor: the validator reads the headings of the target
/// once for each such link.
const MAX_ANCHOR_BRACKETS: usize = 1000;

/// Why `text` must not be given to okf-core, or `None` when it is safe.
pub fn unsafe_to_parse(text: &str) -> Option<&'static str> {
    if text.len() > MAX_FILE_BYTES {
        return Some("larger than 512 KiB");
    }
    unsafe_content(text)
}

/// [`unsafe_to_parse`] without the size cap, for a generated index, which grows with the base.
pub(crate) fn unsafe_content(text: &str) -> Option<&'static str> {
    if nests_too_deep(text) {
        return Some("frontmatter nests too deep");
    }
    let scan = text.lines().fold(0usize, |sum, line| {
        sum.saturating_add(line.bytes().filter(|&byte| byte == b'[').count().saturating_mul(line.len()))
    });
    if scan > MAX_SCAN {
        return Some("too many `[` on long lines");
    }
    let anchored = text.lines().any(|line| (line.contains("](") || line.contains("]:")) && line.contains('#'));
    if anchored && text.bytes().filter(|&byte| byte == b'[').count() > MAX_ANCHOR_BRACKETS {
        return Some("too many links in a file that links to a `#` anchor");
    }
    None
}

/// Whether the frontmatter of `text` is past [`MAX_OPENERS`] or [`MAX_NESTING`].
fn nests_too_deep(text: &str) -> bool {
    let delimiter = |line: &str| line.trim_end() == "---";
    let mut lines = text.strip_prefix('\u{feff}').unwrap_or(text).lines();
    if !lines.next().is_some_and(delimiter) {
        return false;
    }
    let mut openers = 0;
    lines.take_while(|line| !delimiter(line)).any(|line| {
        openers += line.bytes().filter(|byte| matches!(byte, b'[' | b'{')).count();
        let indent = line.len() - line.trim_start_matches([' ', '\t']).len();
        let markers = line.split([' ', '\t']).filter(|&word| word == "-").count();
        openers > MAX_OPENERS || indent + markers > MAX_NESTING
    })
}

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

    #[test]
    fn says_what_is_unsafe_to_parse() {
        let front = |yaml: String| format!("---\n{yaml}\n---\n");
        for deep in [
            front(format!("x: {}", "[".repeat(501))),
            front(format!("x: {}", "{a: ".repeat(501))),
            front(format!("x: {}1", "- ".repeat(201))),
            front(format!("x:\n{}k: 1", " ".repeat(201))),
        ] {
            assert_eq!(unsafe_to_parse(&deep), Some("frontmatter nests too deep"));
        }
        assert_eq!(unsafe_to_parse(&"[".repeat(5000)), Some("too many `[` on long lines"));
        assert_eq!(unsafe_to_parse(&"x".repeat(MAX_FILE_BYTES + 1)), Some("larger than 512 KiB"));
        assert!(unsafe_to_parse(&"[a](b.md#c)\n".repeat(1001)).is_some());
        for safe in [
            front(format!("sources:\n{}", "- { id: a, resource: b }\n".repeat(400))),
            "A [link](a.md) and another [one](b.md) in a line.\n".repeat(4000),
            format!("---\ntype: Note\n---\n{}", "- ".repeat(1000)),
        ] {
            assert_eq!(unsafe_to_parse(&safe), None);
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
