---
type: Trap
title: Temporary folders with a dot name make path tests pass for the wrong reason
description: tempfile names folders .tmpXXXX, and write refuses dot segments, so a test of path escapes can pass without testing them.
tags:
  - tests
status: draft
generated:
  by: claude-code/claude-opus-5-6
  at: "2026-12-22T20:10:23Z"
---

# Trap

`tempfile::tempdir()` makes a folder named `.tmpXXXX`, and `write` refuses a path with a segment that starts with a dot. So a test that passes an absolute path in such a folder is refused for its name, whatever else is wrong with the path.

This hid a real fault once: with an ordinary folder name, an absolute path outside the base created a stray note deep inside it. That is fixed: `write` now refuses an absolute path that is not in the content folder.

# What to do

In tests of paths, use a temporary folder with no dot segment, as `tests/e2e.rs` does. Also make one write that succeeds, so that the test cannot pass because everything is refused.
