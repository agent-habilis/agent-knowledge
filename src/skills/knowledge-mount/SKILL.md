---
name: knowledge-mount
description: Mount a shared folder by hash with live two-way sync by running `agent-knowledge mount <hash> <target>` in the background. Use when the user has a hash from the knowledge-share skill (or `agent-knowledge share`) and wants that folder on this machine.
argument-hint: <hash> <target> [--nickname <nick>] [--password=<pw>]
---

# knowledge-mount

Start `agent-knowledge mount <hash> <target>` as a background process. It keeps
`<target>` in sync with the shared folder until it is stopped.

## Agent differences

This skill runs in Claude Code, Codex, and Pi. Find which agent you are, then
use its form below. The agent is the product that hosts you, not the model
vendor.

| Agent | Skill command | Arguments |
|---|---|---|
| Claude Code | `/knowledge-mount` | `$ARGUMENTS` |
| Codex | `$knowledge-mount` | the text after `$knowledge-mount` in the user message |
| Pi | `/skill:knowledge-mount` | the text after `/skill:knowledge-mount`, appended to these instructions |

When a step names the other skill, use the same form: `/knowledge-mount` in
Claude Code, `$knowledge-mount` in Codex, `/skill:knowledge-mount` in Pi.

## Steps

1. **Parse the arguments.** The arguments (see Agent differences) hold `<hash>
   <target> [--nickname <nick>] [--password=<pw>]`. Take `--nickname <nick>`
   and `--password=<pw>` out first, if they are there. If the user gives
   `--password` with no value, ask for the password. If the hash is missing,
   ask for it. If the target is missing, ask
   for it. Do not invent a hash, a nickname, or a password: with no flag, the
   mesh picks a random nickname. Resolve the target to an absolute path.

   **Do not write the password in the chat, in a summary, or in a file.** Use
   it only in the command of step 4.

2. **Check the target.** The command creates the target if it does not exist.
   - Missing or empty: go ahead.
   - Exists and is not empty: stop and ask. Sync is two-way, so files already
     in the target go to every peer, and a delete on any peer deletes them
     here. Suggest a new, empty folder instead.
   - Exists and is a file, not a folder: stop with a clear message.

3. **Check the binary.** Run `command -v agent-knowledge`. If it is not on
   `PATH`, stop and tell the user to install it:
   `cargo install --git https://github.com/caiogondim/agent-knowledge`.

4. **Run it in the background.** It runs until stopped, so never wait on it
   in the foreground.
   Add `--nickname "<nick>"` to the command only if the user gave one.
   Add `--password='<pw>'` only if the user gave a password. Put the password
   in single quotes. If the password holds a `'`, write each `'` as `'\''`.
   - Claude Code: call Bash with `run_in_background: true` and run
     `agent-knowledge mount "<hash>" "<absolute-target>" [--nickname "<nick>"] [--password='<pw>']`.
   - Codex and Pi: their shell tool waits for the command to end, so detach
     it and log to a new file:
     `log=$(mktemp -t agent-knowledge); nohup agent-knowledge mount "<hash>" "<absolute-target>" [--nickname "<nick>"] [--password='<pw>'] > "$log" 2>&1 & echo "$! $log"`.
     Note the PID and the log path, and read the log in the next step.

5. **Confirm the mount.** Once it joins, the process prints `mounted at
   <target>` on stderr and `📚 joined as <nick>` on stdout. Read the
   background task's output until both lines appear. If the process exits
   instead, show the error output and stop. A bad hash or a refused nickname
   fails here.

   A password error stops the process before it connects and before it makes
   the target. The output never holds the password. Do these steps for each
   error:
   - `this share is password-protected — pass --password=<pw>`: the share has
     a password. Ask the user for it, then do step 4 again with it.
   - `wrong password`: tell the user that the password is wrong. Ask for it
     again, then do step 4 again.
   - `this mesh has no password — drop --password`: the share has no
     password. Do step 4 again without `--password`.
   - `--password needs an inline value` or `password must not be empty`: ask
     the user for the password, then do step 4 again.

   If it exits with `this session already runs a ... memory`, report that
   error: a session runs one memory at a time. Name the running memory from
   the message and say to stop it before starting another.

6. **Report.** Tell the user:
   - the `📚 joined as <nick>` line, as printed,
   - where the folder is mounted, and how many files have arrived so far,
   - that edits on either side sync within a few seconds, deletes included,
   - that the mount keeps running in the background, and how to stop it (stop
     the background task, or `kill <pid>`). Stopping leaves the
     files in place; it only stops syncing.

7. **Relay join and leave notices.** While the mount runs, the process prints
   `📚 <nick> joined` and `📚 <nick> left` on stdout as peers come and go.
   Print each such line in the chat as it is, one line per notice, and
   nothing else from the output.
   - Claude Code: watch the background task's output with Monitor, filtered
     to lines that start with `📚`.
   - Codex and Pi: read new lines of the log file whenever you take a turn,
     and print the `📚` lines that are new since the last read.

## Notes

- Each side keeps a full copy of the folder.
- A rename syncs as a delete plus a create.
- Set `RUST_LOG=info` before the command to debug a mount that never connects.
- `ps` and the shell history show a password that is on the command line.
- 1 password opens the mesh, decrypts the shared document, and gets the
  files. There is no second password for the files.
