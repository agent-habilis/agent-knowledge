# AGENTS.md — Instructions for AI Agents

agent-knowledge shares a folder with live two-way sync over habilis-network.
This file is guidance for work **on** the project. User-facing usage lives in
`README.md`.

## Development

### Requirements

- Rust 1.95.0. `rust-toolchain.toml` pins this version, so `rustup` installs
  it on the first build.
- Cargo fetches `agent-habilis/habilis-network` as a git dependency.
- Bun, for the scripts in `scripts/`.

### Build

```bash
cargo build
```

### Run

**Caution:** the sync goes both ways. An edit or a delete in `<path>` also
changes `<folder>`.

1. In terminal 1, share a folder. The command prints the hash on stdout:

   ```bash
   cargo run -- share <folder>
   ```

2. In terminal 2, mount the hash. If `<path>` does not exist, the command
   creates it:

   ```bash
   cargo run -- mount <hash> <path>
   ```

3. Edit, create, or delete a file on one side. The change appears on the
   other side in a few seconds.

4. To stop a side, press Ctrl-C.

### Testing

CI (`.github/workflows/ci.yml`) runs these jobs on each push and pull request
to `main`. To run the same checks locally:

```bash
cargo fmt --all -- --check                                               # fmt
cargo clippy --workspace --all-targets -- -D warnings                    # clippy
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --document-private-items  # doc
cargo test --workspace --no-fail-fast                                    # test
bun test scripts/                                                        # scripts
(cd e2e && bun install && bun run.ts all)                                # e2e
```

`cargo fmt --all` fixes the format. `rustfmt.toml` sets the style.

- `crates/agent-sync` has the unit tests of the engine and `tests/sim.rs`, a
  deterministic simulation of several devices over an in-memory disk and
  network. `tests/isolation.rs` fails if the engine gains a runtime, watcher,
  or network dependency. CI also builds it for `wasm32-unknown-unknown`.
- `src/host/` has the unit tests of the disk, index store, transport, and
  link-cap adapters.
- `src/bank.rs` has the unit tests of the OKF tools: path rules, index and
  log upkeep, rename and delete.
- `tests/mcp.rs` starts 2 `agent-knowledge mcp` processes and drives them
  over stdio with an MCP client: share on one, mount on the other, write on
  one and read on the other. It takes about 5s.
- `tests/memory.rs` checks the session id, the registry, the one-memory
  rule, and the listing of running memories.
- `tests/plug.rs` checks the detection of each agent, and that each config
  edit keeps the rest of the file and comes out clean.
- `tests/two_way.rs` runs a `share` loop and a `mount` loop in 1 process. It
  checks a create on each side, an edit on the share side, and a delete on
  the mount side. It takes about 10s.
- `tests/presence.rs` starts 2 peers with nicknames. The first peer must see
  the second join, then leave. It also checks the random nickname, a refused
  nickname, and the 📚 line format.
- `tests/relay_only.rs` blocks every direct path, so 2 peers sync only
  through the public relay. It needs internet access.
- `tests/restart.rs` and `tests/restart_probes*.rs` stop and restart peers
  around deletes and edits. `tests/author_offline.rs` gets a file after its
  author left. `tests/many_files.rs` syncs 100 files. `tests/status.rs`
  checks the status file.
- `scripts/update-license.test.ts` checks the `LICENSE` header rewrite.
- `e2e/` runs the release binary as real processes on this machine, driven
  by Bun: `cd e2e && bun install && bun run.ts all`. See `e2e/README.md`.

### Releasing

A merge to `main` releases if `.changeset/` holds a change file:

1. Add a change file with `knope document-change`, or by hand as
   `.changeset/<summary>.md` with `default: patch`, `minor`, or `major` in
   the front matter. Use the key `default`, not the package name.
2. Merge the PR. `auto-release.yml` runs knope. knope bumps the version,
   writes `CHANGELOG.md`, and runs `scripts/update-license.ts`. That script
   sets the version and the Change Date in `LICENSE`.
3. knope pushes the bump to `main` through the `agent-habilis-release` App,
   and tags `v<version>`.
4. `release.yml` builds 4 targets, uploads them, and bumps
   `Formula/agent-knowledge.rb` in
   [agent-habilis/homebrew-tap](https://github.com/agent-habilis/homebrew-tap).

While the version is `0.x`, knope shifts each level down 1. `major` bumps
the minor number, and `minor` or `patch` bumps the patch number.

To recover a failed release, first check if the tag `v<version>` exists:

- If the bump reached `main` but the tag does not exist, run
  `gh workflow run auto-release`. With no change file and no tag, it runs the
  knope `publish` workflow, which creates the missing tag and release.
- If the tag exists, `auto-release` has nothing to do. Rerun the failed jobs
  of the failed run with `gh run rerun <run-id> --failed`.

### Code map

- `src/main.rs`: the CLI, with the `share`, `mount`, `mcp`, `plug`,
  `unplug`, `status`, and `lint` commands.
- `src/mcp/`: the MCP server. `mod.rs` has the tools; a bank that `share` or
  `mount` starts runs in the server's process. `instructions.md` is what the
  server tells the agent: edit it to change how agents use the bank.
- `src/bank.rs`: the OKF operations behind `list`, `read`, `write`,
  `rename`, and `delete`.
- `src/memory.rs`: the registry of running memories, one per terminal
  session or MCP server, behind `status`.
- `src/plug/`: registers the MCP server with each harness. `pi/index.ts` is
  the pi extension and `agy/` the agy plugin; both are embedded, with the
  binary path written over `{{AGENT_KNOWLEDGE_BIN}}`.
- `src/sync.rs`: joins the mesh, finds peers, and runs the engine. Both
  commands run it.
- `src/host/`: what the engine needs from this machine: `disk.rs` (scan,
  stage, commit, unsafe-path checks), `store.rs` (device id and index),
  `net.rs` (the iroh transport), `topology.rs` (the link cap).
- `crates/agent-sync`: the sync engine. It does no I/O, so other hosts
  (agent-share, a browser) can reuse it.
- `src/status.rs`: the status file that a running memory writes, and the 📚
  block that `status` prints from it.
- `src/watch.rs`: the file watcher. It sends 1 tick after 300ms with no
  changes.
- `scripts/update-license.ts`: the `LICENSE` header rewrite for each release.

### How it works

The full spec is in [`docs/sync-protocol.md`](docs/sync-protocol.md).

- **The hash** is a habilis-network mesh id. The mesh finds peers (mDNS,
  DHT, relay) and is the trust boundary: each member publishes its sync
  device id and address in its own slice of the mesh `state` document.
- **The files** move over their own protocol on a separate iroh endpoint,
  like Syncthing's: each side keeps an index with a version vector per path,
  sends only what changed since the peer last saw it, and fetches 64 KiB
  chunks by their blake3 address from any peer that has them. A rename or an
  append moves no bytes the side already has.
- **Deletes** are tombstones, kept in the index, so a file deleted while a
  peer was offline does not come back.
- **Conflicts:** version vectors tell a newer edit from a concurrent one. Of
  2 concurrent edits, the newer mtime wins and the other is kept as a
  `.sync-conflict-` copy on every side. An edit beats a delete.
- **Links:** up to 16 per device (`AGENT_KNOWLEDGE_MAX_PEERS`). Past that,
  each device links to its neighbors on a ring of device ids, and a change
  crosses the ring hop by hop.
- **State on disk:** `<folder>/.agent-knowledge/` holds the device id, the
  index, and the staging files. It never syncs.
- **The status file:** the running process keeps its state in
  `<registry>/<session>.status.json`, beside its registry entry, and removes
  it when it stops. An MCP server registers as the session `mcp-<pid>`.
- **MCP:** the harness starts one server per session, so one bank per
  session follows from the process. Join and leave notices wait in a
  bounded queue and go out with the next tool result, since MCP logging is
  deprecated and a server cannot push to the model.
