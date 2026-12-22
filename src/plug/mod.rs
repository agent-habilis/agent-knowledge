//! `plug` and `unplug`: register the `agent-knowledge mcp` server with each agent harness, or take it out.
//!
//! Each harness keeps its own config: an entry in a JSON or TOML file (Claude Code, Codex, Claude Desktop), a
//! plugin folder (agy, which also needs a grant per tool so it does not ask before each call), or an extension
//! (pi, which reads no MCP config). `plug` writes only our entry and keeps every other key; it is safe to run
//! again, and it refreshes an entry whose binary moved. It also removes the skills that older versions copied.

use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde_json::{Map, Value, json};
use toml_edit::{Array, DocumentMut, InlineTable, Item, Table, value};

/// The name of our entry in every config.
const SERVER: &str = "agent-knowledge";
const BIN_PLACEHOLDER: &str = "{{AGENT_KNOWLEDGE_BIN}}";
const PI_EXTENSION: &str = include_str!("pi/index.ts");
const AGY_PLUGIN_JSON: &str = include_str!("agy/plugin.json");
const AGY_MCP_CONFIG: &str = include_str!("agy/mcp_config.json");
/// agy names a plugin's server `<plugin folder>_<server>`.
const AGY_SERVER: &str = "agent-knowledge_agent-knowledge";
/// The skills that versions before the MCP server copied into each agent.
const RETIRED_SKILLS: [&str; 6] =
    ["knowledge-share", "knowledge-mount", "knowledge-read", "knowledge-write", "knowledge-status", "knowledge-lint"];

/// An agent harness that `plug` can register the server with. The names match the `plug` of agent-gossip.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Agent {
    #[value(name = "claude-code", alias = "claude")]
    ClaudeCode,
    Codex,
    Agy,
    #[value(name = "claude-desktop")]
    ClaudeDesktop,
    Pi,
}

impl Agent {
    pub const ALL: [Agent; 5] = [Agent::ClaudeCode, Agent::Codex, Agent::Agy, Agent::ClaudeDesktop, Agent::Pi];

    pub fn label(self) -> &'static str {
        match self {
            Agent::ClaudeCode => "claude-code",
            Agent::Codex => "codex",
            Agent::Agy => "agy",
            Agent::ClaudeDesktop => "claude-desktop",
            Agent::Pi => "pi",
        }
    }
}

/// Where each harness keeps what `plug` writes, resolved from the environment once.
pub struct Homes {
    home: PathBuf,
    claude: Option<PathBuf>,
    codex: Option<PathBuf>,
    pi: Option<PathBuf>,
}

impl Homes {
    /// `env` reads an environment variable, so tests resolve paths without touching the process environment.
    pub fn from_env(env: impl Fn(&str) -> Option<String>) -> Result<Self> {
        let set = |key: &str| env(key).filter(|value| !value.is_empty()).map(PathBuf::from);
        let Some(home) = set("HOME") else { bail!("HOME is not set") };
        Ok(Self { home, claude: set("CLAUDE_CONFIG_DIR"), codex: set("CODEX_HOME"), pi: set("PI_CODING_AGENT_DIR") })
    }

    /// The agent's own folder. It exists when the agent is on this machine.
    fn agent_dir(&self, agent: Agent) -> PathBuf {
        match agent {
            Agent::ClaudeCode => self.claude.clone().unwrap_or_else(|| self.home.join(".claude")),
            Agent::Codex => self.codex.clone().unwrap_or_else(|| self.home.join(".codex")),
            Agent::Agy => self.home.join(".gemini/antigravity-cli"),
            Agent::ClaudeDesktop => self.home.join(CLAUDE_DESKTOP_DIR),
            Agent::Pi => self.pi.clone().unwrap_or_else(|| self.home.join(".pi/agent")),
        }
    }

    pub fn detected(&self, agent: Agent) -> bool {
        self.agent_dir(agent).is_dir()
    }

    /// What `plug` writes for `agent`.
    pub fn integration(&self, agent: Agent) -> Integration {
        let dir = self.agent_dir(agent);
        match agent {
            // Claude Code keeps user-scope MCP servers in `.claude.json`: in `$HOME`, or in `CLAUDE_CONFIG_DIR`
            // when that is set.
            Agent::ClaudeCode => {
                let file = match &self.claude {
                    Some(config) => config.join(".claude.json"),
                    None => self.home.join(".claude.json"),
                };
                Integration::Json(file)
            }
            Agent::Codex => Integration::Toml(dir.join("config.toml")),
            Agent::ClaudeDesktop => Integration::Json(dir.join("claude_desktop_config.json")),
            Agent::Agy => Integration::AgyPlugin {
                plugin: self.home.join(".gemini/config/plugins").join(SERVER),
                settings: dir.join("settings.json"),
            },
            Agent::Pi => Integration::PiExtension(dir.join("extensions").join(SERVER)),
        }
    }

    /// The skills folder where an older `plug` copied the retired skills, for the agents that had them.
    fn skills_dir(&self, agent: Agent) -> Option<PathBuf> {
        match agent {
            Agent::ClaudeCode | Agent::Codex | Agent::Pi => Some(self.agent_dir(agent).join("skills")),
            Agent::Agy | Agent::ClaudeDesktop => None,
        }
    }

    /// Remove the retired skills from `agent`. Returns how many there were.
    pub fn remove_retired_skills(&self, agent: Agent) -> Result<usize> {
        let Some(root) = self.skills_dir(agent) else { return Ok(0) };
        let mut removed = 0;
        for name in RETIRED_SKILLS {
            let dir = root.join(name);
            match std::fs::remove_dir_all(&dir) {
                Ok(()) => removed += 1,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error).with_context(|| format!("cannot remove {}", dir.display())),
            }
        }
        Ok(removed)
    }
}

/// Claude Desktop keeps its config in the app-support folder of the OS.
#[cfg(target_os = "macos")]
const CLAUDE_DESKTOP_DIR: &str = "Library/Application Support/Claude";
#[cfg(not(target_os = "macos"))]
const CLAUDE_DESKTOP_DIR: &str = ".config/Claude";

/// The agents to plug into: the explicit ones without duplicates, else every detected agent.
pub fn selected(explicit: &[Agent], detected: impl Fn(Agent) -> bool) -> Vec<Agent> {
    if explicit.is_empty() {
        return Agent::ALL.into_iter().filter(|&agent| detected(agent)).collect();
    }
    let mut agents = Vec::new();
    for &agent in explicit {
        if !agents.contains(&agent) {
            agents.push(agent);
        }
    }
    agents
}

/// What `plug` writes into one agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Integration {
    /// `{"mcpServers": {"agent-knowledge": {"command", "args"}}}` in a JSON file.
    Json(PathBuf),
    /// `[mcp_servers.agent-knowledge]` in a TOML file.
    Toml(PathBuf),
    /// A plugin folder with the server's config, plus a grant per tool in agy's settings.
    AgyPlugin { plugin: PathBuf, settings: PathBuf },
    /// An extension folder that registers the server.
    PiExtension(PathBuf),
}

impl Integration {
    /// The file or folder to show the user.
    pub fn path(&self) -> &Path {
        match self {
            Integration::Json(path) | Integration::Toml(path) | Integration::PiExtension(path) => path,
            Integration::AgyPlugin { plugin, .. } => plugin,
        }
    }

    /// Write our entry, launching `bin`. Every other key and entry stays.
    pub fn install(&self, bin: &Bin, tools: &[String]) -> Result<()> {
        match self {
            Integration::Json(path) => edit(path, |text| upsert_json(text, bin)),
            Integration::Toml(path) => edit(path, |text| upsert_toml(text, bin)),
            Integration::AgyPlugin { plugin, settings } => {
                write_atomic(&plugin.join("plugin.json"), AGY_PLUGIN_JSON)?;
                write_atomic(&plugin.join("mcp_config.json"), &AGY_MCP_CONFIG.replace(BIN_PLACEHOLDER, bin.as_str()))?;
                edit(settings, |text| set_agy_grants(text, tools))
            }
            Integration::PiExtension(dir) => {
                write_atomic(&dir.join("index.ts"), &PI_EXTENSION.replace(BIN_PLACEHOLDER, bin.as_str()))
            }
        }
    }

    /// Take our entry out. Returns whether there was one.
    pub fn remove(&self) -> Result<bool> {
        match self {
            Integration::Json(path) => edit_existing(path, remove_json),
            Integration::Toml(path) => edit_existing(path, remove_toml),
            Integration::AgyPlugin { plugin, settings } => {
                let had_plugin = remove_dir(plugin)?;
                let had_grants = edit_existing(settings, |text| remove_agy_grants(text).map(Some))?;
                Ok(had_plugin || had_grants)
            }
            Integration::PiExtension(dir) => remove_dir(dir),
        }
    }
}

/// An absolute path to this binary that survives an upgrade, and that goes into a JSON, TOML, or
/// single-quoted TypeScript string unescaped.
///
/// Homebrew runs a binary from its versioned Cellar folder, which the next upgrade deletes. The path that
/// `PATH` reaches it by (the `/opt/homebrew/bin` symlink, or `~/.cargo/bin`) keeps working, so that one wins.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bin(String);

impl Bin {
    pub fn resolve() -> Result<Self> {
        let exe = std::env::current_exe().context("cannot find the running binary")?;
        let path_var = std::env::var_os("PATH").unwrap_or_default();
        Self::new(&stable_path(&exe, &path_var))
    }

    pub fn new(path: &Path) -> Result<Self> {
        if !path.is_absolute() {
            bail!("the binary path {} is not absolute", path.display());
        }
        let Some(text) = path.to_str() else { bail!("the binary path {} is not UTF-8", path.display()) };
        if let Some(bad) = text.chars().find(|c| matches!(c, '"' | '\'' | '\\') || c.is_control()) {
            bail!("the binary path {text} holds {bad:?}, which a config string cannot hold unescaped");
        }
        Ok(Self(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The first `agent-knowledge` on `path_var` that resolves to `exe`, or `exe` when none does.
fn stable_path(exe: &Path, path_var: &OsStr) -> PathBuf {
    let Ok(target) = exe.canonicalize() else { return exe.to_path_buf() };
    let name = exe.file_name().unwrap_or_else(|| OsStr::new(SERVER));
    std::env::split_paths(path_var)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.canonicalize().is_ok_and(|resolved| resolved == target))
        .unwrap_or_else(|| exe.to_path_buf())
}

fn launch(bin: &Bin) -> Map<String, Value> {
    let mut entry = Map::new();
    entry.insert("command".to_owned(), json!(bin.as_str()));
    entry.insert("args".to_owned(), json!(["mcp"]));
    entry
}

fn parse_json(text: &str) -> Result<Map<String, Value>> {
    if text.trim().is_empty() {
        return Ok(Map::new());
    }
    match serde_json::from_str(text).context("the config is not valid JSON")? {
        Value::Object(map) => Ok(map),
        _ => bail!("the config is not a JSON object"),
    }
}

fn json_text(config: &Map<String, Value>) -> Result<String> {
    let mut text = serde_json::to_string_pretty(config)?;
    text.push('\n');
    Ok(text)
}

fn upsert_json(text: &str, bin: &Bin) -> Result<String> {
    let mut config = parse_json(text)?;
    let servers = config.entry("mcpServers").or_insert_with(|| json!({}));
    let Value::Object(servers) = servers else { bail!("`mcpServers` is not an object") };
    let entry = servers.entry(SERVER).or_insert_with(|| json!({}));
    let Value::Object(entry) = entry else { bail!("the {SERVER} entry is not an object") };
    // Only the launch keys are ours, so a user's `env` in the entry stays.
    entry.extend(launch(bin));
    json_text(&config)
}

/// `None` when there was no entry to remove.
fn remove_json(text: &str) -> Result<Option<String>> {
    let mut config = parse_json(text)?;
    let Some(Value::Object(servers)) = config.get_mut("mcpServers") else { return Ok(None) };
    if servers.remove(SERVER).is_none() {
        return Ok(None);
    }
    if servers.is_empty() {
        config.remove("mcpServers");
    }
    json_text(&config).map(Some)
}

fn parse_toml(text: &str) -> Result<DocumentMut> {
    text.parse().context("the config is not valid TOML")
}

fn upsert_toml(text: &str, bin: &Bin) -> Result<String> {
    let mut doc = parse_toml(text)?;
    if !doc.contains_key("mcp_servers") {
        // Implicit, so the file gains `[mcp_servers.agent-knowledge]` alone, with no empty `[mcp_servers]`.
        let mut servers = Table::new();
        servers.set_implicit(true);
        doc.insert("mcp_servers", Item::Table(servers));
    }
    // `mcp_servers = { ... }` is valid too, and a new entry in it is inline like its siblings.
    let inline = doc.get("mcp_servers").is_some_and(Item::is_inline_table);
    let servers =
        doc.get_mut("mcp_servers").and_then(Item::as_table_like_mut).context("`mcp_servers` is not a table")?;
    if servers.get(SERVER).is_none() {
        let fresh = if inline { value(InlineTable::new()) } else { Item::Table(Table::new()) };
        servers.insert(SERVER, fresh);
    }
    let entry = servers
        .get_mut(SERVER)
        .and_then(Item::as_table_like_mut)
        .with_context(|| format!("the {SERVER} entry is not a table"))?;
    entry.insert("command", value(bin.as_str()));
    entry.insert("args", value(Array::from_iter(["mcp"])));
    Ok(doc.to_string())
}

fn remove_toml(text: &str) -> Result<Option<String>> {
    let mut doc = parse_toml(text)?;
    let Some(servers) = doc.get_mut("mcp_servers").and_then(Item::as_table_like_mut) else { return Ok(None) };
    if servers.remove(SERVER).is_none() {
        return Ok(None);
    }
    if servers.is_empty() {
        doc.remove("mcp_servers");
    }
    Ok(Some(doc.to_string()))
}

/// agy asks before every MCP tool call, and a grant in its `settings.json` is the one thing that stops it. It
/// takes no wildcard, so each tool gets its own `mcp(<server>/<tool>)` entry in `permissions.allow`.
fn set_agy_grants(text: &str, tools: &[String]) -> Result<String> {
    let mut config = parse_json(text)?;
    let permissions = config.entry("permissions").or_insert_with(|| json!({}));
    let Value::Object(permissions) = permissions else { bail!("`permissions` is not an object") };
    let allow = permissions.entry("allow").or_insert_with(|| json!([]));
    let Value::Array(allow) = allow else { bail!("`permissions.allow` is not a list") };
    // Ours that name a tool the server no longer has go, so the list never grows stale.
    allow.retain(|grant| !grant.as_str().is_some_and(is_agy_grant));
    allow.extend(tools.iter().map(|tool| json!(format!("mcp({AGY_SERVER}/{tool})"))));
    json_text(&config)
}

fn remove_agy_grants(text: &str) -> Result<String> {
    let mut config = parse_json(text)?;
    if let Some(Value::Object(permissions)) = config.get_mut("permissions") {
        if let Some(Value::Array(allow)) = permissions.get_mut("allow") {
            allow.retain(|grant| !grant.as_str().is_some_and(is_agy_grant));
            if allow.is_empty() {
                permissions.remove("allow");
            }
        }
        if permissions.is_empty() {
            config.remove("permissions");
        }
    }
    json_text(&config)
}

fn is_agy_grant(grant: &str) -> bool {
    grant.starts_with(&format!("mcp({AGY_SERVER}/"))
}

/// Rewrite `path` with `change`, a missing file read as empty.
fn edit(path: &Path, change: impl FnOnce(&str) -> Result<String>) -> Result<()> {
    let text = read_optional(path)?.unwrap_or_default();
    let updated = change(&text).with_context(|| format!("cannot edit {}", path.display()))?;
    write_atomic(path, &updated)
}

/// Rewrite `path` with `change` if it exists and `change` finds something to change. Returns whether it did.
fn edit_existing(path: &Path, change: impl FnOnce(&str) -> Result<Option<String>>) -> Result<bool> {
    let Some(text) = read_optional(path)? else { return Ok(false) };
    match change(&text).with_context(|| format!("cannot edit {}", path.display()))? {
        Some(updated) if updated != text => write_atomic(path, &updated).map(|()| true),
        Some(_) | None => Ok(false),
    }
}

fn read_optional(path: &Path) -> Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("cannot read {}", path.display())),
    }
}

fn remove_dir(dir: &Path) -> Result<bool> {
    match std::fs::remove_dir_all(dir) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).with_context(|| format!("cannot remove {}", dir.display())),
    }
}

/// Write through a temp file and a rename, so a crash never leaves half a config. A symlinked config (a
/// dotfiles repo) is written at its target, so the link stays.
fn write_atomic(path: &Path, text: &str) -> Result<()> {
    let target = if path.is_symlink() {
        // A dangling link names a dotfile that is not there: writing would replace the link with a plain file.
        path.canonicalize().with_context(|| format!("{} is a symlink to a missing file", path.display()))?
    } else {
        path.to_path_buf()
    };
    let parent = target.parent().context("a config path has a folder")?;
    std::fs::create_dir_all(parent).with_context(|| format!("cannot make {}", parent.display()))?;
    let mut staged = tempfile::Builder::new()
        .prefix(".agent-knowledge-")
        .tempfile_in(parent)
        .with_context(|| format!("cannot write in {}", parent.display()))?;
    io::Write::write_all(&mut staged, text.as_bytes())?;
    if let Ok(metadata) = std::fs::metadata(&target) {
        std::fs::set_permissions(staged.path(), metadata.permissions())?;
    }
    staged.persist(&target).with_context(|| format!("cannot write {}", target.display()))?;
    Ok(())
}
