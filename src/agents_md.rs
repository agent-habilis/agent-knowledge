//! The marked block in `AGENTS.md`, and the text it shares with the server instructions.

use std::io;
use std::ops::Range;
use std::path::{Component, Path};

use anyhow::{Context, Result, bail};

use crate::base::{create_atomic, write_atomic};
use crate::text;

/// When to search and write. The one source for the `AGENTS.md` block and the server instructions.
pub const TRIGGERS: &str = include_str!("triggers.md");

const FILE: &str = "AGENTS.md";
const BEGIN: &str = "<!-- agent-knowledge:begin -->";
const END: &str = "<!-- agent-knowledge:end -->";
const HEADING: &str = "## Project knowledge base";

/// What [`update()`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Update {
    Written,
    Unchanged,
    /// The file was left alone; the note for the user names where it leads and what to add by hand.
    Refused(String),
}

/// Put the marked block in the `AGENTS.md` of the base folder `root`; text outside the markers stays.
/// `content` is the `path` of the config of the base, which [`crate::config::Config`] has checked. A
/// symlinked `AGENTS.md` is written at its target only when that is inside `root`: a repository must not
/// make `init` write elsewhere.
pub fn update(root: &Path, content: &Path) -> Result<Update> {
    let content = shown(content);
    let link = root.join(FILE);
    let target = if link.is_symlink() {
        let root = root.canonicalize().with_context(|| format!("cannot open {}", root.display()))?;
        match link.canonicalize() {
            Ok(target) if target.starts_with(&root) => target,
            Ok(target) => return refused(&link, &target, "outside the folder of the base", &content),
            Err(_) => {
                let target = std::fs::read_link(&link).with_context(|| format!("cannot read {}", link.display()))?;
                return refused(&link, &target, "a file that cannot be opened", &content);
            }
        }
    } else {
        link.clone()
    };
    let text = match std::fs::read_to_string(&target) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            create_atomic(&target, &with_block("", &content)?)?;
            return Ok(Update::Written);
        }
        Err(error) => return Err(error).with_context(|| format!("cannot read {}", link.display())),
    };
    let updated = with_block(&text, &content).with_context(|| format!("cannot edit {}", link.display()))?;
    if updated == text {
        return Ok(Update::Unchanged);
    }
    write_atomic(&target, &updated)?;
    Ok(Update::Written)
}

/// The folder names of `content` joined with `/`, so `./docs/kb/` reads `docs/kb`.
fn shown(content: &Path) -> String {
    let names: Vec<_> = content
        .components()
        .filter_map(|part| match part {
            Component::Normal(name) => Some(name.to_string_lossy()),
            _ => None,
        })
        .collect();
    names.join("/")
}

/// Where the notes are and how to use them: the part of the block that is not in the server instructions.
fn guide(content: &str) -> [String; 3] {
    [
        format!(
            "The notes are Markdown files in `{content}/`. Use the agent-knowledge MCP tools: `search`, `read`, \
             `write`, `lint`. Without them, start at `{content}/index.md`."
        ),
        String::new(),
        "You may edit a note directly; run `lint` with `fix` afterwards. Never edit an `index.md`: it is generated."
            .to_owned(),
    ]
}

fn refused(link: &Path, target: &Path, why: &str, content: &str) -> Result<Update> {
    Ok(Update::Refused(format!(
        "{} is a symlink to {}, {why}, so it was not changed. Add these lines by hand to the file that your agents read:\n{}",
        text::path(link),
        text::path(target),
        with_block("", content)?
    )))
}

/// A note for the user when `CLAUDE.md` is a separate file that does not import `@AGENTS.md`. Never edits it.
pub fn claude_md_note(root: &Path) -> Option<String> {
    let claude = root.join("CLAUDE.md");
    let resolved = claude.canonicalize().ok()?;
    if root.join(FILE).canonicalize().is_ok_and(|agents| agents == resolved) {
        return None;
    }
    let path = text::path(&claude);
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
fn with_block(text: &str, content: &str) -> Result<String> {
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let guide = guide(content);
    let lines: Vec<&str> = [BEGIN, HEADING, ""]
        .into_iter()
        .chain(guide.iter().map(String::as_str))
        .chain([""])
        .chain(TRIGGERS.trim().lines())
        .chain([END])
        .collect();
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
        assert_eq!(update(dir.path(), Path::new("knowledge")).unwrap(), Update::Written);
        let text = read(dir.path());
        assert!(text.starts_with(BEGIN) && text.ends_with(&format!("{END}\n")), "{text}");
        assert!(text.contains(TRIGGERS.trim()), "{text}");
        assert_eq!(update(dir.path(), Path::new("knowledge")).unwrap(), Update::Unchanged);
        assert_eq!(read(dir.path()), text);
    }

    #[test]
    fn keeps_the_text_outside_the_markers() {
        let dir = tempfile::tempdir().unwrap();
        let before = format!("# Mine\n\n{BEGIN}\nold text\n{END}\n\nAfter, with no newline");
        std::fs::write(dir.path().join(FILE), &before).unwrap();
        assert_eq!(update(dir.path(), Path::new("knowledge")).unwrap(), Update::Written);
        let text = read(dir.path());
        assert!(text.starts_with(&format!("# Mine\n\n{BEGIN}\n{HEADING}\n")), "{text}");
        assert!(text.ends_with(&format!("{END}\n\nAfter, with no newline")), "{text}");
        assert!(!text.contains("old text"), "{text}");
    }

    #[test]
    fn appends_after_a_blank_line() {
        let text = with_block("# Mine", "knowledge").unwrap();
        assert!(text.starts_with(&format!("# Mine\n\n{BEGIN}\n")), "{text}");
        assert!(
            !with_block("see `<!-- agent-knowledge:begin -->`\n", "knowledge").unwrap().is_empty(),
            "inline is no marker"
        );
    }

    #[test]
    fn keeps_crlf_line_endings_and_a_byte_order_mark() {
        let text = with_block("\u{feff}# Mine\r\n", "knowledge").unwrap();
        assert!(text.starts_with("\u{feff}# Mine\r\n\r\n"), "{text:?}");
        assert_eq!(text.matches('\n').count(), text.matches("\r\n").count(), "{text:?}");
        assert_eq!(with_block(&text, "knowledge").unwrap(), text);

        let marked = format!("\u{feff}{BEGIN}\r\nold\r\n{END}\r\n");
        assert!(with_block(&marked, "knowledge").unwrap().starts_with(&format!("\u{feff}{BEGIN}\r\n")));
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
            let error = update(dir.path(), Path::new("knowledge")).unwrap_err();
            assert!(format!("{error:#}").contains("markers are broken"), "{error:#}");
            assert_eq!(read(dir.path()), bad);
        }
    }

    #[test]
    fn writes_through_a_symlink_that_stays_inside() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("CLAUDE.md"), "# Mine\n").unwrap();
        std::os::unix::fs::symlink("CLAUDE.md", dir.path().join(FILE)).unwrap();
        assert_eq!(update(dir.path(), Path::new("knowledge")).unwrap(), Update::Written);
        assert!(dir.path().join(FILE).is_symlink());
        assert!(std::fs::read_to_string(dir.path().join("CLAUDE.md")).unwrap().contains(BEGIN));
        assert_eq!(claude_md_note(dir.path()), None);
    }

    #[test]
    fn a_symlink_that_leaves_the_base_or_dangles_is_not_written() {
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("rc"), "mine\n").unwrap();
        for target in [outside.path().join("rc"), outside.path().join("missing"), "missing.md".into()] {
            let dir = tempfile::tempdir().unwrap();
            std::os::unix::fs::symlink(&target, dir.path().join(FILE)).unwrap();
            let Update::Refused(note) = update(dir.path(), Path::new("knowledge")).unwrap() else {
                panic!("{target:?} was written")
            };
            assert!(note.contains(target.file_name().unwrap().to_str().unwrap()), "{note}");
            assert!(note.contains(BEGIN) && note.contains(END), "{note}");
            assert!(dir.path().join(FILE).is_symlink());
            assert!(!dir.path().join("missing.md").exists());
        }
        assert_eq!(std::fs::read_to_string(outside.path().join("rc")).unwrap(), "mine\n");
        assert!(!outside.path().join("missing").exists());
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
