# Task 19: Global Full-Text Search (FTS5) & Household Assistant MCP

Status: Done
Depends on: [Task 03](./03-runtime-binding-translation.md), [Task 06](./06-agent-meshing-and-bridges.md), [Task 12](./12-zero-api-key-agent-onboarding.md), [Task 18](./18-schema-lenses-and-unified-proposals.md)

## Goal
Turn Homestead into a first-class **personal data backend for daily AI assistants** (Identity B) and add instant household-wide search (Identity A):
1. **SQLite FTS5 global full-text index (`records_fts`):** Automatically index every dynamic collection record (flattened string/array/object fields + blob filenames/summaries) on write, delete, undelete, and startup backfill, exposed via `GET /v1/search`.
2. **Tiered persistent MCP data permissions:** Replace the temporary 24-hour-only read grant with explicit per-collection permission tiers chosen at OAuth approval (and editable in AI & Agents):
   - `read` — query, search, and get records (persistent until revoked).
   - `write` — direct `create_record` / `update_record` on low-stakes collections (e.g. `grocery_items`, `recipes`), audited in `changes` with 1-click Undo.
   - `propose` — mutations must go through `propose_changes` for admin approval (recommended for `documents`, `hsa_receipts`, `people`).
   - Optional `blobs:read` toggle — allows `read_blob` (bounded extracted text / image content for blobs referenced by permitted collections).
   - Orthogonal **Builder** toggle (`schema:read`, `sandboxes:write`, `proposals:write`).
3. **Household Assistant MCP tools:** Add `search_records`, `get_record`, `read_blob`, `list_links`, `create_record`, and `update_record` alongside all existing Builder tools in `crates/hub/src/mcp.rs`.

## Why
Today, 21+ of Homestead's 26 MCP tools exist solely to build apps in sandboxes, real collection reads expire after 24 hours, and `list_records` discourages daily use. Upgrading MCP with persistent per-collection permissions and FTS5 search directly answers *"why use Homestead when I can just ask my agent?"* — Claude, ChatGPT, Gemini, and Cursor become daily household assistants grounded in verified, shared family state.

## Architecture & Changes Required

### 1. FTS5 Full-Text Index (`crates/core/src/store.rs`, `crates/core/src/search.rs`)
- Add `CREATE VIRTUAL TABLE IF NOT EXISTS records_fts USING fts5(path UNINDEXED, collection UNINDEXED, owner UNINDEXED, title, body, tokenize='porter unicode61');`.
- Flatten each live record's JSON body into:
  - `title`: best human label (`title`, `name`, `item`, `display_name`, `merchant`, `merchant_or_org`, or record ID).
  - `body`: recursively extracted text values (strings, numbers, array items, `ext.*` text), bounded cleanly.
- Keep `records_fts` synchronized atomically inside `Store::create`, `Store::update`, `Store::delete` (removes from FTS), `Store::undelete` (re-inserts into FTS), and `Store::revert_change`.
- On `Store::open`, if `records_fts` is empty while live `records` exist, backfill all live records automatically.
- Expose `Store::search(&self, principal: &Principal, query: &str, collections: Option<&[String]>, limit: usize) -> Result<Vec<SearchHit>>`:
  - Sanitizes arbitrary user queries into safe FTS5 prefix/token queries (never crashes on punctuation like quotes, colons, or `-`).
  - Filters strictly by caller visibility (`owner`) and collection scopes (`<collection>:read` or `*:read`) — unauthorized collections never leak hits.
  - Returns `{ path, collection, id, title, snippet, rank, update_time }`.

### 2. Persistent Tiered OAuth Grants (`crates/core/src/oauth.rs`, `crates/core/src/auth.rs`, `crates/hub/src/oauth.rs`)
- Extend `agent_connections` with additive columns (migrated safely on open):
  - `write_scopes TEXT NOT NULL DEFAULT '[]'` (collections granted direct write).
  - `propose_scopes TEXT NOT NULL DEFAULT '[]'` (collections explicitly scoped to propose-only).
  - `blobs_read INTEGER NOT NULL DEFAULT 0` (whether `read_blob` is enabled).
  - `include_builder INTEGER NOT NULL DEFAULT 1` (whether `BUILD_SCOPES` are included).
- Allow `read_until` to be `NULL` (meaning **persistent until disconnected**) while keeping backwards compatibility with timed grants when `read_hours` is explicitly provided.
- Add `PATCH /v1/agent-connections/{id}` so an admin/member can adjust an agent's per-collection `read`/`write`/`propose`/`blobs_read`/`include_builder` permissions anytime without re-authorizing.
- Update `AuthorizeView.tsx` so approving an MCP client presents a clear permission matrix:
  - **Builder tools** toggle (`schema:read`, `sandboxes:write`, `proposals:write`).
  - **Household Data access** per collection (`None` | `Read` | `Read & Propose` | `Direct Write`), plus **Read attached files (`blobs:read`)** toggle.

### 3. HTTP Search & Assistant MCP Tools (`crates/hub/src/ops.rs`, `crates/hub/src/mcp.rs`, `crates/hub/src/lib.rs`)
- Add `GET /v1/search?q=&collection=&max_page_size=` (usable by the Console `⌘K` bar, native clients, and apps with collection read scopes).
- Add MCP tools in `crates/hub/src/mcp.rs`:
  - `search_records { query, collection?, limit? }`: runs FTS5 across permitted collections and returns matching hits with snippets.
  - `get_record { path }`: fetches a single record (checking `<collection>:read`) plus its outbound/inbound `links`.
  - `read_blob { blob, max_chars? }`: requires `blobs:read`; verifies caller can see the blob; returns text content for text/JSON/markdown blobs, base64 image content (bounded) for images, or metadata + size/MIME for binary PDFs/files.
  - `list_links { path?, kind?, direction? }`: lists cross-collection `links` filtered to records the caller is permitted to read.
  - `create_record { collection, id?, body }`: requires `<collection>:write` (direct write grant); rejects cleanly with an actionable hint to use `propose_changes` when the caller only has read/propose access.
  - `update_record { path, patch, if_match? }`: requires `<collection>:write`; updates via JSON Merge Patch with ETag check and full revision history.
- Update MCP `INSTRUCTIONS` so connected assistants understand both their **Household Assistant** workflow (search/read/create/propose on real data) and their **Builder** workflow (sandbox/validate/propose apps).

## Acceptance Criteria
- [ ] `Store::search` indexes created/updated/undeleted records, excludes soft-deleted records, handles punctuation safely, and enforces per-collection scopes.
- [ ] `GET /v1/search` returns ranked hits with snippets for admins, members, and scoped apps.
- [ ] OAuth approvals support persistent per-collection `read`, `write`, `propose`, and `blobs_read` grants, editable via `PATCH /v1/agent-connections/{id}`.
- [ ] All 6 new MCP tools (`search_records`, `get_record`, `read_blob`, `list_links`, `create_record`, `update_record`) enforce permissions and have automated integration tests in `crates/hub`.
- [ ] `AuthorizeView.tsx` renders the per-collection permission matrix cleanly.
- [ ] `cargo test` and `cargo clippy --all-targets -- -D warnings` pass with zero warnings.
