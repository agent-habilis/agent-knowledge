//! Text from a repository, made safe to put in a line of a reply: it must not forge a line of its own.

use std::path::Path;

/// `text` with every control character and line separator as a space.
pub fn line(text: &str) -> String {
    text.chars().map(|c| if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') { ' ' } else { c }).collect()
}

/// [`line()`] of a path.
pub fn path(path: &Path) -> String {
    line(&path.to_string_lossy())
}

/// `text` as one line with single spaces, cut to `max` characters.
pub fn short(text: &str, max: usize) -> String {
    let line = line(text).split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= max {
        return line;
    }
    line.chars().take(max.saturating_sub(1)).chain(['…']).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_text_makes_a_second_line() {
        assert_eq!(line("a\r\nb\u{2028}c  d"), "a  b c  d");
        assert_eq!(short(" a\n\n b\tc ", 80), "a b c");
        assert_eq!(short("abcdef", 4), "abc…");
    }
}
