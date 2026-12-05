use std::path::Path;
use std::process::{Command, Output};

use agent_knowledge::memory::{Claim, Kind, Memory};
use agent_knowledge::scan;

/// A concept that the write skill would produce, with every recommended field set.
fn concept(title: &str, body: &str) -> String {
    format!(
        "---\ntype: Note\ntitle: {title}\ndescription: \"About {title}.\"\n\
         generated: {{ by: test/agent, at: \"2026-12-05T10:00:00Z\" }}\n---\n\n# Summary\n\n{body}\n"
    )
}

fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// A valid bank: a root index that declares the version, one group, and 2 concepts that link to each other.
fn valid_bank(root: &Path) {
    write(root, "index.md", "---\nokf_version: \"0.2\"\n---\n\n* [Notes](notes/) - Notes.\n");
    write(root, "notes/index.md", "* [A](a.md) - A.\n* [B](b.md) - B.\n");
    write(root, "notes/a.md", &concept("A", "See [B](b.md)."));
    write(root, "notes/b.md", &concept("B", "See [A](a.md)."));
}

/// Run `agent-knowledge lint` in a session whose running memory is `bank`, or in a session with none.
fn lint(bank: Option<&Path>) -> Output {
    let home = tempfile::tempdir().unwrap();
    // The test process is alive, so the registry counts its entry as a running memory.
    let _claim = bank.map(|folder| {
        let memory = Memory { pid: std::process::id(), kind: Kind::Share, folder: folder.to_path_buf() };
        Claim::acquire(&home.path().join("sessions"), "lint-test", memory).unwrap()
    });
    Command::new(env!("CARGO_BIN_EXE_agent-knowledge"))
        .arg("lint")
        .env("AGENT_KNOWLEDGE_HOME", home.path())
        .env("AGENT_KNOWLEDGE_SESSION", "lint-test")
        .env_remove("CLAUDE_CODE_SESSION_ID")
        .env_remove("CODEX_THREAD_ID")
        .output()
        .unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn a_valid_bank_is_clean() {
    let bank = tempfile::tempdir().unwrap();
    valid_bank(bank.path());

    let output = lint(Some(bank.path()));

    assert!(output.status.success(), "{output:?}");
    assert_eq!(stdout(&output), "0 errors, 0 warnings, 0 info in 4 files\n");
}

#[test]
fn each_problem_names_its_file_and_an_error_fails() {
    let bank = tempfile::tempdir().unwrap();
    valid_bank(bank.path());
    write(bank.path(), "notes/untyped.md", "---\ntitle: Untyped\n---\n\nNo type.\n");
    write(bank.path(), "notes/broken.md", "---\ntype: Note\nThe frontmatter never closes.\n");
    write(bank.path(), "notes/a.md", &concept("A", "See [gone](gone.md)."));
    write(bank.path(), "notes/c.md", "---\ntype: Note\n---\n\nOnly a type.\n");
    write(bank.path(), "notes/b.md", &concept("B", "See [A](a.md#nowhere)."));

    let output = lint(Some(bank.path()));
    let report = stdout(&output);

    assert!(!output.status.success(), "{report}");
    assert!(report.contains("error notes/untyped.md missing required frontmatter field `type`"), "{report}");
    assert!(report.contains("error notes/broken.md unparseable concept document"), "{report}");
    assert!(report.contains("info notes/a.md link target does not resolve"), "{report}");
    assert!(report.contains("warning notes/c.md missing recommended frontmatter field `title`"), "{report}");
    assert!(report.contains("warning notes/b.md link anchor `#nowhere` does not match any heading"), "{report}");
    assert!(!report.contains(&*bank.path().to_string_lossy()), "a line names a full path:\n{report}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("not OKF v0.2 conformant"), "{output:?}");
}

#[test]
fn a_broken_link_alone_does_not_fail() {
    let bank = tempfile::tempdir().unwrap();
    valid_bank(bank.path());
    write(bank.path(), "notes/a.md", &concept("A", "See [gone](gone.md)."));

    let output = lint(Some(bank.path()));

    assert!(output.status.success(), "OKF v0.2 permits a broken link: {output:?}");
    assert!(stdout(&output).ends_with("0 errors, 0 warnings, 1 info in 4 files\n"), "{}", stdout(&output));
}

#[test]
fn hidden_files_are_not_checked_because_they_do_not_sync() {
    let bank = tempfile::tempdir().unwrap();
    valid_bank(bank.path());
    write(bank.path(), ".obsidian/notes.md", "no frontmatter at all\n");
    write(bank.path(), ".drafts/target.md", &concept("Target", "Local only."));
    write(bank.path(), "notes/a.md", &concept("A", "See [draft](../.drafts/target.md)."));

    let output = lint(Some(bank.path()));
    let report = stdout(&output);

    assert!(output.status.success(), "{report}");
    assert!(!report.contains(".obsidian"), "{report}");
    assert!(report.contains("info notes/a.md link target does not resolve"), "a peer has no hidden file:\n{report}");
}

#[test]
fn lint_does_not_change_the_bank() {
    let bank = tempfile::tempdir().unwrap();
    valid_bank(bank.path());
    write(bank.path(), "notes/untyped.md", "---\ntitle: Untyped\n---\n");
    let before = scan::scan(bank.path()).unwrap();

    lint(Some(bank.path()));

    assert_eq!(scan::scan(bank.path()).unwrap(), before);
}

#[test]
fn no_running_memory_is_a_clear_error() {
    let output = lint(None);

    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("no memory bank in this session"), "{output:?}");
}
