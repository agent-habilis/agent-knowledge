---
type: Decision
title: Search covers every ancestor base in one call
description: Why search does not stop at the first base with a hit, and why each base gets a share of the results.
tags:
  - search
  - nested-bases
status: draft
generated:
  by: claude-code/claude-opus-5-6
  at: "2026-12-22T20:10:23Z"
---

# Decision

By default (`scope: up`), `search` looks in the nearest base and in the bases above it, in one call. `scope: nearest` looks only in the closest base, and only `scope: down` looks below.

The walk up has a limit, set in `src/discover.rs`: the home folder when the start is inside it, else the outermost git repository. Outside both, only the folder itself counts.

# Why

- Stopping at the first base with a hit was rejected: a weak hit nearby would hide a good note in a parent base.
- Filling the reply nearest first had the same fault, since ten weak local hits could use up the limit. So each base first gets up to 3 hits, and the rest fills nearest first.
- BM25 scores are ranked per base only. They depend on the notes of the base, so scores of two bases do not compare.
