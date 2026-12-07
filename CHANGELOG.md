## 0.2.0 (2026-12-07)

### Breaking Changes

#### A Syncthing-style sync engine

Files now sync over their own protocol on a separate iroh endpoint, with an index per folder in
`<folder>/.agent-knowledge/`: version vectors and tombstones per path, delta index exchange, and
64 KiB blake3 chunks fetched from any peer that has them. Concurrent edits keep the losing side as
a `.sync-conflict-` copy, and a delete made while a peer was offline stays a delete. A device
holds at most 16 links (`AGENT_KNOWLEDGE_MAX_PEERS`).

The wire protocol is new: a peer on 0.1.x does not sync with this version.

## 0.1.1 (2026-11-14)

### Features

#### Release on Homebrew

Install with `brew install agent-habilis/tap/agent-knowledge`. Each release
ships prebuilt binaries for macOS and Linux, on arm64 and x86_64.
