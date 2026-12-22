---
default: major
---

# A project knowledge base, carried by git

agent-knowledge is now a project knowledge base in OKF Markdown that lives in your repository.
`agent-knowledge init` creates one, agents use it through the `init`, `search`, `read`, `write`,
and `lint` MCP tools, and `agent-knowledge lint --all` checks it in CI.

Folder sharing is gone: the `share`, `mount`, and `status` commands and the `knowledge-*` skills no
longer exist. The files of an old memory bank stay plain Markdown. To keep them, move the folder
into your repository as `knowledge/`, delete its `index.md` files (`init` generates them again)
and any `.sync-conflict-` copies and the hidden `.agent-knowledge/` folder, run `agent-knowledge init`, and then `agent-knowledge lint`.
