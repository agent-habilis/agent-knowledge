---
default: major
---

# Replace the skills with an MCP server

`agent-knowledge mcp` serves MCP over stdio, with the tools `share`, `mount`, `stop`, `status`, `list`, `read`,
`write`, `rename`, `delete`, and `lint`. The bank runs inside the server, so each agent session runs one bank and
it stops with the session. `write`, `rename`, and `delete` keep each folder's `index.md` and the bank's `log.md`
up to date.

`plug` now registers the server with Claude Code, Codex, agy, Claude Desktop, and pi, and removes the
`knowledge-*` skills. `unplug` takes it out. `status` lists every running bank in the registry (`~/.agent-knowledge`, or `$AGENT_KNOWLEDGE_HOME`). The CLI no longer
reads `CLAUDE_CODE_SESSION_ID` or `CODEX_THREAD_ID`.
