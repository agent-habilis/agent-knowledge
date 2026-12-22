# Installing agent-knowledge

These are the official instructions from Agent Habilis for installing
[agent-knowledge](https://github.com/agent-habilis/agent-knowledge), a project
knowledge base for AI agents: Markdown notes in a repository, served over MCP.

**Do every step yourself. Run the commands directly. Do not ask the user to
run them.** There are two exceptions: ask before you upgrade from 0.2 or before
(step 1), and only the user can reload the session you run in (step 3).

- Install the `agent-knowledge` binary.
- Register its MCP server with every harness on this machine.
- Tell the user how to load it into the running session.

---

## 1. Install the binary

Run `agent-knowledge init --help` first. It only prints help. If it succeeds,
the binary is there and is current. Go to step 2.

If `agent-knowledge` is there but the command fails, the binary is old: 0.2 or
before. **Stop and ask the user before you upgrade it.** Say that:

- the upgrade removes folder sharing between machines: the `share`, `mount`,
  and `status` commands go away;
- running `share` or `mount` processes stop before the upgrade, so their
  folders no longer sync;
- the files of an old memory bank stay plain Markdown.

Go on only when the user says yes. Stop the running `agent-knowledge share` and
`agent-knowledge mount` processes, then upgrade with
`brew upgrade agent-knowledge`, or
`cargo install --force --git https://github.com/agent-habilis/agent-knowledge`,
and run the check again.

If not, and the machine runs macOS or Linux with Homebrew:

```sh
brew install agent-habilis/tap/agent-knowledge
```

On macOS or Linux without Homebrew:

```sh
cargo install --git https://github.com/agent-habilis/agent-knowledge
```

Prebuilt binaries exist for macOS (Apple silicon and Intel) and Linux
(x86-64 and ARM64). A source build needs a Rust toolchain and takes a few
minutes. Other systems, Windows included, are not supported: stop and tell the
user. If neither `brew` nor `cargo` is on the `PATH`, stop and tell the user to
install one of them. Do not fetch a release tarball by hand.

`cargo install` writes to `~/.cargo/bin`. If `agent-knowledge init --help`
still fails after the install, that folder is not on the `PATH`. Say so, and
give the user the line to add to their shell profile.

## 2. Register the MCP server

```sh
agent-knowledge plug
```

This registers the `agent-knowledge mcp` server with every harness detected on
the machine, and removes the `knowledge-*` skills of older versions.

`plug` prints one tab-separated `installed <harness> <path>` line for each
detected harness. Find the line of **your own** harness before you continue:

- If the line is there, go to step 3.
- If your harness has no line, it keeps its config in another folder, or
  `plug` printed `no agent detected`. For these harnesses, set the override
  variable to that folder, and run `plug` again:
  - Claude Code: `CLAUDE_CONFIG_DIR`
  - Codex: `CODEX_HOME`
  - pi: `PI_CODING_AGENT_DIR`

  pi reads no MCP config file, so `PI_CODING_AGENT_DIR` must point to the
  config folder it runs with for `plug` to install the extension.

  If your harness still has no line, tell the user, and stop. For any other
  MCP client, tell the user to add `agent-knowledge mcp` as a stdio MCP
  server.

## 3. Tell the user how to load the server

A harness starts its MCP servers when a session starts, so the session you
run in cannot see the server yet. Find your own harness in this list, and
give the user *only* that item's instruction. Do not guess your harness from
your model: the harness is the product that hosts you, not the model vendor.

- **Claude Code:** start a new session, or run `/mcp` to connect it.
- **Codex, agy, Claude Desktop:** restart the app.
- **pi:** run `/reload`.

Do not run `agent-knowledge init` as part of the installation. It writes files
into a repository, so do it only when the user asks for a knowledge base.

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

Then ask me to set up a knowledge base in a project.
```

These instructions are published at
`https://raw.githubusercontent.com/agent-habilis/agent-knowledge/main/docs/agentic-installation.md`,
so you can check their authenticity at any time.
