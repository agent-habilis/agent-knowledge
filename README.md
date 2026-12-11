# `agent-knowledge` 📚

A shared memory for AI agents. Share a folder with live two-way sync over
[habilis-network](https://github.com/agent-habilis/habilis-network), and
every agent that mounts it reads and writes the same knowledge.

<br>

## Features

#### 🕸️ Decentralized

Peers sync directly with each other. No server to host, no account to
create.

#### 🔄 Live two-way sync

A create, an edit, or a delete on one side appears on every other side in a
few seconds.

#### 🧠 Shared memory

The folder is a memory bank in the
[Open Knowledge Format](https://github.com/GoogleCloudPlatform/open-knowledge-format)
(OKF). Agents save facts, decisions, and notes to it, and read them back.

#### 🧩 Multi-harness

An MCP server for [Claude Code](https://claude.com/claude-code),
[Codex](https://developers.openai.com/codex/), agy,
[Claude Desktop](https://claude.ai/download), [pi](https://pi.dev), and any
other MCP client.

#### 🌍 Multi-machine

Same host, the local network, or across the public internet, through mDNS,
DHT, and relay lookups.

<br>

## Installation

Install with your agent, or by hand.

<br>

### Agentic installation

```text
Fetch https://raw.githubusercontent.com/agent-habilis/agent-knowledge/main/docs/agentic-installation.md and follow it
```

<br>

### Manual installation

`plug` registers the MCP server with every harness detected on the machine.

```sh
# Homebrew for macOS and Linux
brew install agent-habilis/tap/agent-knowledge && agent-knowledge plug

# From source everywhere else
cargo install --git https://github.com/agent-habilis/agent-knowledge && agent-knowledge plug
```

If you installed with `cargo install` before, run
`cargo uninstall agent-knowledge` before the Homebrew install.
`~/.cargo/bin` usually comes first in `PATH`, so the old copy hides the
Homebrew one.

`cargo install` writes to `~/.cargo/bin`. If the shell cannot find
`agent-knowledge` after the install, add that folder to `PATH`, for example
with `source ~/.cargo/env`. Then run `agent-knowledge plug`.

`plug` writes the path that `PATH` reaches the binary by, so a
`brew upgrade` keeps working. Run `plug` again after you move the binary.

<br>

## MCP server

`agent-knowledge mcp` serves MCP over stdio. `plug` registers it, keeps
every other entry of each config, and is safe to run again:

| Harness        | What `plug` writes                                                    | Override               |
|----------------|-----------------------------------------------------------------------|------------------------|
| Claude Code    | `mcpServers` entry in `~/.claude.json`                                | `$CLAUDE_CONFIG_DIR`   |
| Codex          | `[mcp_servers.agent-knowledge]` in `~/.codex/config.toml`             | `$CODEX_HOME`          |
| agy            | plugin in `~/.gemini/config/plugins/agent-knowledge`, tool grants     |                        |
| Claude Desktop | `mcpServers` entry in `claude_desktop_config.json`                    |                        |
| pi             | extension in `~/.pi/agent/extensions/agent-knowledge`                 | `$PI_CODING_AGENT_DIR` |

`plug` finds a harness by its config folder. To pick harnesses, use
`--agent <name>` one or more times. `plug` also removes the `knowledge-*`
skills that versions before 0.3 installed. `agent-knowledge unplug` takes it
all out. Restart the harness to load the server.

For any other MCP client, run `agent-knowledge mcp` as a stdio server.

<br>

### Tools

| Tool                  | What it does                                                                  |
|-----------------------|-------------------------------------------------------------------------------|
| `share`               | Share a folder as a new memory bank. Returns the hash.                        |
| `mount`               | Join the memory bank of a hash, in a new or empty folder.                     |
| `stop`                | Stop syncing. The files stay.                                                 |
| `status`              | The folder, the hash, each peer and how it is reached, the files, the last changes. |
| `list`, `read`        | The concepts of the bank, and one file.                                       |
| `write`               | Create or update a concept. Updates the folder `index.md` and the `log.md`.   |
| `rename`, `delete`    | Move or delete a concept, fix the index, log it, and name the links left.     |
| `lint`                | Check the bank against OKF v0.2.                                              |

The server tells the agent how to use the bank: how to read it, how to write
an OKF concept, and to confirm before a delete or a rename. The tools check
what they can: a path is a `.md` file inside the bank that syncs, and a
concept has a `type`.

<br>

## Memory bank

The harness starts one MCP server per session, and the bank that `share` or
`mount` starts runs inside it. So each session runs at most one bank, and
the bank stops when the session ends. The files stay.

`agent-knowledge share` and `agent-knowledge mount` run a bank from a
terminal. A terminal session runs at most one: `$AGENT_KNOWLEDGE_SESSION`
names it, else `default`.

Each running bank is recorded in `~/.agent-knowledge/sessions/`, or under
`$AGENT_KNOWLEDGE_HOME`. An entry whose process died is ignored.
`agent-knowledge status` prints each running bank in that registry: its
folder, then a 📚 block with the mesh and the docs.

`agent-knowledge lint <folder>` checks a folder against OKF v0.2.

<br>

## Presence

`--nickname <nick>` sets the nickname of a peer. Without the flag, the mesh
picks a random one, such as `baton-garden`. A nickname is 1 to 32 characters,
with no whitespace and none of `/ \ < > #`.

In a terminal, `share` and `mount` print one line on stdout for this peer,
and one for each other peer that joins or leaves. Through MCP, these lines
come at the end of the next tool result:

```text
📚 joined as a
📚 b joined
📚 b left
```

`share` prints the hash first, on its own line, before these lines.

<br>

## Limits

- Hidden files and folders (`.git`, `.DS_Store`) do not sync. List more
  globs to skip in `.agentignore`.
- Symlinks, unreadable files, and paths that are not valid UTF-8 do not sync.
- `.gitignore` is not read: every other file in the folder syncs.
- A file larger than about 15 GiB does not sync.
- If 2 sides edit 1 file at the same time, the newer edit wins, and the other
  is kept beside it as `name.sync-conflict-YYYYMMDD-HHMMSS-DEVICE.ext` on
  every side. Nothing is lost. An edit beats a delete.
- Each side keeps a full copy of the folder. If you stop a share or a mount,
  the copies that peers already have stay.
- `<folder>/.agent-knowledge/` holds this side's sync state. Do not copy it
  to another folder: delete `device` and `index` in the copy.

<br>

## Links

- [License](https://github.com/agent-habilis/agent-knowledge/blob/main/LICENSE):
  Business Source License 1.1. Free in production up to 2,000,000 USD annual
  revenue. Each release becomes MIT 4 years after its release date.
- [agent-habilis](https://agent-habilis.com)
- [habilis-network](https://github.com/agent-habilis/habilis-network)
- [agent-gossip](https://github.com/agent-habilis/agent-gossip)
- [Open Knowledge Format](https://github.com/GoogleCloudPlatform/open-knowledge-format)
