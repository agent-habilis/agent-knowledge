use std::path::Path;

use agent_knowledge::plug::{self, Agent, Bin, Homes, Integration};
use serde_json::Value;

fn env_from(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let pairs: Vec<(String, String)> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    move |key| pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
}

fn homes(home: &Path) -> Homes {
    Homes::from_env(env_from(&[("HOME", home.to_str().unwrap())])).unwrap()
}

fn bin() -> Bin {
    Bin::new(Path::new("/opt/homebrew/bin/agent-knowledge")).unwrap()
}

fn tools() -> Vec<String> {
    agent_knowledge::mcp::tool_names()
}

fn json(path: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn detects_an_agent_by_its_folder() {
    let home = tempfile::tempdir().unwrap();
    let homes = homes(home.path());
    assert!(Agent::ALL.iter().all(|&agent| !homes.detected(agent)));
    std::fs::create_dir_all(home.path().join(".codex")).unwrap();
    std::fs::create_dir_all(home.path().join(".pi/agent")).unwrap();
    assert_eq!(plug::selected(&[], |agent| homes.detected(agent)), [Agent::Codex, Agent::Pi]);
    assert_eq!(plug::selected(&[Agent::Agy, Agent::Agy], |_| false), [Agent::Agy]);
}

#[test]
fn the_config_folder_vars_move_each_agent() {
    let home = tempfile::tempdir().unwrap();
    let moved = Homes::from_env(env_from(&[
        ("HOME", home.path().to_str().unwrap()),
        ("CLAUDE_CONFIG_DIR", "/c"),
        ("CODEX_HOME", "/x"),
        ("PI_CODING_AGENT_DIR", "/p"),
    ]))
    .unwrap();
    assert_eq!(moved.integration(Agent::ClaudeCode), Integration::Json("/c/.claude.json".into()));
    assert_eq!(moved.integration(Agent::Codex), Integration::Toml("/x/config.toml".into()));
    assert_eq!(moved.integration(Agent::Pi), Integration::PiExtension("/p/extensions/agent-knowledge".into()));
    assert_eq!(homes(home.path()).integration(Agent::ClaudeCode), Integration::Json(home.path().join(".claude.json")));
}

#[test]
fn a_json_entry_keeps_the_rest_of_the_file_and_comes_out_clean() {
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join(".claude.json");
    let before = r#"{"theme": "dark", "mcpServers": {"other": {"command": "x"}, "agent-knowledge": {"command": "/old", "env": {"A": "1"}}}}"#;
    std::fs::write(&file, before).unwrap();
    let integration = homes(home.path()).integration(Agent::ClaudeCode);
    integration.install(&bin(), &tools()).unwrap();
    integration.install(&bin(), &tools()).unwrap();
    let config = json(&file);
    assert_eq!(config["theme"], "dark");
    assert_eq!(config["mcpServers"]["other"]["command"], "x");
    let entry = &config["mcpServers"]["agent-knowledge"];
    assert_eq!(entry["command"], "/opt/homebrew/bin/agent-knowledge");
    assert_eq!(entry["args"], serde_json::json!(["mcp"]));
    assert_eq!(entry["env"]["A"], "1", "a user's own key stays");

    assert!(integration.remove().unwrap());
    let config = json(&file);
    assert!(config["mcpServers"].get("agent-knowledge").is_none());
    assert_eq!(config["mcpServers"]["other"]["command"], "x");
    assert!(!integration.remove().unwrap(), "nothing left to remove");
}

#[test]
fn a_toml_entry_is_a_table_of_its_own() {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(home.path().join(".codex")).unwrap();
    let file = home.path().join(".codex/config.toml");
    std::fs::write(&file, "# mine\nmodel = \"o5\"\n").unwrap();
    let integration = homes(home.path()).integration(Agent::Codex);
    integration.install(&bin(), &tools()).unwrap();
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.starts_with("# mine\nmodel = \"o5\"\n"), "{text}");
    assert!(
        text.contains(
            "[mcp_servers.agent-knowledge]\ncommand = \"/opt/homebrew/bin/agent-knowledge\"\nargs = [\"mcp\"]"
        ),
        "{text}"
    );
    assert!(!text.contains("[mcp_servers]\n"), "{text}");
    assert!(integration.remove().unwrap());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "# mine\nmodel = \"o5\"\n");
}

#[test]
fn agy_gets_a_plugin_and_a_grant_per_tool() {
    let home = tempfile::tempdir().unwrap();
    let settings = home.path().join(".gemini/antigravity-cli/settings.json");
    std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
    let stale = r#"{"permissions": {"allow": ["command(ls)", "mcp(agent-knowledge_agent-knowledge/share)"]}}"#;
    std::fs::write(&settings, stale).unwrap();
    let integration = homes(home.path()).integration(Agent::Agy);
    integration.install(&bin(), &tools()).unwrap();
    let plugin = home.path().join(".gemini/config/plugins/agent-knowledge");
    let mcp = json(&plugin.join("mcp_config.json"));
    assert_eq!(mcp["mcpServers"]["agent-knowledge"]["command"], "/opt/homebrew/bin/agent-knowledge");
    assert!(plugin.join("plugin.json").is_file());
    assert_eq!(
        json(&settings)["permissions"]["allow"],
        serde_json::json!([
            "command(ls)",
            "mcp(agent-knowledge_agent-knowledge/init)",
            "mcp(agent-knowledge_agent-knowledge/search)",
            "mcp(agent-knowledge_agent-knowledge/read)",
            "mcp(agent-knowledge_agent-knowledge/write)",
            "mcp(agent-knowledge_agent-knowledge/lint)"
        ])
    );
    assert!(integration.remove().unwrap());
    assert!(!plugin.exists());
    assert_eq!(json(&settings)["permissions"]["allow"], serde_json::json!(["command(ls)"]));
}

#[test]
fn pi_gets_an_extension_that_names_the_binary() {
    let home = tempfile::tempdir().unwrap();
    let integration = homes(home.path()).integration(Agent::Pi);
    integration.install(&bin(), &tools()).unwrap();
    let source = std::fs::read_to_string(home.path().join(".pi/agent/extensions/agent-knowledge/index.ts")).unwrap();
    assert!(source.contains("const BIN = '/opt/homebrew/bin/agent-knowledge';"), "{source}");
    assert!(source.contains("registerMcpServer('agent-knowledge'"));
    assert!(integration.remove().unwrap());
    assert!(!home.path().join(".pi/agent/extensions/agent-knowledge").exists());
}

#[test]
fn plug_removes_every_skill_of_older_versions() {
    let home = tempfile::tempdir().unwrap();
    let homes = homes(home.path());
    let retired = ["share", "mount", "status", "read", "write", "lint"].map(|name| format!("knowledge-{name}"));
    for (agent, folder) in
        [(Agent::ClaudeCode, ".claude/skills"), (Agent::Codex, ".codex/skills"), (Agent::Pi, ".pi/agent/skills")]
    {
        let skills = home.path().join(folder);
        for name in retired.iter().map(String::as_str).chain(["someone-elses"]) {
            std::fs::create_dir_all(skills.join(name)).unwrap();
            std::fs::write(skills.join(name).join("SKILL.md"), "x").unwrap();
        }
        assert_eq!(homes.remove_retired_skills(agent).unwrap(), retired.len());
        assert!(retired.iter().all(|name| !skills.join(name).exists()), "{folder}");
        assert!(skills.join("someone-elses").exists());
        assert_eq!(homes.remove_retired_skills(agent).unwrap(), 0);
    }
    assert_eq!(homes.remove_retired_skills(Agent::ClaudeDesktop).unwrap(), 0);
}

#[test]
fn a_binary_path_that_needs_escaping_is_refused() {
    assert!(Bin::new(Path::new("relative/agent-knowledge")).is_err());
    assert!(Bin::new(Path::new("/odd'path/agent-knowledge")).is_err());
    assert!(Bin::new(Path::new("/usr/local/bin/agent-knowledge")).is_ok());
}

#[test]
fn an_inline_mcp_servers_table_keeps_its_entries() {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(home.path().join(".codex")).unwrap();
    let file = home.path().join(".codex/config.toml");
    std::fs::write(&file, "mcp_servers = { other = { command = \"x\" } }\n").unwrap();
    let integration = homes(home.path()).integration(Agent::Codex);
    integration.install(&bin(), &tools()).unwrap();
    let doc: toml_edit::DocumentMut = std::fs::read_to_string(&file).unwrap().parse().unwrap();
    assert_eq!(doc["mcp_servers"]["other"]["command"].as_str(), Some("x"));
    assert_eq!(doc["mcp_servers"]["agent-knowledge"]["command"].as_str(), Some("/opt/homebrew/bin/agent-knowledge"));
    assert!(integration.remove().unwrap());
}

#[test]
fn a_dangling_config_symlink_is_not_replaced() {
    let home = tempfile::tempdir().unwrap();
    let link = home.path().join(".claude.json");
    std::os::unix::fs::symlink(home.path().join("dotfiles/claude.json"), &link).unwrap();
    let integration = homes(home.path()).integration(Agent::ClaudeCode);
    assert!(integration.install(&bin(), &tools()).is_err());
    assert!(link.is_symlink(), "the link stays");
}
