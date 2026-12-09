use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// A concept that the write skill would produce, with every recommended field set.
fn concept(title: &str, body: &str) -> String {
    format!(
        "---\ntype: Note\ntitle: {title}\ndescription: \"About {title}.\"\n\
         generated: {{ by: test/agent, at: \"2026-12-05T10:00:00Z\" }}\n---\n\n# Summary\n\n{body}\n"
    )
}

/// Every file under `root`, hidden ones too, with its bytes.
fn files(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                found.insert(path.clone(), std::fs::read(path).unwrap());
            }
        }
    }
    found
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

/// Run `agent-knowledge lint <bank>`.
fn lint(bank: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_agent-knowledge")).arg("lint").arg(bank).output().unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn a_valid_bank_is_clean() {
    let bank = tempfile::tempdir().unwrap();
    valid_bank(bank.path());

    let output = lint(bank.path());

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

    let output = lint(bank.path());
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

    let output = lint(bank.path());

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

    let output = lint(bank.path());
    let report = stdout(&output);

    assert!(output.status.success(), "{report}");
    assert!(!report.contains(".obsidian"), "{report}");
    assert!(report.contains("info notes/a.md link target does not resolve"), "a peer has no hidden file:\n{report}");
}

#[test]
fn files_that_agentignore_excludes_are_not_checked() {
    let bank = tempfile::tempdir().unwrap();
    valid_bank(bank.path());
    write(bank.path(), ".agentignore", "drafts/\n*.tmp.md\n");
    write(bank.path(), "drafts/x.md", "no frontmatter at all\n");
    write(bank.path(), "notes/y.tmp.md", "no frontmatter at all\n");

    let output = lint(bank.path());

    assert!(output.status.success(), "{output:?}");
    assert_eq!(stdout(&output), "0 errors, 0 warnings, 0 info in 4 files\n");
}

#[test]
fn a_synced_resource_file_counts_as_present() {
    let bank = tempfile::tempdir().unwrap();
    valid_bank(bank.path());
    let check = "---\ntype: Attested Computation\nattester: { resource: /scripts/check.py }\n---\n\nChecks.\n";
    write(bank.path(), "notes/check.md", check);
    write(bank.path(), "notes/gone.md", &check.replace("check.py", "gone.py"));
    write(bank.path(), "scripts/check.py", "print('ok')\n");

    let report = stdout(&lint(bank.path()));

    assert!(!report.contains("`/scripts/check.py` which does not exist"), "{report}");
    assert!(
        report.contains(
            "warning notes/gone.md `attester.resource` points to `/scripts/gone.py` which does not exist on disk"
        ),
        "a missing resource is still reported:\n{report}"
    );
    assert!(report.ends_with(" in 6 files\n"), "only .md files count:\n{report}");
}

#[test]
fn lint_does_not_change_the_bank() {
    let bank = tempfile::tempdir().unwrap();
    valid_bank(bank.path());
    write(bank.path(), "notes/untyped.md", "---\ntitle: Untyped\n---\n");
    let before = files(bank.path());

    lint(bank.path());

    assert_eq!(files(bank.path()), before);
}

#[test]
fn the_folder_argument_is_required() {
    let output = Command::new(env!("CARGO_BIN_EXE_agent-knowledge")).arg("lint").output().unwrap();

    assert!(!output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("required arguments were not provided"), "{output:?}");
}

#[test]
fn a_missing_folder_names_the_folder() {
    let parent = tempfile::tempdir().unwrap();
    let missing = parent.path().join("missing");

    let output = lint(&missing);

    assert!(!output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains(&*missing.to_string_lossy()), "{output:?}");
}
