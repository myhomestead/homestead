# Task 07: Unified Web SDK, Dynamic `.d.ts` & Shared UI Kit

Status: Pending
Depends on: [Task 02](./02-app-schema-manifest-and-bindings.md), [Task 03](./03-runtime-binding-translation.md)
Design reference: [`docs/app-schemas-and-sdk.md`](../app-schemas-and-sdk.md#7-unified-app-client-library-contract)

## Goal
Level up `/_homestead/sdk.js` into a complete, ergonomic, reactive client library for bundled web apps; dynamically generate `/_homestead/sdk.d.ts` from the app's live schemas; and serve an optional `/_homestead/ui.css` stylesheet so apps look cohesive with Homestead out of the box.

## Why
App authors (and AI agents building apps) should be able to build live-updating, mobile-friendly, type-safe Homestead apps in a few dozen lines without reinventing pagination, polling, file downloads, or UI styling.

## Changes Required

### 1. Upgrade `sdk/js/homestead.js`
Add missing capabilities while staying 100% backwards-compatible with existing methods:
- **`hs.info()`**: fetches `GET /v1/homestead` (`display_name`, etc.).
- **`hs.types()`**: fetches `GET /v1/types` (returns live collection schemas).
- **`hs.records.listAll(collection, opts?)`**: automatically follows `next_page_token` (with a sensible safety cap, configurable via `limit`) and returns the full array of records.
- **`hs.records.undelete(path)`**: calls `POST /v1/{path}:undelete`.
- **`hs.records.watch(collection, onChange, opts?)`**:
  - Gets initial cursor via `GET /v1/changes` (or accepts `opts.since`), then loops on `GET /v1/changes?since=<cursor>&wait=25` using `AbortController`.
  - Filters incoming entries to `collection` (or passes all when `collection === "*"`), invokes `onChange(change)` for each change (`{ op, path, record? }`), handles transient network errors with exponential backoff (1s → 15s), and returns an `unsubscribe()` function that aborts cleanly!
- **`hs.blobs.download(path)`**: fetches `/v1/{path}:download` with Bearer token and returns a `Response` / `Blob` (plus `downloadText(path)` convenience).
- **`hs.blobs.delete(path)`**: calls `DELETE /v1/{path}`.
- **`hs.handlers.run(handler, input?)`**: clean namespace alongside existing `hs.runHandler` alias.
- **`hs.surfaces.{publish, get}` & `hs.notify(people, message, opts?)`**:
  - Add hub API routes allowing an app page (`Principal::App { id, person: Some(_), .. }`) with the appropriate manifest permission (`notifications:write`, declared surface) to call `POST /v1/apps/{id}:publishSurface`, `GET /v1/shares/{share_id}`, and `POST /v1/apps/{id}:notify` directly (eliminating dummy boilerplate handlers when a page simply wants to share a surface or send a notification!).
- Keep the Shadow DOM Home navigation bar (`mountHomeBar`) and automatic PWA `<head>` injection (`ensurePwaHead`) intact.

### 2. Dynamic TypeScript Definitions (`crates/hub/src/pages.rs` + `sdk/js/homestead.d.ts`)
- Update static `sdk/js/homestead.d.ts` to document the full new SDK surface (`watch`, `listAll`, `undelete`, `info`, `types`, `blobs.download`, `blobs.delete`, `handlers`, `surfaces`, `notify`, `links` in `HandlerAPI`).
- When an app origin (or `/v1/types:typescript`) requests `/_homestead/sdk.d.ts`, append generated TypeScript interfaces for the app's declared/bound collections (and `Person`) derived directly from `schema::Collection` (`string`, `enum` string unions, `number`, `boolean`, `Money`, nested `object`, `array`)!

### 3. Shared Optional UI Stylesheet (`sdk/js/ui.css`, served at `/_homestead/ui.css`)
- Create a small, zero-dependency stylesheet using Homestead's exact color tokens (`#F6F7F4` ground, `#FFFFFF` card, `#1F6F5C` accent, `#E2E5DF` hairline borders, `#1C2328` ink, `#5A6470` muted).
- Clean responsive defaults for `<main>`, `.hs-card`, `.hs-row`, `.hs-stack`, `.hs-btn`, `.hs-btn-primary`, `.hs-btn-danger`, `.hs-field`, `.hs-list`, `.hs-empty`, `.hs-pill` — touch-friendly (`min-height: 44px`) on phones!
- Serve at `/_homestead/ui.css` on every app origin via `crates/hub/src/pages.rs`.

## Acceptance Criteria
- `hs.records.watch("grocery_items", cb)` receives live updates within ~1s when another browser/phone creates, updates, or deletes a record, and stops cleanly when `unsubscribe()` is called.
- `GET /_homestead/sdk.d.ts` on an app origin contains generated TypeScript interfaces matching that app's declared `collections`.
- `GET /_homestead/ui.css` returns `200 OK` with `text/css` on app origins.
- App pages with `notifications:write` can call `hs.notify(...)` and `hs.surfaces.publish(...)` directly (and get `403` without the permission).

## Tests
- Hub API integration tests in `crates/hub/tests/api.rs`:
  - `GET /_homestead/sdk.d.ts` generates typed interfaces for a custom app collection (including `enum`, `money`, nested `object`).
  - `GET /_homestead/ui.css` served on app origins.
  - Permission-gated page `notify` and `surfaces.publish` endpoints.
- Node.js unit test for `sdk/js/homestead.js` (`node --test`) verifying `listAll` pagination, `watch` cursor advancement + `unsubscribe`, `undelete`, `blobs.download`, and `handlers.run` against a mock `fetch`.
- Run `cargo test`, `cargo clippy --all-targets -- -D warnings`, and `node --check sdk/js/homestead.js`.
