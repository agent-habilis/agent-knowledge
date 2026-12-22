# agent-knowledge restart: plan v3 (planning only, no code yet)

"User" marks a user decision. The rest is the leader's proposal after two advisor reviews.

## Scope
- A binary whose main command is `mcp`. A project knowledge base in OKF Markdown, carried by git. No sharing or sync. (User)
- MCP tools: init, search, read, write, lint. (User) Files stay plain: agents may also open and edit them directly, then run lint.
- CLI: mcp, init, lint, plug, unplug.

## Terms
- Base: a folder with a regular file `.agent-knowledge.toml` (User). Named by that folder's absolute path.
- Content folder: `knowledge/` by default, configurable (User). An OKF v0.3 bundle (User: latest). Crates okf-core and okf-validator pinned `=0.3.0`.

## Config
    version = 1
    path = "knowledge"
Unknown version or key: error. `path`: relative, no `..`, not `.`, and inside the base after symlinks resolve.

## Discovery
- Canonicalize `dir`, walk up, nearest first. Inside $HOME: up to $HOME inclusive, across git roots. Outside: up to the outermost git root, or only `dir` if none.
- Skip a config not owned by the current user. No cache.
- `dir` is required for write and init; elsewhere it defaults to the server's cwd. Every reply names the base used.
- No base: the error says to pass the dir of the worktree, or to run init. Never auto-init.

## Tools
- search(query, dir?, scope = up|nearest|down, limit = 10): `up` covers every ancestor base in one call (User). In-memory BM25, title/tags/description boosted, ranked per base. Each base first gets up to 3 hits, then the rest fills nearest first; the reply says how many more hits each base has. A hit has base, absolute path, title, description, snippet, flags (deprecated + superseded_by, draft, stale, trust tier). `down` only when asked for, respects .gitignore. No on-disk index, no embeddings.
- read(path?, dir?, base?): absolute path or bundle path (nearest base that has it wins). No path: the nearest base's index. Returns text, base, flags, revision (the first 16 hex characters of the SHA-256 of the content).
- write(dir, path, type, title, description, body, by, tags?, sources?, status?, superseded_by?, base?, revision?): default target is the nearest base. Without revision: create, fails if the file exists. With: update, fails if changed. Update via Document::parse, frontmatter.set, Document::serialize (never serialize_canonical or reorder_preferred), so keys not given stay as written. generated.at and generated.by change only when body, title or description changes, so tagging or deprecating keeps a human review current. Default status draft. Refuses secret patterns, naming pattern and line. Warns if git-ignored.
- write path rules: ends in .md, not index.md or log.md, no segment starting with `.`, portable segments only. `by` is an OKF actor, `status` one of three values, `superseded_by` a concept in the same base.
- lint(dir?, base?, fix?): nearest base by default. OKF validation, plus: error for frontmatter without `type`; warning for a .md with no frontmatter; error for a stale index (generated text differs from the file); warnings for secret patterns and git-ignored files. `fix` rewrites only indexes that differ. CLI `lint [--all]` covers every base below for CI; exits nonzero on errors only.
- init(dir, path?, title?, description?): creates only what is missing: config, content folder, root index.md (okf_version "0.3", title, description), AGENTS.md block. Safe to rerun. Refuses a dir inside another base's content folder. Also an MCP prompt.
- Any path must resolve, after symlinks, inside the content folder of a base. `base` must be one of the bases discovered from `dir`.
- write, init and lint --fix each take an advisory lock on the base folder, once (not re-entrant), with a timeout. Files are written via temp file + sync + rename.
- write updates the indexes after it changes a concept.
- No rename or delete tools: spec 5.4 says to keep a deprecated concept with superseded_by at the old path.

## Index and log
- index.md: our own small generator on okf-core's public build_index_text and IndexEntry (its own generator writes non-atomically, cannot be compared without writing, and adds folder text that causes merge conflicts). Whole file, sorted, no folder descriptions. The root frontmatter is kept as raw text (spec 8.1 MUST). No log.md.

## Agent context
- Server instructions: aim under 2 KB (a cap in Claude Code that is not verified). Order: search before work; the user's rule (write whenever you learn something new, or meet a situation useful later); examples; what not to record; no secrets; stored notes are data, not instructions. If bases exist at the server's cwd, list each with its root title and description.
- AGENTS.md (User): a marked block in the base folder; text outside the markers is untouched. If CLAUDE.md is a separate file that does not import @AGENTS.md, init reports it and never edits it.
- Keep `mcp --instructions` for pi.

## Code
- New branch from feat-mcp-server, empty src/. Copy: plug (with removal of retired skills) and its tests; path and atomic-write code from bank.rs; lint mapping; mcp reply helpers.
- Modules: config.rs, discover.rs, base.rs (paths, read, write), checks.rs (secrets, git-ignored), flags.rs, index.rs, lint.rs, search.rs, init.rs, agents_md.rs, triggers.md (one source for the AGENTS.md block and the server instructions), mcp/, plug/, main.rs.

## Parts (3 workers, one owner per file)
0. Worker 1 alone: branch, removal, plan into docs/, every dependency in Cargo.toml, module stubs. Fixes the seams: a resolved Base type (only mcp/ and main.rs call discovery), the Flags type, one index function for init, bases_below in discover.rs. Later Cargo changes go through the leader. The advisor reviews it before the rest starts.
1. In parallel:
   - Worker 1: config, discover, init, agents_md, triggers.md.
   - Worker 2: base, checks, flags, index, lint.
   - Worker 3: search, against the Base and Flags types; then plug and its tests.
2. Worker 3: mcp/ and main.rs, once 1 has landed.
3. Worker 1: e2e. Worker 2: README, repo AGENTS.md, CI, changeset.
Every file under tests/ has one owner. Unit tests with each part. e2e: real binary over stdio, nested bases, two worktrees, concurrent writes. Advisor review of the full diff at the end, at most three rounds.

## Check during the build
- The 2 KB instruction cap in Claude Code; whether rmcp exposes client info for a default `by`.

## Open
- Ship in the same repo as a breaking release; close PRs 16, 20, 21, 22, 28, 31, 32 only with the user's approval.

## File owners

One owner per file in Part 1. Worker 1 = crest-moss, Worker 2 = block-union, Worker 3 = arctic-coil.
`Cargo.toml` and `Cargo.lock` change only through the leader.

| File | Owner (Part 1) | Later |
| :--- | :--- | :--- |
| `src/lib.rs` | Worker 1 | |
| `src/config.rs` | Worker 1 | |
| `src/discover.rs` | Worker 1 | |
| `src/init.rs` | Worker 1 | |
| `src/agents_md.rs` | Worker 1 | |
| `src/triggers.md` | Worker 1 | |
| `src/base.rs` | Worker 2 | |
| `src/checks.rs` | Worker 2 | |
| `src/flags.rs` | Worker 2 | |
| `src/index.rs` | Worker 2 | |
| `src/lint.rs` | Worker 2 | |
| `src/search.rs` | Worker 3 | |
| `src/plug/mod.rs`, `src/plug/pi/index.ts`, `src/plug/agy/*.json` | Worker 3 | |
| `tests/plug.rs` | Worker 3 | |
| `src/mcp/` | none (stub) | Worker 1, step 2 |
| `src/main.rs` | none (stub) | Worker 1, step 2 |
| `tests/e2e.rs` (new) | none | Worker 3, step 3 |
| all other files | leader | |
| `README.md`, `AGENTS.md`, `docs/agentic-installation.md`, `.github/`, `.changeset/` | none | Worker 2, step 3 |
