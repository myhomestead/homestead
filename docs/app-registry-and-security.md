# GitHub App Registry & App Security Model

Status: Implemented.

## 1. Security Model Philosophy

Homestead does **not** display "verified / trusted / unverified" badges — there
is no centralized app store review board, and badges without real vetting
create false confidence. Instead, Homestead relies on **technical containment**,
**transparent objective facts**, and **reversibility**:

1. **Zero-network sandbox boundary:**
   - Every bundled web app runs its server handlers inside a fresh QuickJS
     sandbox (zero filesystem, zero outbound network, 64 MB RAM, 10s JS CPU,
     5,000 host-call cap) and its UI on an isolated per-app browser origin with
     strict CSP (`default-src 'self'; form-action 'self'; frame-ancestors 'none'`).
   - Combined with the **E2E Encrypted Relay** (or Cloudflare Tunnel /
     Tailscale), this lets you share household apps with extended family
     without exposing your home network or leaking data to third-party servers.
2. **Objective facts before install:**
   - Exact source (`github.com/<owner>/<repo>` at a pinned 40-char commit SHA),
     verified `bundle_sha256`, plain-language permissions, declared
     `collections`, and automated static security notes (`steward::review`).
3. **Hard platform ceilings:**
   - No app may request `sandboxes`, `backups`, or admin management scopes.
   - Registry policy rejects `people:write` and `*:write` / `*:read` / `*:*`
     wildcards.
4. **Automated static security review (install preview + Registry CI):**
   - Inspects every bundle statically (`crates/core/src/steward.rs`) to flag
     top-level navigation / exfiltration patterns that CSP `default-src 'self'`
     does not block (`window.open`, external `http://` / `https://` URLs,
     `location.href` / `location.assign` / `location.replace` to non-relative
     targets), dynamic code execution (`eval`, `new Function`), and opaque
     minified/encoded blobs.
5. **Reversibility & Advisories:**
   - **1-click "Undo this app's changes":** Because every write is recorded in
     `changes` with `actor = "apps/{id}"` and deletes are soft deletes, an
     admin can revert records created, modified, or deleted by an app since a
     chosen timestamp (`POST /v1/apps/{id}:undoChanges`).
   - **Registry advisories (`registry/advisories.json`):** If a listed app
     version is later found to be broken or malicious, an advisory entry
     surfaces a warning banner on any Homestead running that version (never
     silently deleting family data).

---

## 2. GitHub-Based App Registry (`registry/`)

Living directly inside `myhomestead/homestead` gives zero-server hosting,
immutable Git history, and PR-driven starter and community apps:

```text
registry/
├── index.json              # Auto-generated catalog (single cached GET for every Homestead)
├── advisories.json         # Optional security/bug notices keyed by app id + version
├── apps/
│   ├── documents.json      # In-repo flagship bundle (examples/documents)
│   ├── grocery-list.json   # In-repo bundle (examples/grocery-list)
│   ├── people.json         # In-repo bundle (examples/people)
│   ├── receipts.json       # In-repo bundle (examples/receipts)
│   └── recipes.json        # In-repo bundle (examples/recipes)
└── README.md               # How to submit or update an app via Pull Request
```

### Registry Entry Format (`registry/apps/<id>.json`)

```json
{
  "id": "family-recipes",
  "kind": "bundle",
  "display_name": "Family Recipes",
  "summary": "Collect, scale, and share favorite family recipes.",
  "author": "alice",
  "category": "kitchen",
  "tags": ["recipes", "cooking"],
  "version": "1.2.0",
  "source": {
    "github": "alice/homestead-recipes",
    "commit": "9c3f1a8e4b2d0194f7a6c5e3b1d2a4f8c9e0b1a2",
    "path": "."
  },
  "bundle_sha256": "e3b0c442...",
  "permissions": ["recipes:write", "blobs:write"],
  "collections": ["recipes"],
  "homepage": "https://github.com/alice/homestead-recipes"
}
```

### Supply-Chain Pinning Rules
- External `bundle` entries **must** pin a full 40-hex-character Git `commit`
  SHA and canonical `bundle_sha256` (never floating branches like `main` or
  mutable tags).
- In-repo bundles (`source.github == "myhomestead/homestead"`) pin their repo
  `path` and `bundle_sha256`, and also work offline from the hub's embedded
  examples.
- Families can optionally configure additional GitHub registry repos (like
  Homebrew taps) in Settings.

---

## 3. Automated PR Validation (`.github/workflows/registry.yml`)

Every PR touching `registry/` runs `homestead registry validate`:
1. Validates every `registry/apps/*.json` entry schema and ID uniqueness.
2. Loads the pinned files (in-repo path or GitHub archive at exact `commit`
   SHA), runs `Manifest::validate` + bundle limits, enforces registry policy
   (no `people:write` or `*:*` wildcards), and verifies `bundle_sha256`
   byte-for-byte.
3. Runs `steward::review` static security checks and prints any warnings
   directly in CI output.
4. Verifies `registry/index.json` matches the deterministic build output from
   `registry/apps/*.json` + `registry/advisories.json`.

---

## 4. Hub & Console Integration

- `GET /v1/registry` (admins): fetches and caches `index.json` from configured
  registry repo(s) (default: `myhomestead/homestead`, with graceful offline
  fallback to built-in apps), annotating each entry with `installed_version`,
  `update_available`, and any matching `advisory`.
- `POST /v1/registry/{id}:preview` (admins): loads the pinned bundle,
  **verifies `bundle_sha256`**, and returns the full `apps:previewInstall`
  output (plain-language permissions, declared `collections`, and static
  security review notes).
- `POST /v1/registry/{id}:install` (admins): verifies `bundle_sha256` and
  installs directly. Never auto-updates silently.
- `homestead publish` (`crates/cli`): validates a local app bundle, computes
  `bundle_sha256`, and generates a ready-to-PR `registry/apps/<id>.json`.
