# Task 06: Agent Meshing Tools, Generic Steward & Reactive Bridges

Status: Pending
Depends on: [Task 03](./03-runtime-binding-translation.md), [Task 05](./05-two-tier-schema-evolution.md)
Design reference: [`docs/app-schemas-and-sdk.md`](../app-schemas-and-sdk.md#1-core-principles)

## Goal
Equip builder and steward agents with first-class tools to mesh schemas across apps—both **declarative bindings** (1-to-1 mappings) and **reactive Bridges** (cross-domain trigger handlers + `links` with loop guards)—and make the Steward operate generically over dynamic household collections instead of hardcoded domain types.

## Why
Once apps define their own schemas freely, AI agents become the glue that makes your Homestead feel unified: meshing overlapping apps via bindings, linking cross-domain workflows (like `meal_plans -> grocery_items`), and deduplicating/curating dynamic collections safely via Proposals.

## Changes Required

### 1. Generic Steward (`crates/core/src/steward.rs`)
- Remove hardcoded `"receipts"`, `"transactions"`, `"events"`, `"places"`, `"photos"`, `"documents"`, `"tasks"` `match` arms from duplicate detection.
- Replace with schema-driven duplicate heuristics inspecting `store.collections()?`:
  - Identify primary label fields (`title`, `name`, `display_name`, `merchant`, `description`, or first required `String` field), timestamp fields (`Kind::Timestamp`), money fields (`Kind::Money`), and blob references (`Reference { collection: "blobs" }`).
  - Detect likely duplicates generically across *any* app-defined collection (e.g. same `blob`, or matching normalized primary label + same day/money amount) and re-point `Reference` fields dynamically using `Collection.fields`!
- Add Steward review checks for new app installs/approvals:
  - Flag schema overlaps with existing household collections and include suggested `field_map` bindings in review notes.

### 2. Handler `links` API & Loop Protection (`crates/hub/src/runtime.rs`)
- Expose `homestead.links` inside sandboxed JS handlers so agent-written Bridges can track cross-collection relationships cleanly without duplicating records:
  - `homestead.links.create(from_path, relation, to_path)`
  - `homestead.links.list(path, options?)` (returns linked paths by `relation` / direction)
  - `homestead.links.delete(from_path, relation, to_path)`
- Enforce **trigger loop protection** in `crates/hub/src/runtime.rs`:
  - Include `actor` on trigger events (`{ type: "record.create", path, record, actor }`) so handlers know who caused the change.
  - Skip re-firing an app's own trigger on writes performed by `apps/{same_app_id}` (and cap chained trigger depth across multiple bridge apps, e.g. max depth 4, so two bridges can never infinite-loop!).

### 3. MCP Tools for Agent Meshing (`crates/hub/src/mcp.rs`)
- Update MCP resources & builder guide (`docs/agents.md` / embedded prompt) to reflect app-defined schemas (no hardcoded core domain types!).
- Add MCP tools for agents:
  - `list_schemas`: returns all household `collections`, installed `app_schemas`, and active `bindings`.
  - `suggest_bindings`: runs `suggest_overlaps` for an app or pair of collections and returns candidate `field_map` proposals.
  - `propose_binding`: creates a Homestead Proposal (`upsert_binding`) so an admin can review and approve a declarative mapping with 1 click (including a dry-run preview showing how existing records project through the proposed binding!).
  - *(Existing `propose_app` / sandbox workflow already supports proposing reactive Bridge apps with `triggers` + `homestead.links`!)*

## Acceptance Criteria
- Steward finds duplicates and repoints references on a brand-new, dynamically registered collection (e.g. `recipes` or `expenses`) with zero hardcoded type knowledge.
- An agent-written Bridge handler triggered on `meal_plans` creates linked `grocery_items` via `homestead.links`, updates them on edits without creating duplicates, and cannot trigger an infinite loop.
- MCP agent can call `list_schemas`, `suggest_bindings`, and `propose_binding`; approving the Proposal activates the binding immediately.

## Tests
- Unit tests in `crates/core/src/steward.rs` on custom dynamic collections (duplicate detection + reference repointing).
- Integration tests in `crates/hub/tests/api.rs` for:
  - Reactive Bridge using `triggers` + `homestead.links` + loop prevention.
  - MCP `list_schemas`, `suggest_bindings`, and `propose_binding` → approve → verify live translation.
- Run `cargo test` and `cargo clippy --all-targets -- -D warnings`.
