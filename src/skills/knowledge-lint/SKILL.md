---
name: knowledge-lint
description: Check this session's memory bank (its share or mount) against the Open Knowledge Format (OKF v0.2) spec and show 1 line per problem. Read-only, it never changes the bank. Errors if the session runs no memory bank. Use when the user asks whether the shared memory is valid, wants to find broken files or links, or wants to check the bank after edits.
---

# knowledge-lint

Check this session's memory bank against OKF v0.2 and show the report. The
check reads the files that sync to peers. It does not read hidden files.

## Mutations

This skill never changes the memory bank. To fix a problem, use
/knowledge-write.

## Agent differences

This skill runs in Claude Code, Codex, and Pi. Find which agent you are, then
use its form below. The agent is the product that hosts you, not the model
vendor.

| Agent | Skill command |
|---|---|
| Claude Code | `/knowledge-lint` |
| Codex | `$knowledge-lint` |
| Pi | `/skill:knowledge-lint` |

When a step names another skill, use the same form: `/knowledge-mount` in
Claude Code, `$knowledge-mount` in Codex, `/skill:knowledge-mount` in Pi.

## Steps

1. **Check the binary.** Run `command -v agent-knowledge`. If it is not on
   `PATH`, stop and tell the user to install it:
   `cargo install --git https://github.com/caiogondim/agent-knowledge`.

2. **Find the bank.** Run `agent-knowledge status`. Line 1 of stdout is the
   folder of this session's memory bank.
   - If it fails with `no memory bank in this session`, stop. Tell the user to
     run /knowledge-mount <hash> <target> or /knowledge-share <folder> first.
     Use the agent form of the commands (see Agent differences).
   - If it fails with another error, stop and show the error.

3. **Run the check** on the folder from step 2.

   ```bash
   agent-knowledge lint <folder>
   ```

   Each problem is 1 line on stdout: `<severity> <path> <message>`. The path
   is relative to the bank. The last line on stdout is the summary:
   `<n> errors, <n> warnings, <n> info in <n> files`.

   - **Exit 0:** the bank conforms to OKF v0.2. Warnings and info can still
     be there.
   - **Non-zero exit with a summary line:** the bank has 1 or more errors.
   - **Non-zero exit with no summary line:** stop and show the error.

4. **Show the report.** Show the summary line first. Then show the problem
   lines exactly as they are, in a code block, grouped by severity: `error`,
   then `warning`, then `info`.

5. **Tell what each severity means, in one line each, only for the
   severities in the report:**
   - `error`: the file breaks the OKF v0.2 spec. A peer can fail to read it.
   - `warning`: the file has a mistake worth a fix, for example a missing
     recommended field or a bad link anchor. A warning alone does not break
     the spec.
   - `info`: a state that the spec permits, for example a link to a concept
     that does not exist.

6. **Point to the fix.** For each file with an error or a warning, suggest
   1 /knowledge-write call that fixes it, for example
   `/knowledge-write add a type to notes/retry-policy.md`. Do not fix the
   files in this skill. A write goes to every peer, so the user decides.

## Notes

- The check uses the `okf-validator` crate. Severities and messages come from
  it.
- A broken link is `info`, because OKF v0.2 permits it. A broken link alone
  does not make the exit code non-zero.
- Hidden files and folders (`.git`, `.obsidian`) do not sync, so the check
  ignores them. A link to a hidden file is broken for a peer, so it shows as
  broken here too.
