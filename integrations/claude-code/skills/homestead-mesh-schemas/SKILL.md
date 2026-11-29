---
name: homestead-mesh-schemas
description: Connects and meshes schemas across Homestead apps using declarative collection bindings, ext namespaces, reactive bridges, and two-tier schema evolution. Use when asked to link two apps together, share a collection, resolve overlapping collections, or migrate a schema.
---

Because Homestead ships only `people` and `blobs` as platform primitives, apps declare their own domain collections and mesh together without breaking each other.

## Choosing the right meshing pattern

| Goal | Pattern |
| --- | --- |
| Two apps represent the same entities with different names/fields (e.g. `chores` ↔ `tasks`) | **Declarative binding** (`app_collection_bindings`) |
| An app adds its own metadata to another app's records (e.g. tags, scores, notes) | **`<collection>:extend`** + `ext.<app_namespace>` |
| Action in one collection should create/update records in a different domain (e.g. `meal_plans` → `grocery_items`) | **Reactive Bridge app** (`triggers` + `homestead.links`) |

## Declarative bindings workflow (via MCP)

1. Call `list_schemas` to inspect all registered household `collections`, saved `app_schemas`, and active `bindings`.
2. Call `suggest_bindings` with `app_id` / `source_collection` / `target_collection` to evaluate candidate `field_map` mappings.
3. Call `propose_binding` to open an `upsert_binding` Proposal with:
   - `app_id`, `app_collection`, `target_collection`
   - `field_map`: maps the app's field names → household target field names
   - optional CEL `filter` (scopes which target records the app sees)
   - optional `defaults` (applied on record creation)
4. Every unmapped app-local field automatically spills over into `ext.<app_namespace>.<field>` — never lost, never colliding with other apps.
5. The hub transparently translates HTTP CRUD, `GET /v1/changes`, QuickJS `homestead.records.*`, and `triggers` through the binding.

## Two-tier schema evolution

When updating `collections` in `manifest.json` (and bumping `schema_version`):

- **Tier 1 — Additive (automatic):** Adding optional fields, adding new `enum` values, relaxing `required: true` → `false`, updating descriptions, or adding a non-colliding collection. Prior-version bindings stay intact so mixed-version clients coexist via `X-Homestead-Schema-Version`.
- **Tier 2 — Breaking (proposal required):** Changing a field's `kind`, adding a new `required` field, removing/renaming a mapped field, or colliding with an existing collection name. Opens a `schema_migration` Proposal for admin review without interrupting running versions.

## Rules

- Never put app-specific fields at the top level of another app's collection; keep them in `ext.<your_namespace>`.
- Two apps can never share the same `ext` namespace.
- Always explain the data mapping in plain household language in the proposal summary so an admin can approve it with confidence.
