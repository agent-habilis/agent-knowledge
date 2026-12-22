---
type: Trap
title: Temporary folders with a dot name make path tests pass for the wrong reason
description: tempfile names folders .tmpXXXX, and write refuses dot segments, so a test of path escapes can pass without testing them.
tags:
  - tests
status: draft
generated:
  by: claude-code/claude-opus-5-6
  at: "2026-12-22T19:52:16Z"
---

# Trap

`tempfile::tempdir()` makes a folder named `.tmpXXXX`. `write` refuses a path with a segment that starts with a dot. A test that passed an absolute path outside the base to `write` was green only because of that name. With an ordinary folder name, the same call created a stray note deep inside the base.

# What to do

In tests of paths, use a temporary folder with no dot segment, as `tests/e2e.rs` does. Also make one write that succeeds, so that the test cannot pass because everything is refused.
