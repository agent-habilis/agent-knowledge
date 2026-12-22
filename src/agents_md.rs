//! The marked block in `AGENTS.md`, and the text it shares with the server instructions.

use std::io;
use std::ops::Range;
use std::path::Path;

use anyhow::{Context, Result, bail};

use crate::base::{create_atomic, write_atomic};

/// When to search and write. The one source for the `AGENTS.md` block and the server instructions.
pub const TRIGGERS: &str = include_str!("triggers.md");

const FILE: &str = "AGENTS.md";
const BEGIN: &str = "<!-- agent-knowledge:begin -->";
const END: &str = "<!-- agent-knowledge:end -->";
const HEADING: &str = "## Project knowledge base";

/// Put the marked block in the `AGENTS.md` of the base folder `root`; text outside the markers stays.
/// Returns whether the file changed. A symlinked `AGENTS.md` is written at its target.
pub fn update(root: &Path) -> Result<bool> {
    let link = root.join(FILE);
    let target = if link.is_symlink() {
        link.canonicalize().with_context(|| format!("{} is a symlink to a missing file", link.display()))?
    } else {
        link.clone()
    };
    let text = match std::fs::read_to_string(&target) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            create_atomic(&target, &with_block("")?)?;
            return Ok(true);
        }
        Err(error) => return Err(error).with_context(|| format!("cannot read {}", link.display())),
    };
    let updated = with_block(&text).with_context(|| format!("cannot edit {}", link.display()))?;
    if updated == text {
        return Ok(false);
    }
    write_atomic(&target, &updated)?;
    Ok(true)
}

/// A note for the user when `CLAUDE.md` is a separate file that does not import `@AGENTS.md`. Never edits it.
pub fn claude_md_note(root: &Path) -> Option<String> {
    let claude = root.join("CLAUDE.md");
    let resolved = claude.canonicalize().ok()?;
    if root.join(FILE).canonicalize().is_ok_and(|agents| agents == resolved) {
        return None;
    }
    let path = claude.display();
    match std::fs::read_to_string(&claude) {
        Ok(text) if imports_agents(&text) => None,
        Ok(_) => Some(format!(
            "{path} does not import {FILE}, so Claude Code does not see the knowledge base block: add a line `@{FILE}` to it"
        )),
        Err(error) => Some(format!("cannot read {path} to check that it imports {FILE}: {error}")),
    }
}

/// Whether a word outside code fences is `@AGENTS.md`. In a code span Claude Code does not import it either.
fn imports_agents(text: &str) -> bool {
    let mut fenced = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
        } else if !fenced
            && line
                .split_whitespace()
                .map(|word| word.trim_end_matches(['.', ',', ';', ':', ')']))
                .any(|word| word == "@AGENTS.md" || word == "@./AGENTS.md")
        {
            return true;
        }
    }
    false
}

/// `text` with the block: in place of the old one, or appended. The line endings of `text` stay, and the
/// block takes them.
fn with_block(text: &str) -> Result<String> {
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let lines: Vec<&str> = [BEGIN, HEADING, ""].into_iter().chain(TRIGGERS.trim().lines()).chain([END]).collect();
    let block = lines.join(eol);
    let mut updated = text.to_owned();
    if let Some(old) = find_block(text)? {
        updated.replace_range(old, &block);
        return Ok(updated);
    }
    if !updated.is_empty() {
        if !updated.ends_with('\n') {
            updated.push_str(eol);
        }
        updated.push_str(eol);
    }
    updated.push_str(&block);
    updated.push_str(eol);
    Ok(updated)
}

/// The bytes from the begin marker to the end marker. A marker is a line of its own. Fails on a marker with
/// no partner, out of order, or more than once.
fn find_block(text: &str) -> Result<Option<Range<usize>>> {
    let mut begins = Vec::new();
    let mut ends = Vec::new();
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let marker = line.trim_start_matches('\u{feff}').trim();
        if marker == BEGIN {
            begins.push(offset + line.find(BEGIN).unwrap_or_default());
        } else if marker == END {
            ends.push(offset + line.find(END).unwrap_or_default() + END.len());
        }
        offset += line.len();
    }
    match (begins.as_slice(), ends.as_slice()) {
        ([], []) => Ok(None),
        (&[begin], &[end]) if begin < end => Ok(Some(begin..end)),
        _ => bail!(
            "the knowledge base markers are broken: keep one `{BEGIN}` line followed by one `{END}` line, or remove both"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(root: &Path) -> String {
        std::fs::read_to_string(root.join(FILE)).unwrap()
    }

    #[test]
    fn creates_the_file_and_reruns_without_a_change() {
        let dir = tempfile::tempdir().unwrap();
        assert!(update(dir.path()).unwrap());
        let text = read(dir.path());
        assert!(text.starts_with(BEGIN) && text.ends_with(&format!("{END}\n")), "{text}");
        assert!(text.contains(TRIGGERS.trim()), "{text}");
        assert!(!update(dir.path()).unwrap());
        assert_eq!(read(dir.path()), text);
    }

    #[test]
    fn keeps_the_text_outside_the_markers() {
        let dir = tempfile::tempdir().unwrap();
        let before = format!("# Mine\n\n{BEGIN}\nold text\n{END}\n\nAfter, with no newline");
        std::fs::write(dir.path().join(FILE), &before).unwrap();
        assert!(update(dir.path()).unwrap());
        let text = read(dir.path());
        assert!(text.starts_with(&format!("# Mine\n\n{BEGIN}\n{HEADING}\n")), "{text}");
        assert!(text.ends_with(&format!("{END}\n\nAfter, with no newline")), "{text}");
        assert!(!text.contains("old text"), "{text}");
    }

    #[test]
    fn appends_after_a_blank_line() {
        let text = with_block("# Mine").unwrap();
        assert!(text.starts_with(&format!("# Mine\n\n{BEGIN}\n")), "{text}");
        assert!(!with_block("see `<!-- agent-knowledge:begin -->`\n").unwrap().is_empty(), "inline is no marker");
    }

    #[test]
    fn keeps_crlf_line_endings_and_a_byte_order_mark() {
        let text = with_block("\u{feff}# Mine\r\n").unwrap();
        assert!(text.starts_with("\u{feff}# Mine\r\n\r\n"), "{text:?}");
        assert_eq!(text.matches('\n').count(), text.matches("\r\n").count(), "{text:?}");
        assert_eq!(with_block(&text).unwrap(), text);

        let marked = format!("\u{feff}{BEGIN}\r\nold\r\n{END}\r\n");
        assert!(with_block(&marked).unwrap().starts_with(&format!("\u{feff}{BEGIN}\r\n")));
    }

    #[test]
    fn a_broken_or_doubled_marker_fails_and_changes_nothing() {
        for bad in [
            format!("{BEGIN}\n"),
            format!("{END}\n"),
            format!("{END}\n{BEGIN}\n"),
            format!("{BEGIN}\n{END}\n{BEGIN}\n{END}\n"),
            format!("{BEGIN}\n{BEGIN}\n{END}\n"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join(FILE), &bad).unwrap();
            let error = update(dir.path()).unwrap_err();
            assert!(format!("{error:#}").contains("markers are broken"), "{error:#}");
            assert_eq!(read(dir.path()), bad);
        }
    }

    #[test]
    fn writes_through_a_symlink() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("CLAUDE.md"), "# Mine\n").unwrap();
        std::os::unix::fs::symlink("CLAUDE.md", dir.path().join(FILE)).unwrap();
        assert!(update(dir.path()).unwrap());
        assert!(dir.path().join(FILE).is_symlink());
        assert!(std::fs::read_to_string(dir.path().join("CLAUDE.md")).unwrap().contains(BEGIN));
        assert_eq!(claude_md_note(dir.path()), None);
    }

    #[test]
    fn a_dangling_symlink_is_not_replaced() {
        let dir = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink("missing.md", dir.path().join(FILE)).unwrap();
        assert!(update(dir.path()).is_err());
        assert!(dir.path().join(FILE).is_symlink());
        assert!(!dir.path().join("missing.md").exists());
    }

    #[test]
    fn reports_a_claude_md_that_does_not_import_agents() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(claude_md_note(dir.path()), None, "no CLAUDE.md");
        let claude = dir.path().join("CLAUDE.md");
        for text in ["# Mine\n", "See `@AGENTS.md`.\n", "```\n@AGENTS.md\n```\n", "@AGENTS.mdx\n"] {
            std::fs::write(&claude, text).unwrap();
            assert!(claude_md_note(dir.path()).is_some(), "{text:?}");
            assert_eq!(std::fs::read_to_string(&claude).unwrap(), text, "never edited");
        }
        for text in ["@AGENTS.md\n", "Read @./AGENTS.md.\n"] {
            std::fs::write(&claude, text).unwrap();
            assert_eq!(claude_md_note(dir.path()), None, "{text:?}");
        }
    }
}
