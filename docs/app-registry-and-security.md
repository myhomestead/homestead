# Design: GitHub App Registry & App Security Model

Status: Approved design — ready for implementation (see [`docs/tasks/README.md`](./tasks/README.md)).

## 1. Security Model Philosophy

Homestead does **not** use "verified / trusted / unverified" badges yet—there is no community review board, and badges without a real vetting process create false confidence. Instead, Homestead relies on **technical containment**, **transparent facts**, and **reversibility**:

1. **Clear runtime boundary:**
   - **Bundled web apps (`kind: "bundle"`):** Run inside your Homestead's QuickJS handler sandbox (zero filesystem, zero network, 64 MB RAM, 10s CPU, 5,000 host-call cap) and isolated per-app browser origins with strict CSP (`default-src 'self'; form-action 'self'; frame-ancestors 'none'`).
   - **Native mobile apps (`kind: "native"`):** Run on the user's phone outside Homestead's sandbox and can talk to the internet. Homestead enforces exact collection/binding scopes, and the approval screen states plainly: *"This phone app runs outside your Homestead. Only share data you're comfortable sending to it."*
2. **Objective facts before install:**
   - Exact source (`github.com/<owner>/<repo>` at pinned commit SHA), verified `bundle_sha256`, requested permissions, declared `collections`, schema overlaps, and automated Steward static-analysis notes.
3. **Hard platform ceilings:**
   - No app may request `proposals`, `sandboxes`, `backups`, or admin management scopes.
   - Registry CI rejects `people:write` and `*:write` / `*:read` wildcards.
4. **Automated static security checks (Steward + Registry CI):**
   - Flags top-level navigation / exfiltration patterns that CSP `default-src 'self'` does not block (`window.open`, external `http://` / `https://` URLs, `location.href` / `location.assign` / `location.replace` to non-relative targets), dynamic code execution (`eval`, `new Function`), and opaque minified/encoded blobs.
5. **Reversibility & Advisories:**
   - **1-click "Undo this app's changes":** Because every write is recorded in `changes` with `actor = "apps/{id}"` and deletes are soft deletes, an admin can revert records created, modified, or deleted by an app since a chosen timestamp (`POST /v1/apps/{id}:undoChanges`).
   - **Registry advisories (`registry/advisories.json`):** If a listed app version is later found to be broken or malicious, an advisory entry surfaces a warning banner on any Homestead running that version (never silently deleting user data).

---

## 2. GitHub-Based App Registry (`registry/`)

Living directly inside `rambleraptor/homestead2` gives zero-server hosting, immutable Git history, and PR-driven ecosystem activity:

```text
registry/
├── index.json              # Auto-generated catalog (single cached GET for every Homestead)
├── advisories.json         # Optional security/bug notices keyed by app id + version
├── apps/
│   ├── grocery-list.json   # In-repo bundle (examples/grocery-list)
│   ├── receipt-tagger.json # In-repo bundle (examples/receipt-tagger)
│   └── weekly-digest.json  # In-repo bundle (examples/weekly-digest)
└── README.md               # How to submit or update an app via Pull Request
```

### Registry Entry Format (`registry/apps/<id>.json`)

**Bundled web app (`kind: "bundle"`):**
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

**Native mobile app (`kind: "native"`):**
```json
{
  "id": "chorely",
  "kind": "native",
  "display_name": "Chorely",
  "summary": "Native iPhone and Android chore tracker for families.",
  "author": "bob",
  "category": "family",
  "tags": ["chores", "mobile"],
  "collections": ["chores"],
  "links": {
    "ios": "https://apps.apple.com/...",
    "android": "https://play.google.com/...",
    "homepage": "https://github.com/bob/chorely"
  }
}
```

### Supply-Chain Pinning Rules
- External `bundle` entries **must** pin a full 40-hex-character Git `commit` SHA and canonical `bundle_sha256` (never floating branches like `main` or mutable tags).
- In-repo bundles (`source.github == "rambleraptor/homestead2"`) pin their repo `path` and `bundle_sha256`, and also work offline from the hub's embedded examples.
- Families/groups can optionally configure additional GitHub registry repos (like Homebrew taps) in Settings.

---

## 3. Automated PR Validation (`.github/workflows/registry.yml`)

Every PR touching `registry/` runs automated verification:
1. Validates every `registry/apps/*.json` entry schema and ID uniqueness.
2. For each `kind: "bundle"` entry, loads the pinned files (in-repo path or GitHub archive at exact `commit` SHA), runs `homestead-core`'s `Manifest::validate` + bundle limits, enforces registry policy (no `people:write` or `*:*` wildcards), and verifies `bundle_sha256` byte-for-byte.
3. Runs `steward::review` static security checks and prints any warnings directly in CI output.
4. Verifies `registry/index.json` matches the deterministic build output from `registry/apps/*.json` + `registry/advisories.json`.

---

## 4. Hub & Console Integration

- `GET /v1/registry` (admins): fetches and caches `index.json` from configured registry repo(s) (default: `rambleraptor/homestead2`, with graceful offline fallback to built-in apps), annotating each entry with `installed_version`, `update_available`, and any matching `advisory`.
- `POST /v1/registry/{id}:preview` (admins): downloads the pinned bundle from GitHub, **verifies `bundle_sha256`**, and returns the full `apps:previewInstall` output (permissions, `collections`, `overlap_suggestions`, Steward security notes).
- `POST /v1/registry/{id}:install` (admins): verifies `bundle_sha256` and installs with the admin's chosen `collection_resolutions`. Never auto-updates silently.
- `homestead publish` (`crates/cli`): validates a local app bundle, computes `bundle_sha256`, and generates a ready-to-PR `registry/apps/<id>.json`.
