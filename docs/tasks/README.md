# Task List: App-Defined Schemas, Agent Meshing, Unified SDK & GitHub App Registry

Design references:
- [`docs/app-schemas-and-sdk.md`](../app-schemas-and-sdk.md)
- [`docs/app-registry-and-security.md`](../app-registry-and-security.md)
- [`docs/app-ai-service.md`](../app-ai-service.md)
- [`docs/ingestion.md`](../ingestion.md)

## Tasks (Execute in Order)

| # | Task | Area | Status |
| --- | --- | --- | --- |
| 01 | [Dynamic Collection Registry](./01-dynamic-collection-registry.md) | `homestead-core` | Done |
| 02 | [App Schema Manifests & Binding Storage](./02-app-schema-manifest-and-bindings.md) | `homestead-core`, `homestead-hub` | Done |
| 03 | [Runtime Binding Translation & Sync Feed Projection](./03-runtime-binding-translation.md) | `homestead-core`, `homestead-hub` | Done |
| 04 | [Native Sign-In Schema Handshake & Overlap Approval](./04-native-signin-schema-handshake.md) | `homestead-core`, `homestead-hub`, console | Done |
| 05 | [Two-Tier Schema Evolution (Additive Auto / Breaking Proposal)](./05-two-tier-schema-evolution.md) | `homestead-core`, `homestead-hub` | Done |
| 06 | [Agent Meshing Tools, Generic Steward & Reactive Bridges](./06-agent-meshing-and-bridges.md) | `homestead-core`, `homestead-hub` | Done |
| 07 | [Unified Web SDK, Dynamic `.d.ts` & Shared UI Kit](./07-web-sdk-and-ui-kit.md) | `sdk/js`, `homestead-hub` | Done |
| 08 | [Native Client (`homestead-client`) Schema Handshake & Parity](./08-native-client-parity.md) | `clients/homestead-client` | Done |
| 09 | [Migrate Starter Examples, Console UI & Docs](./09-migrate-examples-console-and-docs.md) | `examples`, console, `docs` | Done |
| 10 | [App Security Hardening & 1-Click Undo](./10-app-security-and-undo.md) | `homestead-core`, `homestead-hub`, console | Done |
| 11 | [GitHub App Registry, CI Validator & Browse UI](./11-github-app-registry.md) | `registry`, `.github`, `homestead-hub`, `homestead-cli`, console | Done |
| 12 | [Zero-API-Key Agent Onboarding, Local Model Detection & Agent Task Queue](./12-zero-api-key-agent-onboarding.md) | `homestead-core`, `homestead-hub`, console | Done |
| 13 | [Guided First-Run Wizard, Auto-Detected Cloud Backups & Verification](./13-guided-setup-wizard-and-cloud-backups.md) | `homestead-hub`, console | Done |
| 14 | [Zero-Typing Home Wi-Fi Discovery (`_homestead._tcp`) & Desktop Installers](./14-wifi-discovery-and-desktop-installers.md) | `homestead-hub`, `homestead-client`, `desktop`, `.github` | Done |
| 15 | [Homestead-Wide AI Service, Capability Tiers, Privacy Locks & Quotas](./15-homestead-ai-service.md) | `homestead-core`, `homestead-hub`, console | Done |
| 16 | [App AI Runtime (`homestead.ai`), Streaming HTTP/SDK/Native APIs & Example Integration](./16-app-ai-sdk-streaming-and-runtime.md) | `homestead-hub`, `sdk/js`, `clients/homestead-client`, `examples`, `docs` | Done |
| 17 | [Delightful Setup Wizard Polish (Personalization, Live Preview, Cross-Device Celebration & App Wishlist)](./17-delightful-setup-wizard-polish.md) | `homestead-core`, `homestead-hub`, console | Done |
| 18 | [Schema Lenses, Additive JS Transforms & Unified Proposals](./18-schema-lenses-and-unified-proposals.md) | `homestead-core`, `homestead-hub`, console | Done |
| 19 | [Source Manifests, App Intake Declarations, Pipeline Ledger & Secret Sidecar](./19-source-manifests-pipelines-and-ledger.md) | `homestead-core` | Done |
| 20 | [One-Way Source Runtime (`net`, BYO OAuth2, `fetchToBlob`) & Pipeline Delivery Engine](./20-source-runtime-net-auth-and-pipeline-engine.md) | `homestead-hub` | Done |
| 21 | [Sandboxed Folder Watcher (`fs`), Write-Only Webhooks & Hub Blob Preprocessing](./21-fs-watcher-webhooks-and-blob-preprocessing.md) | `homestead-core`, `homestead-hub` | Done |
| 22 | [Built-In Source Plugins (`folder-watcher`, `gmail`, `quick-drop`)](./22-builtin-sources-folder-gmail-and-drop.md) | `sources`, `homestead-core`, `homestead-hub` | Done |
| 23 | [Console UI for Sources & Pipelines, Dry-Run Preview & Registry Support](./23-pipelines-console-ui-and-registry.md) | `web/src/console`, `registry`, `homestead-cli`, `homestead-hub` | Done |
| 24 | [Agent & MCP Tooling for Building Custom API Source Plugins](./24-agent-source-building-mcp-and-sandboxes.md) | `homestead-hub`, `homestead-cli`, `docs` | Done |
| 25 | [Flagship Documents App — Universal Intake, FTS5 Search, Review Queue, Threads & Guest Packets](./25-flagship-documents-app-intake-fts-and-packets.md) | `homestead-core`, `homestead-hub`, `examples/documents`, `registry` | Done |
| 26 | [Scanned PDF OCR, Split/Merge Scans & Mobile Quick-Access Wallet](./26-documents-ocr-split-merge-and-mobile-wallet.md) | `homestead-hub`, `examples/documents` | Done |
| 27 | [Deadline & Renewal Radar, Year-over-Year Expected Checklists & Household Filing Rules](./27-documents-deadlines-tax-checklists-and-filing-rules.md) | `examples/documents`, `homestead-hub` | Done |
| 28 | [Auto-Linked Case Files, Steward Near-Duplicate Merging & "Build an App From These Docs"](./28-documents-cases-steward-dedupe-and-app-spawning.md) | `homestead-core`, `homestead-hub`, `examples/documents`, `web/src/console` | Done |
| 29 | [Hybrid Semantic Search (`embed` Tier) & Human-Readable 20-Year Archive Export](./29-hybrid-semantic-search-and-clean-archive-export.md) | `homestead-core`, `homestead-hub`, `sdk/js`, `examples/documents` | Done |
| 30 | [Global Full-Text Search (FTS5) & Household Assistant MCP](./30-global-search-and-assistant-mcp.md) | `homestead-core`, `homestead-hub`, console | Done |
| 31 | [Universal Household Inbox & Local Watched Folder](./31-universal-household-inbox.md) | `homestead-core`, `homestead-hub`, console | Done |
| 32 | [Prune App Studio & Multi-Cloud Bloat + Console IA Overhaul](./32-prune-and-console-ia-overhaul.md) | `homestead-hub`, console | Done |
| 33 | [Personal Backend DX Kit, Starter App Mesh & Positioning Rewrite](./33-backend-dx-starter-mesh-and-positioning.md) | `homestead-hub`, `homestead-cli`, `examples`, `registry`, console, `docs` | Done |

## Dependency Flow

```
01 (Dynamic Registry)
 └──► 02 (Manifests & Bindings Storage)
       ├──► 03 (Runtime Translation & /v1/changes)
       │     ├──► 04 (Native Sign-In Handshake & Approvals)
       │     ├──► 05 (Two-Tier Schema Evolution) ──────────────────────────────► 18
       │     └──► 06 (Agent Meshing, Generic Steward & Bridges) ───────────────► 18
       │           └──► 12 (Zero-API-Key Agent Onboarding & Task Queue) ──────────────► 17
       │                 └──► 15 (Homestead-Wide AI Service, Privacy Locks & Quotas) ──► 19
       │                       └──► 16 (App AI Runtime, Streaming SDK/Native & Example)
       ├──► 07 (Web SDK, Dynamic .d.ts & UI Kit) ──────────────► 16
       └──► 08 (Native Client Parity) ─────────────────────────► 16
             ├──► 14 (Zero-Typing Wi-Fi Discovery & Desktop Installers)
             └──► 09 (Migrate Examples, Console & Docs)
                   └──► 10 (App Security Hardening & 1-Click Undo) ──► 15, 18, 19
                         └──► 11 (GitHub App Registry, CI & Browse UI) ──► 23
                               └──► 13 (Guided Setup Wizard & Cloud Backups)
                                     └──► 17 (Delightful Setup Wizard Polish)

19 (Source Manifests, App Intake, Pipeline Ledger & Secrets)
 └──► 20 (One-Way Source Runtime, BYO OAuth2 & Pipeline Engine)
       └──► 21 (Folder Watcher, Webhooks & Blob Preprocessing) ───────────────────────► 26
             └──► 22 (Built-In Sources: Folder, Gmail & Quick Drop)
                   ├──► 23 (Console UI, Dry-Run Preview & Registry Support)
                   │     ├──► 24 (Agent & MCP Custom Source Building)
                   │     └──► 25 (Flagship Documents App: Intake, FTS5, Review & Packets)
                   └──► 25
                         ├──► 26 (Scanned PDF OCR, Split/Merge & Mobile Wallet)
                         ├──► 27 (Deadline Radar, YoY Checklists & Filing Rules) ──► 28
                         ├──► 28 (Case Files, Steward Near-Dupes & App Spawning)
                         └──► 29 (Hybrid Semantic Search & 20-Year Clean Archive Export)
```

## Global Verification Rules (Every Task)
- Follow AEP conventions (`snake_case`, `_time` timestamps, lowercase IDs starting with a letter).
- User-facing copy says **"your Homestead," "invite," and "front door,"** never "hub."
- Every write goes through `Store` so it lands in `changes`.
- Run `cargo test` and `cargo clippy --all-targets -- -D warnings` (plus `node --check` on modified JS files) after every task.
