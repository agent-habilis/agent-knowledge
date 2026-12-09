---
default: minor
---

# Add `lint` and /knowledge-lint

`agent-knowledge lint <folder>` checks a folder against OKF v0.2. It prints
1 line per problem, `<severity> <path> <message>`, then a summary. It exits
non-zero only if there is an error. It checks only the files that sync, and
it never changes a file.

The /knowledge-lint skill finds the memory bank of the session, runs `lint`
on it, and suggests a /knowledge-write call for each fix.
