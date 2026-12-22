---
type: Decision
title: Notes live in each branch, next to the code
description: Why this project keeps knowledge/ inside each branch and not in one folder that all worktrees share.
tags:
  - git
  - worktrees
  - workflow
status: draft
generated:
  by: claude-code/claude-opus-5-6
  at: "2026-12-22T20:07:17Z"
---

# Decision

`knowledge/` is part of each branch. A change to the code and the notes about it go in the same branch and the same pull request.

# Why

Notes and code change in tandem, so they do not drift apart, and the notes are reviewed with the code.

# What was considered

- **One folder above the worktrees.** Every branch sees a note at once, but the folder is not in git.
- **A `knowledge` orphan branch, checked out as a worktree next to the others.** Every branch sees a note at once, and it has history. But a note is then not tied to the version of the code that it describes.

# Consequence

A note reaches the other branches only after a merge to `main` and an update from it. When two branches add notes to the same folder, its `index.md` can conflict: resolve it with `agent-knowledge lint --fix`.
