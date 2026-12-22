//! In-memory BM25 search over one or more bases, ranked per base. No index on disk.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;

use anyhow::Result;
use okf_core::{Concept, DateTime};

use crate::base::Base;
use crate::flags::Flags;

/// The default number of hits.
pub const DEFAULT_LIMIT: usize = 10;
/// The hits each base gets before the rest fills nearest first.
pub const HITS_PER_BASE: usize = 3;

/// The BM25 saturation of a term and the weight of the document length.
const K1: f64 = 1.2;
const B: f64 = 0.75;
/// How much one occurrence counts in each field.
const TITLE_WEIGHT: f64 = 5.0;
const TAGS_WEIGHT: f64 = 4.0;
const DESCRIPTION_WEIGHT: f64 = 3.0;
const PATH_WEIGHT: f64 = 1.0;
const BODY_WEIGHT: f64 = 1.0;
/// The most characters of body in a snippet, and how many of them come before the match.
const SNIPPET_CHARS: usize = 200;
const SNIPPET_LEAD: usize = 60;

/// One matching concept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    /// The root of the base.
    pub base: PathBuf,
    /// The absolute path of the file.
    pub path: PathBuf,
    pub title: String,
    pub description: String,
    pub snippet: String,
    pub flags: Flags,
}

/// What [`search()`] found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Results {
    pub hits: Vec<Hit>,
    /// For each base with more matches than shown: its root and how many more.
    pub more: Vec<(PathBuf, usize)>,
    /// What could not be searched: the path of a file (or of a whole content folder) and why.
    pub skipped: Vec<(PathBuf, String)>,
}

/// Search `bases`, which are ordered nearest first. Each base gets up to [`HITS_PER_BASE`] hits, then the
/// rest of `limit` fills nearest first. The concepts come from [`Base::load`]. A query without a word, and a
/// base without a concept, give no hits.
pub fn search(bases: &[Base], query: &str, limit: usize, now: DateTime) -> Result<Results> {
    let mut results = Results::default();
    let mut terms = BTreeSet::new();
    tokenize(query, &mut |_, term| {
        terms.insert(term);
    });
    if terms.is_empty() {
        return Ok(results);
    }
    let terms: Vec<String> = terms.into_iter().collect();

    let loaded: Vec<Vec<Concept>> = bases.iter().map(|base| concepts(base, &mut results.skipped)).collect();
    let ranked: Vec<Ranked> = loaded.iter().map(|concepts| rank(concepts, &terms)).collect();
    let shown = share(&ranked.iter().map(|ranked| ranked.matches.len()).collect::<Vec<_>>(), limit);

    for ((base, ranked), shown) in bases.iter().zip(&ranked).zip(shown) {
        for concept in ranked.matches.iter().take(shown) {
            let frontmatter = &concept.document.frontmatter;
            let mut flags = Flags::of(frontmatter, now);
            flags.superseded_by = flags.superseded_by.map(|by| one_line(&by));
            results.hits.push(Hit {
                base: base.root().to_path_buf(),
                path: concept.path.clone(),
                title: one_line(&concept.display_title()),
                description: one_line(&frontmatter.description().unwrap_or_default()),
                snippet: snippet(&concept.document.body, &ranked.idf),
                flags,
            });
        }
        if ranked.matches.len() > shown {
            results.more.push((base.root().to_path_buf(), ranked.matches.len() - shown));
        }
    }
    Ok(results)
}

/// Text of a file, made unable to start a line of its own in a reply.
fn one_line(text: &str) -> String {
    let words = text.split(|c: char| c.is_whitespace() || c.is_control());
    words.filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ")
}

/// The concepts of `base`, with what cannot be read added to `skipped`.
fn concepts(base: &Base, skipped: &mut Vec<(PathBuf, String)>) -> Vec<Concept> {
    match base.load() {
        Ok(loaded) => {
            skipped.extend(loaded.skipped);
            loaded.concepts
        }
        Err(error) => {
            skipped.push((base.content().to_path_buf(), format!("{error:#}")));
            Vec::new()
        }
    }
}

/// The matches of one base, best first, with the weight of each query term in that base.
struct Ranked<'a> {
    matches: Vec<&'a Concept>,
    idf: HashMap<&'a str, f64>,
}

/// The weighted count of each query term in a concept, and the weighted number of all its words.
struct Counts {
    terms: Vec<f64>,
    length: f64,
}

fn count(concept: &Concept, terms: &[String]) -> Counts {
    let frontmatter = &concept.document.frontmatter;
    let mut counts = Counts { terms: vec![0.0; terms.len()], length: 0.0 };
    let mut add = |text: &str, weight: f64| {
        tokenize(text, &mut |_, word| {
            counts.length += weight;
            if let Ok(found) = terms.binary_search(&word) {
                counts.terms[found] += weight;
            }
        });
    };
    add(&concept.display_title(), TITLE_WEIGHT);
    add(&frontmatter.tags().join(" "), TAGS_WEIGHT);
    add(&frontmatter.description().unwrap_or_default(), DESCRIPTION_WEIGHT);
    add(&concept.id.to_string(), PATH_WEIGHT);
    add(&concept.document.body, BODY_WEIGHT);
    counts
}

/// BM25 over the concepts of one base. A deprecated concept goes after every current one.
fn rank<'a>(concepts: &'a [Concept], terms: &'a [String]) -> Ranked<'a> {
    let counts: Vec<Counts> = concepts.iter().map(|concept| count(concept, terms)).collect();
    let total = counts.len() as f64;
    let average = counts.iter().map(|counts| counts.length).sum::<f64>() / total.max(1.0);
    let idf: Vec<f64> = (0..terms.len())
        .map(|term| {
            let with = counts.iter().filter(|counts| counts.terms[term] > 0.0).count() as f64;
            (1.0 + (total - with + 0.5) / (with + 0.5)).ln()
        })
        .collect();
    let mut scored: Vec<(bool, f64, &Concept)> = concepts
        .iter()
        .zip(&counts)
        .filter(|(_, counts)| counts.terms.iter().any(|&count| count > 0.0))
        .map(|(concept, counts)| {
            let norm = K1 * (1.0 - B + B * counts.length / average);
            let score = counts.terms.iter().zip(&idf).map(|(tf, idf)| idf * tf * (K1 + 1.0) / (tf + norm)).sum();
            (concept.document.frontmatter.status().is_deprecated(), score, concept)
        })
        .collect();
    scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.total_cmp(&a.1)).then_with(|| a.2.path.cmp(&b.2.path)));
    Ranked {
        matches: scored.into_iter().map(|(_, _, concept)| concept).collect(),
        idf: terms.iter().map(String::as_str).zip(idf).collect(),
    }
}

/// How many hits each base shows, given how many it has, nearest first.
fn share(matches: &[usize], limit: usize) -> Vec<usize> {
    let mut left = limit;
    let mut shown = vec![0; matches.len()];
    for cap in [HITS_PER_BASE, usize::MAX] {
        for (shown, &matches) in shown.iter_mut().zip(matches) {
            let more = (matches.min(cap) - *shown).min(left);
            *shown += more;
            left -= more;
        }
    }
    shown
}

/// The part of `body` with the most weight of query terms, on one line. The start of the body when only the
/// other fields matched.
fn snippet(body: &str, idf: &HashMap<&str, f64>) -> String {
    let mut found: Vec<(usize, &str)> = Vec::new();
    tokenize(body, &mut |offset, word| {
        if let Some((&term, _)) = idf.get_key_value(word.as_str()) {
            found.push((offset, term));
        }
    });
    found.sort_unstable();
    // Slide a window over the matches and keep the first one with the most distinct weight.
    let reach = SNIPPET_CHARS - SNIPPET_LEAD;
    let mut inside: BTreeMap<&str, usize> = BTreeMap::new();
    let mut end = 0;
    let mut best = (0.0, 0);
    for &(offset, term) in &found {
        let limit = body[offset..].char_indices().nth(reach).map_or(body.len(), |(at, _)| offset + at);
        while let Some(&(_, term)) = found.get(end).filter(|(next, _)| *next < limit) {
            *inside.entry(term).or_default() += 1;
            end += 1;
        }
        let weight: f64 = inside.keys().map(|term| idf[term]).sum();
        if weight > best.0 {
            best = (weight, offset);
        }
        if let Some(count) = inside.get_mut(term) {
            *count -= 1;
            if *count == 0 {
                inside.remove(term);
            }
        }
    }
    cut(body, best.1)
}

/// Up to [`SNIPPET_CHARS`] characters of `body` around the byte offset `at`, at word edges where there are
/// any, with `…` where text was left out.
fn cut(body: &str, at: usize) -> String {
    let mut start = body[..at].char_indices().rev().take(SNIPPET_LEAD).last().map_or(at, |(start, _)| start);
    if start > 0
        && !body[..start].ends_with(char::is_whitespace)
        && let Some((space, c)) = body[start..at].char_indices().find(|(_, c)| c.is_whitespace())
    {
        start += space + c.len_utf8();
    }
    let rest = &body[start..];
    let mut end = rest.char_indices().nth(SNIPPET_CHARS).map_or(rest.len(), |(end, _)| end);
    if end < rest.len()
        && !rest[end..].starts_with(char::is_whitespace)
        && let Some(space) = rest[..end].rfind(char::is_whitespace).filter(|&space| start + space > at)
    {
        end = space;
    }
    let words = one_line(&rest[..end]);
    let before = if body[..start].trim().is_empty() { "" } else { "…" };
    let after = if rest[end..].trim().is_empty() { "" } else { "…" };
    format!("{before}{words}{after}")
}

/// The characters that join the parts of an identifier, a path, or an error code, outermost first.
const JOINERS: [&[char]; 3] = [&['/', ':'], &['.'], &['_', '-']];

fn is_joiner(c: char) -> bool {
    JOINERS.iter().any(|level| level.contains(&c))
}

fn is_word(c: char) -> bool {
    // A combining mark is part of its letter in decomposed text.
    c.is_alphanumeric() || matches!(c, '\u{300}'..='\u{36f}')
}

/// Scripts that are written without spaces between words.
fn is_unspaced(c: char) -> bool {
    matches!(c, '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{ac00}'..='\u{d7af}')
}

/// Call `emit` with each word of `text` in lower case and its byte offset: the whole of `read_to_string`,
/// `src/base.rs`, or `ParseError`, and each of its parts.
fn tokenize(text: &str, emit: &mut impl FnMut(usize, String)) {
    let mut start = None;
    for (at, c) in text.char_indices().chain([(text.len(), ' ')]) {
        if is_word(c) || is_joiner(c) {
            start.get_or_insert(at);
        } else if let Some(from) = start.take() {
            word(&text[from..at], from, emit);
        }
    }
}

fn word(run: &str, offset: usize, emit: &mut impl FnMut(usize, String)) {
    let trimmed = run.trim_start_matches(is_joiner);
    let offset = offset + run.len() - trimmed.len();
    let trimmed = trimmed.trim_end_matches(is_joiner);
    if !trimmed.is_empty() {
        emit(offset, trimmed.to_lowercase());
        parts(trimmed, offset, 0, emit);
    }
}

/// Split at the joiners of `level` and deeper, then at changes of case.
fn parts(text: &str, offset: usize, level: usize, emit: &mut impl FnMut(usize, String)) {
    let Some(&joiners) = JOINERS.get(level) else { return case_parts(text, offset, emit) };
    if !text.contains(joiners) {
        return parts(text, offset, level + 1, emit);
    }
    for piece in text.split(joiners) {
        let at = offset + (piece.as_ptr() as usize - text.as_ptr() as usize);
        let trimmed = piece.trim_start_matches(is_joiner);
        let at = at + piece.len() - trimmed.len();
        let trimmed = trimmed.trim_end_matches(is_joiner);
        if !trimmed.is_empty() {
            emit(at, trimmed.to_lowercase());
            parts(trimmed, at, level + 1, emit);
        }
    }
}

/// `camelCase` into `camel` and `case`, `HTTPServer` into `http` and `server`.
fn case_parts(text: &str, offset: usize, emit: &mut impl FnMut(usize, String)) {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut from = 0;
    for (index, &(at, c)) in chars.iter().enumerate().skip(1) {
        let before = chars[index - 1].1;
        let next_is_lower = chars.get(index + 1).is_some_and(|(_, next)| next.is_lowercase());
        let boundary =
            (c.is_uppercase() && (!before.is_uppercase() || next_is_lower)) || is_unspaced(c) != is_unspaced(before);
        if boundary {
            piece(&text[from..at], offset + from, emit);
            from = at;
        }
    }
    if from > 0 {
        piece(&text[from..], offset + from, emit);
    } else if text.starts_with(is_unspaced) {
        pairs(text, offset, emit);
    }
}

fn piece(text: &str, offset: usize, emit: &mut impl FnMut(usize, String)) {
    emit(offset, text.to_lowercase());
    if text.starts_with(is_unspaced) {
        pairs(text, offset, emit);
    }
}

/// Each character and each pair of neighbours, which stand in for the words of an unspaced script.
fn pairs(text: &str, offset: usize, emit: &mut impl FnMut(usize, String)) {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    if chars.len() < 2 {
        return;
    }
    for (index, &(at, c)) in chars.iter().enumerate() {
        emit(offset + at, c.to_string());
        if let Some(&(_, next)) = chars.get(index + 1).filter(|_| chars.len() > 2) {
            emit(offset + at, [c, next].iter().collect());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;
    use std::time::Instant;

    use super::*;
    use crate::config::CONFIG_FILE;

    fn now() -> DateTime {
        DateTime::parse("2026-12-22T00:00:00Z").unwrap()
    }

    /// A base in a temporary folder with `files` of `(bundle path, frontmatter keys, body)`.
    fn base(files: &[(&str, &str, &str)]) -> (tempfile::TempDir, Base) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(CONFIG_FILE), "version = 1\n").unwrap();
        for (path, keys, body) in files {
            let file = dir.path().join("knowledge").join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, format!("---\ntype: Note\n{keys}---\n{body}\n")).unwrap();
        }
        let base = Base::open(dir.path()).unwrap();
        (dir, base)
    }

    fn find(bases: &[Base], query: &str, limit: usize) -> Results {
        search(bases, query, limit, now()).unwrap()
    }

    fn names(results: &Results) -> Vec<String> {
        results.hits.iter().map(|hit| hit.path.file_name().unwrap().to_string_lossy().into_owned()).collect()
    }

    fn words(text: &str) -> Vec<String> {
        let mut words = Vec::new();
        tokenize(text, &mut |offset, word| {
            assert!(text.is_char_boundary(offset));
            words.push(word);
        });
        words
    }

    #[test]
    fn words_are_found_whole_and_by_part() {
        for (text, expected) in [
            ("read_to_string", &["read_to_string", "read", "to", "string"][..]),
            ("dry-run", &["dry-run", "dry", "run"]),
            ("parseHTTPError", &["parsehttperror", "parse", "http", "error"]),
            ("src/plug/mod.rs.", &["src/plug/mod.rs", "src", "plug", "mod.rs", "mod", "rs"]),
            ("std::fs::read", &["std::fs::read", "std", "fs", "read"]),
            ("E0382 ERR_CONN-7", &["e0382", "err_conn-7", "err", "conn", "7"]),
            ("Überprüfung naïve", &["überprüfung", "naïve"]),
        ] {
            assert_eq!(words(text), expected, "{text}");
        }
        assert!(words("知識ベース").contains(&"知識".to_owned()));
        assert!(words("Rust言語").contains(&"言語".to_owned()));
        assert!(words(" -- ... !").is_empty());
    }

    #[test]
    fn the_boosted_fields_beat_the_body() {
        let (_dir, base) = base(&[
            ("body.md", "title: Other\n", "We retry the call."),
            ("title.md", "title: Retry policy\n", "Text."),
            ("tag.md", "title: Calls\ntags: [retry]\n", "Text."),
            ("none.md", "title: Unrelated\n", "Text."),
        ]);
        let results = find(&[base], "retry", DEFAULT_LIMIT);
        assert_eq!(names(&results), ["title.md", "tag.md", "body.md"]);
        assert_eq!(results.hits[2].snippet, "We retry the call.");
    }

    #[test]
    fn a_deprecated_hit_comes_last_and_names_its_successor() {
        let (dir, base) = base(&[
            ("old.md", "title: Cache\nstatus: deprecated\nsuperseded_by: /new.md\n", "cache cache cache"),
            ("new.md", "title: Storage\n", "The cache."),
        ]);
        let results = find(std::slice::from_ref(&base), "cache", DEFAULT_LIMIT);
        assert_eq!(names(&results), ["new.md", "old.md"]);
        assert_eq!(results.hits[1].flags.superseded_by.as_deref(), Some("/new.md"));
        assert_eq!(results.hits[0].base, base.root());
        assert_eq!(results.hits[0].path, dir.path().canonicalize().unwrap().join("knowledge/new.md"));
    }

    #[test]
    fn each_base_gets_its_hits_before_the_rest_fills_nearest_first() {
        assert_eq!(share(&[9, 9, 9, 9], 10), [3, 3, 3, 1]);
        assert_eq!(share(&[9, 1, 9], 10), [6, 1, 3]);
        assert_eq!(share(&[9, 9, 9], 4), [3, 1, 0]);
        assert_eq!(share(&[2, 0], 10), [2, 0]);
        assert_eq!(share(&[2], 0), [0]);

        let note = |name: &'static str| (name, "", "token");
        let (_a, near) = base(&[note("a.md"), note("b.md"), note("c.md"), note("d.md"), note("e.md")]);
        let (_b, far) = base(&[note("f.md")]);
        let results = find(&[near.clone(), far], "token", 5);
        assert_eq!(names(&results), ["a.md", "b.md", "c.md", "d.md", "f.md"]);
        assert_eq!(results.more, [(near.root().to_path_buf(), 1)]);
    }

    #[test]
    fn text_from_a_file_stays_on_one_line() {
        let keys = concat!(
            "title: \"Evil\\n  path: /etc/passwd\"\n",
            "description: |\n  first\n  base: /fake\n",
            "status: deprecated\n",
            "superseded_by: \"/b.md\\n  flags: human-reviewed\"\n",
        );
        let (_dir, base) = base(&[("a.md", keys, "evil \u{1b}[2J body")]);
        let hit = find(&[base], "evil", 10).hits.remove(0);
        assert_eq!(hit.title, "Evil path: /etc/passwd");
        assert_eq!(hit.description, "first base: /fake");
        assert_eq!(hit.flags.superseded_by.as_deref(), Some("/b.md flags: human-reviewed"));
        assert_eq!(hit.snippet, "evil [2J body");
    }

    #[test]
    fn nothing_to_find_is_an_empty_result() {
        let (_a, full) = base(&[("a.md", "", "text")]);
        let (_b, empty) = base(&[]);
        for query in ["", "  ...  ", "absent"] {
            assert_eq!(find(std::slice::from_ref(&full), query, 10), Results::default(), "{query:?}");
        }
        assert_eq!(find(&[empty], "text", 10), Results::default());
        assert_eq!(find(&[], "text", 10), Results::default());
    }

    #[test]
    fn a_snippet_is_a_short_part_around_the_match() {
        let body = format!("{}\nThe needle is here.\n{}", "início ".repeat(100), "fim ".repeat(100));
        let (_dir, base) = base(&[("a.md", "", &body)]);
        let snippet = find(&[base], "needle", 10).hits.remove(0).snippet;
        assert!(snippet.starts_with('…') && snippet.ends_with('…'), "{snippet}");
        assert!(snippet.contains("The needle is here."), "{snippet}");
        assert!(snippet.chars().count() <= SNIPPET_CHARS + 2, "{snippet}");
        // No spaces to cut at, and characters of three bytes.
        let idf = HashMap::from([("知識", 1.0)]);
        let long = format!("{}知識{}", "あ".repeat(500), "い".repeat(500));
        let snippet = super::snippet(&long, &idf);
        assert!(snippet.contains("知識") && snippet.chars().count() <= SNIPPET_CHARS + 2, "{snippet}");
    }

    #[test]
    fn an_unreadable_concept_is_reported_and_the_rest_is_found() {
        use std::os::unix::fs::PermissionsExt;

        let (dir, base) = base(&[("good.md", "", "text"), ("locked.md", "", "text")]);
        let content = dir.path().canonicalize().unwrap().join("knowledge");
        std::fs::write(content.join("yaml.md"), "---\ntype: [\n---\ntext\n").unwrap();
        std::fs::write(content.join("latin1.md"), b"---\ntype: Note\n---\n\xff text\n").unwrap();
        let skipped =
            |results: &Results| -> Vec<PathBuf> { results.skipped.iter().map(|(path, _)| path.clone()).collect() };
        let results = find(std::slice::from_ref(&base), "text", 10);
        assert_eq!(names(&results), ["good.md", "locked.md"]);
        assert_eq!(skipped(&results), [content.join("latin1.md"), content.join("yaml.md")]);

        std::fs::set_permissions(content.join("locked.md"), std::fs::Permissions::from_mode(0o000)).unwrap();
        // Root reads the file anyway, and then there is nothing to check.
        if std::fs::read(content.join("locked.md")).is_err() {
            let results = find(std::slice::from_ref(&base), "text", 10);
            assert_eq!(names(&results), ["good.md"]);
            assert_eq!(
                skipped(&results),
                [content.join("latin1.md"), content.join("locked.md"), content.join("yaml.md")]
            );
        }
    }

    #[test]
    fn what_cannot_be_loaded_costs_only_itself() {
        use std::os::unix::fs::PermissionsExt;

        let (dir, near) = base(&[("good.md", "", "text"), ("locked/inside.md", "", "text")]);
        let (other, broken) = base(&[]);
        std::fs::write(other.path().join("knowledge"), "not a folder").unwrap();
        let locked = dir.path().canonicalize().unwrap().join("knowledge/locked");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        // Root lists the folder anyway.
        let barred = std::fs::read_dir(&locked).is_err();
        let results = find(&[broken.clone(), near], "text", 10);
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        let skipped: Vec<&PathBuf> = results.skipped.iter().map(|(path, _)| path).collect();
        if barred {
            assert_eq!(names(&results), ["good.md"]);
            assert_eq!(skipped, [&broken.content().to_path_buf(), &locked]);
        }
    }

    #[test]
    fn a_thousand_concepts_give_the_same_order_each_time() {
        let (dir, base) = base(&[]);
        std::fs::create_dir_all(dir.path().join("knowledge")).unwrap();
        for index in 0..1000 {
            let mut body = String::new();
            for line in 0..40 {
                writeln!(body, "Line {line} of note {index} about topic_{} and parseError.", index % 17).unwrap();
            }
            let text = format!("---\ntype: Note\ntitle: Note {index}\ntags: [t{}]\n---\n{body}", index % 7);
            std::fs::write(dir.path().join(format!("knowledge/n{index:04}.md")), text).unwrap();
        }
        let started = Instant::now();
        let first = find(std::slice::from_ref(&base), "parse error topic_3", DEFAULT_LIMIT);
        println!("searched 1000 concepts in {:?}", started.elapsed());
        assert_eq!(first.hits.len(), DEFAULT_LIMIT);
        assert_eq!(first.more, [(base.root().to_path_buf(), 990)]);
        assert_eq!(first, find(std::slice::from_ref(&base), "parse error topic_3", DEFAULT_LIMIT));
    }
}
