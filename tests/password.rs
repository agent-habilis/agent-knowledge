mod common;

use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::Duration;

use agent_knowledge::sync;
use common::{Peer, WAIT, options, wait_for};
use habilis_network::protocol::{LockedMesh, LookupOpts, Mesh, MeshConfig, MeshName, Password, Seed};

const PASSWORD: &str = "correct-horse-battery";

/// The options of a test peer that gives `password`.
fn with_password(root: &Path, mesh: Option<String>, password: Option<&str>) -> sync::Options {
    sync::Options { password: password.map(|text| Password::new(text.to_owned())), ..options(root, mesh, None) }
}

/// Run `sync::run` until it fails or its mesh comes up, and return the error. Panics if the mesh comes up.
async fn join_error(options: sync::Options) -> anyhow::Error {
    let run = sync::run(options, |ready| panic!("joined {}", ready.mesh), |_| {}, std::future::pending());
    tokio::time::timeout(WAIT, run).await.expect("the join neither failed nor came up").unwrap_err()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_right_password_syncs_both_ways() {
    let share_dir = tempfile::tempdir().unwrap();
    let mount_dir = tempfile::tempdir().unwrap();
    std::fs::write(share_dir.path().join("start.md"), "from share").unwrap();

    let share = Peer::start_with(with_password(share_dir.path(), None, Some(PASSWORD)), |_| {}).await;
    let hash = share.ready.mesh.clone();
    assert!(hash.parse::<LockedMesh>().unwrap().requires_password(), "{hash}");
    assert!(!hash.contains(PASSWORD), "{hash}");
    let mount = Peer::start_with(with_password(mount_dir.path(), Some(hash), Some(PASSWORD)), |_| {}).await;

    wait_for(&mount_dir.path().join("start.md"), Some("from share")).await;
    std::fs::write(mount_dir.path().join("back.md"), "from mount").unwrap();
    wait_for(&share_dir.path().join("back.md"), Some("from mount")).await;

    mount.stop().await;
    share.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_or_wrong_password_does_not_join() {
    let share_dir = tempfile::tempdir().unwrap();
    let share = Peer::start_with(with_password(share_dir.path(), None, Some(PASSWORD)), |_| {}).await;

    let mount_dir = tempfile::tempdir().unwrap();
    let missing = join_error(with_password(mount_dir.path(), Some(share.ready.mesh.clone()), None)).await;
    assert!(missing.to_string().contains("password-protected"), "{missing}");
    let wrong = join_error(with_password(mount_dir.path(), Some(share.ready.mesh.clone()), Some("wrong"))).await;
    assert_eq!(wrong.to_string(), "wrong password");

    share.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_open_share_refuses_a_password() {
    let share_dir = tempfile::tempdir().unwrap();
    let share = Peer::start(share_dir.path(), None, None, |_| {}).await;

    let mount_dir = tempfile::tempdir().unwrap();
    let error = join_error(with_password(mount_dir.path(), Some(share.ready.mesh.clone()), Some(PASSWORD))).await;
    assert_eq!(error.to_string(), "this mesh has no password — drop --password");

    share.stop().await;
}

/// The hash of a share that `PASSWORD` protects. It is made on this machine, so no peer serves it.
fn protected_hash() -> String {
    let lookups = LookupOpts::public_preset();
    let config = MeshConfig::new(lookups.clone(), None, None, MeshConfig::default_transport(&lookups));
    let mut mesh = Mesh::try_new(Seed::new([7; 32]), MeshName::try_new("agent-knowledge").unwrap(), config).unwrap();
    mesh.set_password(Password::new(PASSWORD.to_owned()));
    mesh.to_string()
}

/// The `agent-knowledge` binary, with its session registry in `home`.
fn binary(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_agent-knowledge"));
    command
        .env("AGENT_KNOWLEDGE_HOME", home)
        .env("AGENT_KNOWLEDGE_SESSION", "password-test")
        .env_remove("CLAUDE_CODE_SESSION_ID")
        .env_remove("CODEX_THREAD_ID");
    command
}

/// Run `mount <protected hash>` with `flag`, and check that it fails with `message` before it makes the target.
fn assert_mount_refused(flag: Option<&str>, message: &str) {
    let home = tempfile::tempdir().unwrap();
    let target = home.path().join("target");
    let mut command = binary(home.path());
    command.arg("mount").arg(protected_hash()).arg(&target).args(flag);
    let Output { status, stderr, .. } = command.output().unwrap();
    let stderr = String::from_utf8_lossy(&stderr);
    assert!(!status.success(), "{flag:?} mounted");
    assert!(stderr.contains(message), "{flag:?}: {stderr}");
    assert!(!target.exists(), "{flag:?} made the target before the check");
}

#[test]
fn mount_refuses_a_bad_password_before_it_starts() {
    assert_mount_refused(None, "this share is password-protected — pass --password=<pw>");
    assert_mount_refused(Some("--password=wrong"), "wrong password");
    assert_mount_refused(Some("--password="), "password must not be empty");
    assert_mount_refused(Some("--password"), "--password needs an inline value: --password=<pw>");
}

/// A running `agent-knowledge` process. Threads drain its stdout and stderr, so a full pipe never blocks it.
struct Running {
    child: Child,
    lines: std::sync::mpsc::Receiver<String>,
    stdout: std::thread::JoinHandle<String>,
    stderr: std::thread::JoinHandle<String>,
}

impl Running {
    fn start(mut command: Command) -> Self {
        let mut child = command.env("RUST_LOG", "debug").stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        let (tx, lines) = std::sync::mpsc::channel();
        let out = child.stdout.take().unwrap();
        let stdout = std::thread::spawn(move || {
            let mut all = String::new();
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                all.push_str(&line);
                all.push('\n');
                let _ = tx.send(line);
            }
            all
        });
        let mut err = child.stderr.take().unwrap();
        let stderr = std::thread::spawn(move || {
            let mut all = String::new();
            let _ = err.read_to_string(&mut all);
            all
        });
        Self { child, lines, stdout, stderr }
    }

    /// Kill the process and return all that it wrote: stdout, then stderr.
    fn stop(mut self) -> String {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
        self.stdout.join().unwrap() + &self.stderr.join().unwrap()
    }
}

#[test]
fn the_password_is_not_in_the_output_at_debug() {
    let home = tempfile::tempdir().unwrap();
    let share_dir = tempfile::tempdir().unwrap();
    let mount_dir = home.path().join("mount");
    std::fs::write(share_dir.path().join("start.md"), "from share").unwrap();
    let flag = format!("--password={PASSWORD}");

    let mut share_command = binary(home.path());
    share_command.env("AGENT_KNOWLEDGE_SESSION", "share").arg("share").arg(share_dir.path()).arg(&flag);
    let share = Running::start(share_command);
    let hash = share.lines.recv_timeout(WAIT).expect("share printed no hash");
    let mut mount_command = binary(home.path());
    mount_command.env("AGENT_KNOWLEDGE_SESSION", "mount").arg("mount").arg(&hash).arg(&mount_dir).arg(&flag);
    let mount = Running::start(mount_command);

    let landed = mount_dir.join("start.md");
    let deadline = std::time::Instant::now() + WAIT;
    while std::fs::read_to_string(&landed).ok().as_deref() != Some("from share") {
        assert!(std::time::Instant::now() < deadline, "the file did not sync");
        std::thread::sleep(Duration::from_millis(200));
    }

    for (name, output) in [("share", share.stop()), ("mount", mount.stop())] {
        assert!(output.contains("DEBUG"), "{name} wrote no debug log, so the check proves nothing");
        assert!(!output.contains(PASSWORD), "{name} wrote the password:\n{output}");
    }
}
