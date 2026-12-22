---
default: major
---

# A project knowledge base, carried by git

agent-knowledge is now a project knowledge base in OKF Markdown that lives in your repository.
`agent-knowledge init` creates one, agents use it through the `init`, `search`, `read`, `write`,
and `lint` MCP tools, and `agent-knowledge lint --all` checks it in CI.

Folder sharing is gone: the `share`, `mount`, and `status` commands and the `knowledge-*` skills no
longer exist. The files of an old memory bank stay plain Markdown. Move them into your repository
and run `agent-knowledge init`.
