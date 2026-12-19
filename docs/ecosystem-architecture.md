# Ecosystem Architecture: Homebase, Homestead, Homestead App & Remote Control

Status: Active architectural design.

## 1. Vision: Four Focused Projects, One Cohesive Stack

The Homestead ecosystem separates the **AI-native personal backend** from the
**opinionated private app platform**, the **macOS desktop companion**, and the
**E2E-encrypted remote proxy**—so each project has a crystal-clear audience,
mental model, and release artifact while sharing a single foundation.

```mermaid
flowchart TB
    app["homestead-app<br/>Native macOS menu-bar companion & Setup Assistant"]
    homestead["homestead<br/>Opinionated Private Software App Platform<br/>(manifests, OXC TSX, QuickJS sandboxes, Registry, Surfaces)"]
    homebase["homebase<br/>Single-Binary AI-Native AEP Backend<br/>(SQLite, AEP REST + OpenAPI, Client SDK, MCP, AI, Data UI, CLI)"]
    rc["homestead-remote-control<br/>Zero-Knowledge E2E Encrypted TLS SNI-Splicing Proxy"]

    app -->|supervises| homestead
    homestead -->|embeds & extends| homebase
    homebase -.->|optional outbound E2E tunnel| rc
    homestead -.->|optional outbound E2E tunnel| rc
```

| Project | Artifact | Audience & One-Line Pitch |
| --- | --- | --- |
| **`homebase`** | Single binary (`homebase`) + Rust library crates + JS/TS SDK (`@homebase/sdk`) | **AI-native, AEP-compliant single-binary backend** (SQLite, Data UI, offline-first Client SDK, live OpenAPI, OAuth 2.1 MCP server, brokered local-first AI, encrypted backups). Achieves PocketBase-class backend use cases with AEP standards and AI built into the core—without global privileged `pb_hooks`. |
| **`homestead`** | Single binary (`homestead`) embedding `homebase` + starter apps & GitHub Registry | **Opinionated private software app platform** built on `homebase`. Adds declarative `manifest.json` apps, zero-build Rust OXC TSX compilation, isolated per-app origins, zero-network QuickJS triggers/schedules/RPC handlers, throwaway AI preview sandboxes, static security review (`steward`), Guest Surfaces, and 1-click per-app Undo. |
| **`homestead-app`** | Native macOS `.app` / `.dmg` (`desktop-macos/`) | **Effortless Mac companion** that supervises `homestead` in the menu bar with Start at login, wake lock while plugged in, native Quick Start onboarding, and printable Recovery Kit. |
| **`homestead-remote-control`** | Tiny single binary (`homestead-remote-control`, currently `crates/relay`) | **Zero-knowledge E2E-encrypted public HTTPS proxy.** Inspects only TLS SNI and splices ciphertext straight to your home machine—TLS terminates at home. Works identically for standalone `homebase` or full `homestead`. |

---

## 2. Where the App Model Lives (and Why)

**The app model lives in `homestead`, built cleanly on top of `homebase`.**

- **Why keep it out of `homebase`?**
  Developers choosing `homebase` for a Next.js app, Vite frontend, mobile app,
  CLI tool, or AI agent workflow want a **lean, unopinionated backend**: SQLite,
  AEP REST + live OpenAPI, typed offline-first Client SDK, Data UI, OAuth 2.1
  MCP server, brokered AI, and encrypted backups. They should never have to
  learn `manifest.json`, QuickJS sandboxes, `*.apps.localhost`, or an App
  Registry just to store records and connect Claude or Cursor.
- **Why make `homestead` embed `homebase`?**
  Just as PocketBase works both as a standalone binary and as an embedded Go
  framework, `homebase` ships both as a standalone binary (`homebase`) and as
  embeddable Rust library crates (`homebase-core`, `homebase-server`).
  `homestead` embeds `homebase` and layers the **private software app model**
  on top—still delivering a single binary (`homestead`) with zero extra services
  to manage.

### Critical Primitives Kept Inside `homebase`

Four safety and interoperability primitives belong **in `homebase`** (not only
in `homestead`) because standalone `homebase` users—especially with AI agents
and multiple external apps sharing one vault—benefit from them directly:

1. **Append-only `changes` log, AEP-162 revisions, and actor-tagged Undo:**
   Every write records its `actor` (`people/...`, `apps/...`, OAuth client).
   Standalone `homebase` gets revision history and per-client/per-agent Undo;
   `homestead` gets 1-click per-app Undo on top of the exact same store.
2. **Scoped `ext.<namespace>` extensions and typed `links`:**
   Multiple external apps (or bundled Homestead apps) can annotate shared
   collections without stomping on each other's top-level fields and wire typed
   cross-collection relationships.
3. **Brokered local-first AI (`ai:use`, `ai:vision`, `local_only` locks, quotas):**
   External Client SDK apps and scripts get the exact same local Ollama / LM
   Studio (or single BYO cloud key) capability tiers without scattering LLM API
   keys across clients.
4. **Live AEP OpenAPI 3.1 (`x-aep-resource`) + branded TypeScript typegen + offline-first Client SDK:**
   Any collection created in `homebase` immediately gets multi-language SDK
   generation, `aepcli` compatibility, branded AEP-122 paths, typed CEL
   filtering (online + offline), and AEP-134/154 `mutate()` CAS retries.

---

## 3. Exact Ownership Matrix

| Capability | Owner | Current Location in Repo |
| --- | --- | --- |
| SQLite `Store`, dynamic `collections`, AEP-122/131–136/154/158/160/162/164/231 | **`homebase`** | `crates/core/src/{store,schema,filter,merge,ids,timefmt,feed,access,error}.rs` |
| Global FTS5 search (`GET /v1/search`) | **`homebase`** | `crates/core/src/search.rs` |
| Content-addressed `blobs` + `blobs:inspect` | **`homebase`** | `crates/core/src/blob.rs`, `crates/hub/src/{blobs,preprocess}.rs` |
| Auth (Passkeys, sessions, invites, scoped tokens, OAuth 2.1 + PKCE, `auth_events`) | **`homebase`** | `crates/core/src/{auth,oauth}.rs`, `crates/hub/src/{auth,oauth,pairing}.rs` |
| Brokered AI service (`ai/capabilities`, `ai:generate`, Ollama/LM Studio/BYO, quotas) | **`homebase`** | `crates/core/src/ai.rs`, `crates/hub/src/ai.rs` |
| Encrypted deduplicated backups & recovery key | **`homebase`** | `crates/core/src/backup.rs`, `crates/hub/src/backups.rs` |
| Live AEP OpenAPI 3.1, TypeScript typegen, Bearer-only CORS, `/v1/changes` sync | **`homebase`** | `crates/hub/src/{openapi,sync,lib}.rs` |
| Core MCP Server (7 Data Assistant tools + schema inspection/creation) | **`homebase`** | `crates/hub/src/mcp.rs` (assistant tools) |
| Remote access clients (Remote Control tunnel client, Tailscale, Cloudflare Tunnel, LAN mDNS) | **`homebase`** | `crates/hub/src/{frontdoor,frontdoor_api,frontdoor_policy,tailscale,cloudflare,lan,hosts}.rs` |
| Standalone AEP Client SDK (`createClient`, OAuth PKCE, `cel`, offline sync) | **`homebase`** | `sdk/js/` |
| Data/Admin Console UI (Data Explorer, Schema Editor, People & Tokens, AI & MCP, Remote Access, Settings) | **`homebase`** | `web/src/console/views/{Setup,SignIn,Authorize,DataExplorer,Collection,Record,People,Person,AiAgents,FrontDoor,Settings}View.tsx` |
| Declarative app bundles (`manifest.json`), `~/homestead/apps/` workspace, live disk sync | **`homestead`** | `crates/core/src/{app,app_disk,skills}.rs` |
| Zero-build Rust OXC TSX bundler + shared React/shadcn runtime + isolated per-app origins (`*.apps.<host>`) | **`homestead`** | `crates/hub/src/{bundler,pages}.rs`, `web/src/runtime/` |
| Zero-network QuickJS handlers (`triggers`, `schedules`, `from_pages` RPC) + worker pool | **`homestead`** | `crates/hub/src/runtime.rs` |
| Throwaway in-memory preview sandboxes + 15 MCP App Builder tools | **`homestead`** | `crates/hub/src/sandboxes.rs`, `crates/hub/src/mcp.rs` (builder tools) |
| Static security review (`steward`), Ed25519 bundle signing, GitHub App Registry, Advisories | **`homestead`** | `crates/core/src/{steward,registry,examples,seed}.rs`, `crates/hub/src/registry.rs`, `examples/`, `registry/` |
| Guest Surfaces (curated snapshot shares + responses) | **`homestead`** | `crates/core/src/share.rs`, `crates/hub/src/surfaces.rs` |
| App Platform Console UI (Home Screen launcher, Household Home, Apps & Registry, App Detail, Undo) | **`homestead`** | `web/src/console/views/{HomeScreen,Home,Apps,AppDetail}View.tsx` |
| macOS menu-bar supervisor, Setup Assistant, wake lock, Recovery Kit PDF | **`homestead-app`** | `desktop-macos/` |
| Zero-knowledge SNI-splicing TLS relay server | **`homestead-remote-control`** | `crates/relay/` |

---

## 4. Target Workspace & Crate Graph

Keep all Rust crates in **one Cargo workspace** while stabilizing the boundary
so there is zero multi-repo version skew, while still compiling four clean,
independent binaries:

```text
crates/
├── homebase-core/           # Pure library: SQLite Store, AEP CRUD/CEL/FTS5, blobs, auth/OAuth, AI, backups
├── homebase-server/         # Library: Axum AEP router, OpenAPI, CORS, MCP data server, remote-access clients, extension traits
├── homebase/                # Binary (`homebase`): standalone server + developer CLI (serve, collections, query, search, typegen, openapi, token, backup, mcp)
├── homestead-apps/          # Library: manifests, app_disk, OXC bundler, QuickJS runtime, steward, registry, sandboxes, surfaces, MCP builder tools
├── homestead/               # Binary (`homestead`): embeds `homebase-server` + mounts `homestead-apps` + full app CLI
└── remote-control/          # Binary (`homestead-remote-control`, currently `crates/relay`): zero dependency on homebase/homestead

sdk/js/                      # `@homebase/sdk` (also bundled by homestead at `/_homestead/sdk.js`)
web/                         # Shared React Console (feature-gated via `/v1/capabilities`) + Homestead app runtime
desktop-macos/               # `homestead-app` SwiftUI menu-bar companion
examples/ & registry/        # Homestead starter apps & GitHub App Registry
```

```mermaid
flowchart LR
    hb_core["homebase-core"]
    hb_srv["homebase-server"]
    hb_bin["homebase (bin)"]
    hs_apps["homestead-apps"]
    hs_bin["homestead (bin)"]
    rc_bin["homestead-remote-control (bin)"]
    mac["homestead-app (Swift)"]

    hb_srv --> hb_core
    hb_bin --> hb_srv
    hs_apps --> hb_core
    hs_apps --> hb_srv
    hs_bin --> hb_srv
    hs_bin --> hs_apps
    mac -.->|bundles & supervises| hs_bin
```

Notice the compile-time payoff: **`homebase` compiles with zero OXC and zero
QuickJS dependencies**, producing a smaller, faster single binary closer to
PocketBase's footprint, while **`homestead`** adds OXC + QuickJS + starter
apps on top.

---

## 5. Exact Extension Seams Between `homebase` and `homestead`

An audit of the current codebase shows only ~15 direct cross-references between
the backend core and the app platform. Replacing them with five narrow traits
decouples the two layers cleanly:

### 5.1 `StoreExtension` & `BackupContribution` (`homebase-core`)
- Currently `crates/core/src/store.rs` executes `app::SCHEMA`,
  `app::RUNS_SCHEMA`, and `share::SCHEMA` directly, and
  `crates/core/src/backup.rs` reads `app_disk` files directly.
- **Design:**
  - `Store::open_with_extensions(path, extensions)` runs each extension's
    idempotent SQL schema migrations inside the same SQLite database.
  - `BackupContribution` lets `homestead-apps` supply optional extra files (e.g.
    live on-disk app bundles under `apps_dir`) to include in encrypted
    deduplicated snapshots and restore cleanly without `homebase-core` knowing
    about `app_disk`.
  - Move the trivial `default_namespace(id)` helper (`id.replace('-', "_")`)
    into `homebase-core::ids`.

### 5.2 `ChangeObserver` & `SchemaObserver` (`homebase-core` → `homestead-apps`)
- Currently `crates/hub/src/lib.rs` calls `pages::refresh_all_app_ide_files`
  after `POST /v1/types`, and `runtime.rs` watches record writes to fire
  QuickJS triggers.
- **Design:**
  - `homebase-core` notifies registered observers on:
    - `on_record_change(event: RecordChangeEvent)` (collection, op, path,
      record, actor) → `homestead-apps` enqueues matching QuickJS `triggers`.
    - `on_schema_change()` (collection created/merged/deleted) →
      `homestead-apps` refreshes `.homestead/schema.json` and
      `.homestead/homestead.d.ts` in the workspace folder.

### 5.3 `McpToolProvider` (`homebase-server` → `homestead-apps`)
- Currently `crates/hub/src/mcp.rs` registers all 22 tools in one module and
  calls `crate::registry` directly.
- **Design:**
  - `homebase-server`'s `/mcp` server owns the **core Data & Schema tools**
    (`search_records`, `list_records`, `get_record`, `read_blob`, `list_links`,
    `create_record`, `update_record`, `list_schemas`, plus `describe_homebase`).
  - `McpToolProvider` allows an embedder to register additional MCP tools,
    resources, and prompts. `homestead-apps` registers its **15 App Builder &
    Sandbox tools** (`get_example`, `get_app_files`, `list_registry_apps`,
    `get_registry_app_files`, `validate_app`, `create_sandbox`,
    `sandbox_*`, etc.) cleanly through this trait.

### 5.4 `RouterExtension` & `HostClassifier` (`homebase-server` → `homestead-apps`)
- Currently `crates/hub/src/lib.rs` wires `/v1/apps*`, `/v1/registry*`,
  `/v1/shares*`, `/v1/sandboxes*`, and `pages::fallback`, and
  `frontdoor_policy.rs` calls `pages::app_from_host(host)`.
- **Design:**
  - `HomebaseServer::builder(store, config)` exposes:
    - `.with_router(ext_router)` — mounts `homestead-apps` routes (`/v1/apps*`,
      `/v1/registry*`, `/v1/shares*`, `/v1/sandboxes*`, `/i/{invite}`) and
      preview-sandbox middleware.
    - `.with_fallback(app_origin_fallback)` — serves isolated `*.apps.<host>`
      origins and OXC-compiled TSX pages.
    - `.with_host_classifier(classifier)` — lets `frontdoor_policy` identify
      app origins and enforce app-origin gate cookies without importing `pages`.

### 5.5 Shared Console Capabilities (`GET /v1/capabilities`)
- Instead of maintaining two separate React admin consoles, `web/` reads a tiny
  capabilities object at boot:
  ```json
  {
    "edition": "homebase",
    "features": {
      "apps": false,
      "registry": false,
      "surfaces": false,
      "sandboxes": false
    }
  }
  ```
- When served by **`homebase`**, the console renders a focused developer UI:
  **Data Explorer (with Create/Edit Collection)**, **People & API Tokens**,
  **AI & MCP**, **Remote Access**, and **Settings / Backups** (defaulting to
  Data Explorer at `#/`).
- When served by **`homestead`**, `features.apps = true` unlocks the **Home
  Screen app launcher**, **Apps & Registry**, **App Detail / 1-click Undo**,
  and **Guest Surfaces**.

---

## 6. Developer & User Experience Across All Four Projects

### `homebase` (Developer / AI-Builder Backend)
```sh
homebase serve --open                        # single binary, SQLite + Data UI + MCP + OpenAPI
homebase token create --name web-app --scopes "recipes:write,blobs:write,ai:use"
homebase typegen --out src/homebase.d.ts     # branded AEP-122 types
homebase openapi --out openapi.json          # live x-aep-resource OpenAPI 3.1 (works with aepcli)
claude mcp add --transport http homebase http://localhost:8787/mcp
```
External apps connect with `createClient<CollectionRecordMap>({ url, token | auth })`
using `@homebase/sdk`—getting offline-first sync, typed CEL queries, ETag CAS
`mutate()`, FTS5 search, and local-first `ai.extract()` with zero hooks to wire.

### `homestead` (Private Software App Platform)
```sh
homestead up --open                          # embeds homebase + app platform + starter apps
homestead apps install receipts              # 1-click from GitHub App Registry with static review
homestead new meal-planner --template react  # zero-build TSX + QuickJS handlers in ~/homestead/apps/
homestead dev                                # isolated in-memory preview sandbox
homestead deploy                             # Ed25519-signed install with 1-click Undo
```

### `homestead-remote-control` (Zero-Knowledge E2E Proxy)
```sh
homestead-remote-control --domain rc.example.com \
  --registry /var/lib/remote-control/names.json \
  --hubs 0.0.0.0:7835 --tls 0.0.0.0:443 --http 0.0.0.0:80
```
Both `homebase` and `homestead` connect outbound using the same
`homestead-relay://...` URI and terminate TLS locally on the home machine.

### `homestead-app` (macOS Companion)
Native SwiftUI menu-bar app wrapping `homestead` (with Start at login, keep Mac
awake while plugged in, Setup Assistant, QR phone pairing, and printable
Recovery Kit).

---

## 7. Phased Migration Plan (Always-Green, Zero Big-Bang)

1. **Phase 1 — Decouple Seams in Place (Non-Breaking):**
   Introduce `StoreExtension`, `BackupContribution`, `ChangeObserver`,
   `SchemaObserver`, `McpToolProvider`, `HostClassifier`, and
   `GET /v1/capabilities` inside the current crates (`crates/core`,
   `crates/hub`). All existing tests stay 100% green at every commit.
2. **Phase 2 — Split Workspace Crates & Ship the `homebase` Binary:**
   Extract `crates/homebase-core`, `crates/homebase-server`, `crates/homebase`,
   `crates/homestead-apps`, and `crates/homestead` inside this Cargo workspace.
   Verify `homebase` compiles cleanly with zero OXC/QuickJS dependencies and
   runs standalone with the Homebase Console, Data UI, AEP API, OpenAPI,
   Client SDK, Brokered AI, and MCP Data Server.
3. **Phase 3 — Standalone `homebase` Developer Ergonomics:**
   - Interactive **New / Edit Collection** UI in `DataExplorerView` (backed by
     existing `POST /v1/types`) + MCP collection-creation tool.
   - Scoped **API Tokens & External Apps** UI + `homebase token create` CLI
     (wrapping existing `POST /v1/apps` + `:issueToken`).
   - Rename/alias `crates/relay` binary to `homestead-remote-control` with
     standalone docs & Dockerfile for both `homebase` and `homestead`.
4. **Phase 4 — Packaging & Independent Distribution:**
   Publish `@homebase/sdk` to npm, Homebrew formulas (`homebase`, `homestead`,
   `homestead-remote-control`, `homestead-app` cask), and—only once interfaces
   settle—optionally extract `homestead-remote-control` or `homestead-app` into
   separate repositories if independent release cadences are needed.
