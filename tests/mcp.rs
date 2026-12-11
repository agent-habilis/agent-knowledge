//! Two `agent-knowledge mcp` processes, driven over stdio as an agent harness would: one shares a folder,
//! the other mounts its hash, and a concept written through one is read through the other.

use std::path::Path;
use std::time::Duration;

use rmcp::model::{CallToolRequestParams, CallToolResult};
use rmcp::service::RunningService;
use rmcp::transport::{ConfigureCommandExt, TokioChildProcess};
use rmcp::{RoleClient, ServiceExt};
use serde_json::{Value, json};

const WAIT: Duration = Duration::from_secs(60);

type Client = RunningService<RoleClient, ()>;

async fn start(home: &Path) -> Client {
    let command = tokio::process::Command::new(env!("CARGO_BIN_EXE_agent-knowledge")).configure(|cmd| {
        cmd.arg("mcp").env("AGENT_KNOWLEDGE_HOME", home).env("AGENT_KNOWLEDGE_LOOKUP", "loopback");
    });
    ().serve(TokioChildProcess::new(command).unwrap()).await.unwrap()
}

async fn call(client: &Client, tool: &'static str, args: Value) -> CallToolResult {
    let Value::Object(args) = args else { panic!("tool arguments are an object") };
    client.call_tool(CallToolRequestParams::new(tool).with_arguments(args)).await.unwrap()
}

fn text(result: &CallToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|block| block.as_text())
        .map(|text| text.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Call `tool` until it succeeds and its text holds `want`.
async fn call_until(client: &Client, tool: &'static str, args: Value, want: &str) -> String {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let result = call(client, tool, args.clone()).await;
        let body = text(&result);
        if result.is_error != Some(true) && body.contains(want) {
            return body;
        }
        assert!(tokio::time::Instant::now() < deadline, "{tool} never returned {want:?}; last: {body}");
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

const CONCEPT: &str =
    "---\ntype: Decision\ntitle: Retry policy\ndescription: \"Retry twice.\"\n---\n\n# Summary\n\nRetry twice.\n";

#[tokio::test(flavor = "multi_thread")]
async fn a_concept_written_through_one_server_is_read_through_the_other() {
    let (home_a, home_b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let shared = tempfile::tempdir().unwrap();
    let mounted = tempfile::tempdir().unwrap();
    let target = mounted.path().join("bank");
    let alice = start(home_a.path()).await;
    let bob = start(home_b.path()).await;

    let info = alice.peer_info().expect("the server answered initialize");
    assert!(info.instructions.as_deref().unwrap_or_default().contains("memory bank"));
    let tools = alice.list_all_tools().await.unwrap();
    let mut names: Vec<&str> = tools.iter().map(|tool| tool.name.as_ref()).collect();
    names.sort_unstable();
    assert_eq!(names, ["delete", "lint", "list", "mount", "read", "rename", "share", "status", "stop", "write"]);

    let unbanked = call(&alice, "list", json!({})).await;
    assert_eq!(unbanked.is_error, Some(true), "no bank yet: {}", text(&unbanked));

    let shared_reply = call(&alice, "share", json!({"folder": shared.path(), "nickname": "alice"})).await;
    let body = text(&shared_reply);
    assert_ne!(shared_reply.is_error, Some(true), "{body}");
    let hash = body.lines().skip_while(|line| *line != "hash:").nth(1).expect("the share names its hash").to_owned();
    let again = call(&alice, "share", json!({"folder": shared.path()})).await;
    assert_eq!(again.is_error, Some(true), "one bank per session");

    let mount_reply = call(&bob, "mount", json!({"hash": hash, "target": target, "nickname": "bob"})).await;
    assert_ne!(mount_reply.is_error, Some(true), "{}", text(&mount_reply));

    let written = call(&alice, "write", json!({"path": "decisions/retry-policy.md", "content": CONCEPT})).await;
    assert_eq!(text(&written), "created decisions/retry-policy.md; peers get it in a few seconds");
    let bad = call(&alice, "write", json!({"path": "../escape.md", "content": CONCEPT})).await;
    assert_eq!(bad.is_error, Some(true));

    call_until(&bob, "read", json!({"path": "decisions/retry-policy.md"}), "Retry twice.").await;
    call_until(&bob, "read", json!({"path": "decisions/index.md"}), "* [Retry policy](retry-policy.md)").await;
    call_until(&bob, "list", json!({}), "\"Retry policy\"").await;
    call_until(&alice, "status", json!({}), "bob").await;

    let stopped = call(&bob, "stop", json!({})).await;
    assert!(text(&stopped).starts_with("stopped syncing"), "{}", text(&stopped));
    assert!(target.join("decisions/retry-policy.md").exists(), "the files stay after stop");

    alice.cancel().await.unwrap();
    bob.cancel().await.unwrap();
}
