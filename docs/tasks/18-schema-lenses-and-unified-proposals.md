# Task 18: Schema Lenses, Additive JS Transforms & Unified Proposals

Status: Done
Depends on: [Task 03](./03-runtime-binding-translation.md), [Task 05](./05-two-tier-schema-evolution.md), [Task 06](./06-agent-meshing-and-bridges.md), [Task 10](./10-app-security-and-undo.md)
Design reference: [`docs/app-schemas-and-sdk.md`](../app-schemas-and-sdk.md)

## Goal
Unify schema evolution, data transformation, bindings, record edits, and app installs into **one cohesive Proposal engine** backed by **lazy bidirectional schema lenses** and **additive-only JS transforms**:
1. **Unified `ops`-based Proposal engine:** Consolidate all 4 existing proposal kinds (`app_install`, `record_changes`, `schema_migration`, `upsert_binding`) into a single ordered, atomic `ops: Vec<ProposalOp>` pipeline with `SAVEPOINT` dry-run previews, atomic apply, and reverse-order undo (keeping existing API/MCP shapes as backwards-compatible shorthands).
2. **Lazy bidirectional schema lenses (`collection_lenses` + `records.schema_version`):** Evolve household collections in O(1) without rewriting records on disk or bloating `changes`, while keeping mixed-version devices working and making **undo clean even after post-migration writes**.
3. **Additive-only QuickJS transforms:** Support complex computed fields (e.g. parsing `"15 min"` → `prep_time_minutes: 15`, splitting `full_name`) via pure, stateless QuickJS functions that only populate *new* fields—never overwriting source fields—with opt-in lightweight backfill when an app needs to `filter` or `order_by` on the computed field.
4. **Proposals as the evolution ledger:** Track collection schema versions and history directly through applied proposals (including Tier 1 additive auto-evolutions), with cross-app blast-radius checks before approval.

## Why
Today, [`apply_schema_migration`](../../crates/core/src/bindings.rs) updates schema metadata (`collections`, `app_schemas`, `app_collection_bindings`) without evolving existing records, while `app_install`, `record_changes`, `schema_migration`, and `upsert_binding` are four separate proposal pipelines.

When an agent evolves a schema:
- **Eager in-place rewrites** bloat `changes` with full before-snapshots for every row and break undo as soon as a family member edits or creates a record after the migration.
- **Siloed proposal kinds** force agents to split a single logical change (e.g. evolving `recipes` v1 → v2, adding a transform/binding, and upgrading the app) into multiple uncoordinated proposals.

Lazy bidirectional lenses + additive-only JS transforms inside a single `ops`-based Proposal system solve both: O(1) apply, near-zero storage overhead, lossless undo even after post-migration writes, and privacy-preserving sandbox testing where agents never need read access to family data.

## Out of Scope (Deferred to Future Task)
- **Compaction / legacy field removal:** Materializing old `schema_version` rows on disk and dropping deprecated fields will be handled in a separate, explicit maintenance/compaction task (protected by a full Homestead backup via `crates/core/src/backup.rs`), rather than mixed into everyday undoable schema evolution.

---

## Architecture & Changes Required

### 1. Storage Model (`crates/core/src/store.rs`, `crates/core/src/bindings.rs`, `crates/core/src/proposal.rs`)

- **Collection & record versioning:**
  - Add `schema_version INTEGER NOT NULL DEFAULT 1` to `collections` (additive `ALTER TABLE` migration on open if missing).
  - Add `schema_version INTEGER NOT NULL DEFAULT 1` to `records` (defaults to `1` for all existing rows; newly written/updated records stamp the collection's current `schema_version`).
- **Bidirectional lens & additive transform chain (`collection_lenses`):**
  ```sql
  CREATE TABLE IF NOT EXISTS collection_lenses (
      id              TEXT PRIMARY KEY,          -- ln_...
      collection      TEXT NOT NULL,
      from_version    INTEGER NOT NULL,
      to_version      INTEGER NOT NULL,
      proposal_id     TEXT,                      -- applied proposal that created this step
      kind            TEXT NOT NULL,             -- 'declarative' | 'js_additive'
      spec_json       TEXT NOT NULL,             -- LensOp[] or { target_fields, script, backfilled }
      create_time     TEXT NOT NULL,
      UNIQUE (collection, from_version, to_version)
  );
  ```
- **Proposal-to-collection ledger index (`proposal_collections`):**
  ```sql
  CREATE TABLE IF NOT EXISTS proposal_collections (
      proposal_id     TEXT NOT NULL,
      collection      TEXT NOT NULL,
      from_version    INTEGER NOT NULL,
      to_version      INTEGER NOT NULL,
      PRIMARY KEY (proposal_id, collection)
  );
  ```
  Applied proposals *are* the schema evolution history; querying a collection's evolution timeline is a join on `proposal_collections` + `proposals`.

---

### 2. Schema Lenses & Additive JS Transforms (`crates/core/src/lenses.rs` + `crates/hub/src/runtime.rs`)

#### A. Declarative Bidirectional Lenses (`kind = "declarative"`)
Each declarative lens defines both `forward(v1 -> v2)` and `backward(v2 -> v1)` in Rust, plus CEL query rewrites:
- `rename_field`: `{ from: string, to: string }`
- `set_default`: `{ field: string, value: Value }` (forward fills missing field; backward strips if equal or preserves)
- `map_enum`: `{ field: string, forward: { old: new }, backward: { new: old }, default_forward?: string, default_backward?: string }`
- `wrap_array`: `{ field: string }` (scalar `v` ⇄ `[v]`; backward takes first element)
- `convert_money`: `{ field: string, default_currency: string }` (`number` ⇄ `{ amount, currency_code }`)
- `move_to_ext` / `promote_from_ext`: `{ field: string, namespace: string, ext_key: string }`

#### B. Additive-Only Pure JS Transforms (`kind = "js_additive"`)
For complex derivations that cannot be expressed declaratively (e.g., parsing `"15 min"` → `prep_time_minutes: 15`, splitting `full_name` → `first_name` + `last_name`):
- Declared with explicit `target_fields: Vec<String>` (all of which **must be new fields** on `to_version` that did not exist on `from_version`), `script: String`, and `backfill: bool` (default `false`).
- Runs in QuickJS (`crates/hub/src/runtime.rs`) in **pure, stateless mode**: no network, no `homestead.*` I/O, strict per-record timeout (e.g. 25 ms) and memory cap.
- Contract: `export function compute(record) { return { prep_time_minutes: ... }; }`
  - The hub enforces that returned keys are a subset of `target_fields`—source fields are **never** mutated or overwritten.
  - **Lazy mode (`backfill: false`, default):** `compute(record)` runs on read when projecting a record from `< to_version` to `>= to_version`, and its output is persisted on that record's next write.
  - **Opt-in lightweight backfill (`backfill: true`):** When an app needs to `filter` or `order_by` on a JS-computed field across all records, `approve` runs `compute(record)` over existing records and patches *only* `target_fields` (validating each result against `to_version`). Because source fields are untouched, no full before-snapshots are needed for undo—reverting simply strips `target_fields` or restores `from_version`.

#### C. Runtime Projection & CEL Query Rewriting (`crates/core/src/filter.rs`, `crates/hub/src/ops.rs`)
- **Reads (`GET`, `LIST`, `/v1/changes`):**
  - When a caller reads a record at `record.schema_version != target_version`, walk `collection_lenses` along the version chain (`from -> to` forward, or `to -> from` backward) before applying `app_collection_bindings` translation.
- **Writes (`POST`, `PATCH`):**
  - Upgrade the target record through the lens chain to the collection's current `schema_version`, apply the incoming patch, validate against the current `Collection` schema, and persist with `records.schema_version = current_version`.
  - If a v1 native app writes through a v1 binding, the binding/lens chain projects the write forward to the current collection schema transparently.
- **Querying (`filter` & `order_by`):**
  - For declarative lenses, rewrite CEL identifiers and enum/value literals across the active lens chain (extending the existing `field_map` AST rewrite in `crates/core/src/bindings.rs` and `crates/core/src/filter.rs`) so SQLite queries match records at *both* old and new `schema_version`s.
  - If a query filters or orders by a `js_additive` field that was **not** backfilled (`backfilled = false`) and un-upgraded rows still exist, return a clear `400 FailedPrecondition` hint (or surface a Steward/preview note advising `backfill: true`).

---

### 3. Unified `ProposalOp` Engine (`crates/core/src/proposal.rs`, `crates/hub/src/proposals.rs`)

Replace the 4 siloed proposal implementations with one `ops: Vec<ProposalOp>` pipeline:

```rust
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ProposalOp {
    AlterCollection {
        collection: String,
        spec: schema::Collection,
        #[serde(default)]
        lenses: Vec<lenses::LensStep>, // declarative lenses and/or js_additive transforms
    },
    MutateRecord(Change),              // existing Create / Update / Delete
    UpsertBinding(bindings::NewBinding),
    SyncAppSchema {
        app_id: String,
        from_version: u32,
        schema_version: u32,
        collections: Vec<schema::Collection>,
        resolutions: HashMap<String, bindings::CollectionResolution>,
    },
    InstallApp {
        files: BTreeMap<String, String>, // base64 file map
        sandbox_preview_url: Option<String>,
    },
}
```

#### Backwards Compatibility
- `POST /v1/proposals` accepts **either** `{ title, summary, ops: [...] }` **or** the legacy `kind`-based payloads (`app_install`, `record_changes`, `schema_migration`, `upsert_binding`), which normalize directly into `ops` on ingest.
- `proposal.kind` is retained on responses (derived automatically from `ops`, e.g. `"composite"` when multiple distinct op categories are present, or the matching legacy kind when single-purpose) so existing clients and filters keep working.

#### Unified Lifecycle: `SAVEPOINT` Preview → Atomic Apply → Reverse-Order Undo
1. **Dry-run Preview (`SAVEPOINT`):**
   - Open a SQLite `SAVEPOINT proposal_preview`, execute each op in `ops` sequentially against the real database, collect structured per-op preview reports, and **`ROLLBACK TO SAVEPOINT proposal_preview`**.
   - Sequential execution inside a savepoint ensures later ops see earlier ops' effects (e.g., `InstallApp` steward checks and `UpsertBinding` validation see the new schema from `AlterCollection`).
   - **Blast-radius analysis:** For every `AlterCollection` op, scan all `app_collection_bindings` and installed app manifests targeting that collection and report any bindings, CEL filters, defaults, or trigger handlers affected by removed/renamed/re-typed fields.
   - **Privacy boundary preserved:** Just like `upsert_binding` today in `view_proposal`, before/after sample record diffs are computed dynamically **only** when an admin (or caller with read scope) views the proposal—never persisted in `proposals.preview` or leaked to an agent without read grants.
2. **Atomic `approve`:**
   - Execute `ops` inside a single SQLite transaction, emitting one compact `UndoEntry` per op into `proposal.result.undo`.
   - Any validation failure (e.g., a JS `compute()` returning an invalid type for `target_fields`) rolls back the entire transaction cleanly.
   - Tier 1 additive auto-evolutions (`POST /v1/apps/{id}:syncSchema`) also record an already-`applied` proposal (`decider = "system:auto_evolve"`) so every schema change appears in the same ledger.
3. **Reverse-Order `revert`:**
   - Walk `proposal.result.undo` in reverse inside one SQLite transaction:
     - `InstallApp` → `rollback_app` / `uninstall_app`
     - `UpsertBinding` → restore `previous_binding` / delete
     - `SyncAppSchema` → restore/delete `app_schemas` row
     - `AlterCollection` (declarative lens) → restore `collections` to `from_version` and mark/remove the lens step. **Untouched records on disk remain `from_version` (0 writes); records written at `to_version` after the migration are projected back through the reverse lens (`to_version -> from_version`)**, so post-migration edits are preserved!
     - `AlterCollection` (`js_additive`) → restore `collections` to `from_version` and (if backfilled) strip only `target_fields` via merge-patch; source fields and post-migration edits to other fields remain intact!
     - `MutateRecord` → existing optimistic revision check + restore from `changes`.
   - Only refuse revert if a *newer* schema evolution (`collections.schema_version != to_version`) has already been stacked on top of this collection (strict stack order for schema versions).

---

### 4. Native `:syncSchema` Amendment, MCP Tools & Console UI

- **Amending open proposals (`PATCH /v1/proposals/{id}`):**
  - When a native app's `:syncSchema` opens a breaking proposal (`[SyncAppSchema, AlterCollection]`), an admin or agent can amend the open proposal to attach declarative lenses, additive JS transforms, or compatibility `UpsertBinding` ops—automatically re-running the `SAVEPOINT` preview until validation errors reach `0`.
- **MCP (`crates/hub/src/mcp.rs`):**
  - Add `sandbox_test_proposal(sandbox_id, ops)` — runs the exact `SAVEPOINT` preview + optional apply inside a sandbox so agents can verify lenses, JS `compute()` scripts, CEL queries, and blast radius against synthetic edge-case data before proposing for real.
  - Add `propose(title, summary, ops)` — unified proposal creation tool (keeping `propose_app`, `propose_binding`, and `propose_changes` as thin wrappers that construct `ops`).
  - Update `docs/building.md` to teach agents the lens-first, additive-JS workflow.
- **Console (`crates/hub/console/app.js`):**
  - Replace the `if (p.kind === ...)` preview renderer with a composable list of per-op cards (`AlterCollection` schema diff + lens summary + blast radius + admin-only sample diffs, `UpsertBinding`, `InstallApp` permissions, `MutateRecord` diffs) sharing one **Approve / Reject / Undo** action bar.
  - Add a **Schema History** view per collection (powered by `proposal_collections`) showing every evolution step and its 1-click Undo status.

---

## Acceptance Criteria
- Existing `app_install`, `record_changes`, `schema_migration`, and `upsert_binding` API and MCP tests pass unchanged via the unified `ops` engine.
- Approving a compound proposal (`AlterCollection` + declarative lens + `UpsertBinding` + `InstallApp`) succeeds atomically, rewrites **0** existing records on disk, and writes **0** bulk snapshot rows to `changes`.
- Reading and filtering (`filter`, `order_by`) a collection with mixed `schema_version = 1` and `schema_version = 2` rows returns consistent v2 shapes via declarative lenses and CEL rewriting.
- Reverting a declarative-lens proposal **after** a family member created and edited v2 records succeeds cleanly, projecting those new/edited records back to v1 without losing their edits.
- An additive JS transform (`compute(record)`) cannot overwrite or delete existing source fields (enforced by the hub, rejected with `400` during preview/sandbox test); works both lazily (`backfill: false`) and with opt-in lightweight backfill (`backfill: true`); and reverts cleanly without destroying source fields or post-migration edits.
- Previewing a proposal as an agent without collection read scopes never exposes real household record samples; viewing the same proposal as an admin displays live before/after sample diffs.
- Blast-radius analysis flags other apps whose bindings or CEL filters reference a changed/renamed field.

## Tests
- **Unit tests (`crates/core/src/lenses.rs`, `crates/core/src/proposal.rs`, `crates/core/src/filter.rs`):**
  - Round-trip forward/backward tests for every declarative lens op and multi-hop chains (`v1 ⇄ v2 ⇄ v3`).
  - CEL `filter` and `order_by` rewriting across declarative lenses.
  - Normalization of all 4 legacy proposal kinds into `ProposalOp`.
- **Integration tests (`crates/hub/tests/api.rs`):**
  - Compound proposal `SAVEPOINT` preview (confirming zero DB mutation on preview, and rollback on mid-proposal failure during approve).
  - Lazy v1 → v2 read/write + post-migration v2 edits + clean `revert` back to v1 preserving edits.
  - Additive JS transform (`backfill: false` and `backfill: true`), rejection of source-field overwrite attempts, timeout enforcement, and clean revert.
  - Privacy test: agent without read scopes gets `sample_diffs: []`; admin gets live diffs.
  - Cross-app blast-radius detection and `PATCH /v1/proposals/{id}` amendment of a `:syncSchema` proposal.
  - MCP `sandbox_test_proposal` + `propose` end-to-end loop.
- Run `cargo test`, `cargo clippy --all-targets -- -D warnings`, and `node --check crates/hub/console/app.js`.
