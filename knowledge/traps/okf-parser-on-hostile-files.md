---
type: Trap
title: The OKF crates crash or stall on some files
description: "Never give a file to okf-core 0.3.0 without the guard in checks.rs: deep nesting aborts the server and many brackets stall it."
tags:
  - okf
  - robustness
  - lint
status: draft
generated:
  by: claude-code/claude-opus-5-6
  at: "2026-12-22T20:10:23Z"
---

# Trap

okf-core and okf-validator 0.3.0 trust their input:

- Frontmatter with very deep nesting of `[` overflows the stack: 5,000 levels passed in a review and 20,000 crashed. The release build uses `panic = "abort"`, and a stack overflow cannot be caught, so one file stops the whole MCP server.
- The scan of the body is quadratic on `[`. Before the guard, a body of 300,000 of them kept an index update busy for about 2.5 minutes under the lock of the base.
- In the validator, links with a `#` into a note with many headings are slow too.

# What to do

Call the guard, `unsafe_to_parse` in `src/checks.rs`, before any text goes to these crates. `Base::load` and `read_checked` in `src/base.rs` already do, so use them where you can. The guard was missed once, for the root index that the server reads at start.

Limits that are too strict are a fault as well: an early version refused ordinary logs, checklists, and changelogs. The end-to-end test `ordinary_big_notes_are_written_found_and_linted` covers those.
