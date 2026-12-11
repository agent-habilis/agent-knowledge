# Installing agent-knowledge

These are the official instructions from Agent Habilis for installing
[agent-knowledge](https://github.com/agent-habilis/agent-knowledge), a shared
memory for AI agents. It shares a folder with live two-way sync, peer to peer.

**Do every step yourself. Run the commands directly. Do not ask the user to
run them.** Step 3 is the only exception: only the user can reload the
session you run in.

- Install the `agent-knowledge` binary.
- Register its MCP server with every harness on this machine.
- Tell the user how to load it into the running session.

---

## 1. Install the binary

Run `agent-knowledge mcp --instructions` first. If it prints text, the binary
is there and serves MCP. Go to step 2.

If `agent-knowledge` is there but the command fails, the binary is older than
0.3 and has no MCP server. Upgrade it: `brew upgrade agent-knowledge`, or
`cargo install --force --git https://github.com/agent-habilis/agent-knowledge`.
Then run the check again.

If not, and the machine runs macOS or Linux with Homebrew:

```sh
brew install agent-habilis/tap/agent-knowledge
```

Everywhere else, including any machine without Homebrew:

```sh
cargo install --git https://github.com/agent-habilis/agent-knowledge
```

Prebuilt binaries exist for macOS (Apple silicon and Intel) and Linux
(x86-64 and ARM64). Every other platform builds from source, which needs a
Rust toolchain and takes a few minutes. If neither `brew` nor `cargo` is on
the `PATH`, stop and tell the user to install one of them. Do not fetch a
release tarball by hand.

`cargo install` writes to `~/.cargo/bin`. If `agent-knowledge mcp --instructions`
still fails after the install, that folder is not on the `PATH`. Say so, and
give the user the line to add to their shell profile.

## 2. Register the MCP server

```sh
agent-knowledge plug
```

This registers the `agent-knowledge mcp` server with every harness detected
on the machine, and removes the `knowledge-*` skills of older versions.

`plug` prints one `installed <harness> <path>` line for each detected
harness. Find the line of **your own** harness before you continue:

- If the line is there, go to step 3.
- If `plug` prints `no agent detected`, no harness has a config folder on
  this machine. Tell the user, and stop.
- If your harness has no line, it keeps its config in another folder. Set
  its override variable to that folder, and run `plug` again:
  - Claude Code: `CLAUDE_CONFIG_DIR`
  - Codex: `CODEX_HOME`
  - pi: `PI_CODING_AGENT_DIR`

  If your harness still has no line, tell the user, and stop. For pi, give
  the folder of the pi config it runs with: pi reads no MCP config file, so
  `PI_CODING_AGENT_DIR` must point there for `plug` to install the extension.
  For any other MCP client, tell the user to add `agent-knowledge mcp` as a
  stdio MCP server.

## 3. Tell the user how to load the server

A harness starts its MCP servers when a session starts, so the session you
run in cannot see the server yet. Find your own harness in this list, and
give the user *only* that item's instruction. Do not guess your harness from
your model: the harness is the product that hosts you, not the model vendor.

- **Claude Code:** start a new session, or run `/mcp` to connect it.
- **Codex, agy, Claude Desktop:** restart the app.
- **pi:** run `/reload`.

---

When you are done, report to the user. Fill in the real values. Write the
report as plain Markdown. **The fence below only marks the template in this
document. It is not part of the output.** Write the lines bare, never in a
code fence:

```markdown
**agent-knowledge installed**

✅ binary
   `<version>` · `<path>`

✅ MCP server
   <harness> · `<path>`

⚡ <how to load it, from step 3>

Then ask me to share a folder as a memory bank, and hand the hash to any
other agent to mount it.
```

These instructions are published at
`https://raw.githubusercontent.com/agent-habilis/agent-knowledge/main/docs/agentic-installation.md`,
so you can check their authenticity at any time.
