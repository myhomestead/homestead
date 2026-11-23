# Homestead App Registry

This folder is the GitHub-hosted app catalog that families browse right inside their Homestead (**Apps → Browse apps**). Every listing lives in `registry/apps/<id>.json`, and `registry/index.json` is built deterministically from those files plus `registry/advisories.json`.

Homestead does **not** use "verified", "trusted", or "unverified" badges. Instead, every install screen shows objective facts—the exact GitHub repository, pinned commit SHA, verified `bundle_sha256`, requested permissions, declared collections, and automated Steward review notes—together with clear runtime boundaries and 1-click undo.

---

## Submitting a Bundled Web App (`kind: "bundle"`)

Bundled web apps run privately inside your Homestead with no internet access in their server handlers and strict per-app browser isolation.

1. Push your app to a public GitHub repository and note the full 40-character commit SHA you want to publish (branches and tags are not accepted).
2. Generate your registry entry with the Homestead CLI:

   ```sh
   cargo run -p homestead-cli -- publish ./path/to/your-app \
     --github <owner>/<repo> \
     --commit <40-char-commit-sha> \
     --category <category> \
     --out registry/apps/<id>.json
   ```

   Pass `--path <subdir>` if your app lives in a subfolder of your repository, `--author <handle>` to set the author name, and `--summary "<one sentence>"` to override `manifest.json`'s description. Review any Steward notes printed to stderr before opening a PR.

3. Rebuild the catalog index and run the validator:

   ```sh
   cargo run -p homestead-cli -- registry build-index
   cargo run -p homestead-cli -- registry validate
   ```

4. Open a Pull Request adding `registry/apps/<id>.json` and the updated `registry/index.json`.

### Bundled Entry Example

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
  "bundle_sha256": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
  "permissions": ["recipes:write", "blobs:write"],
  "collections": ["recipes"],
  "homepage": "https://github.com/alice/homestead-recipes"
}
```

### Supply-Chain & Scope Policy

- External bundled apps **must** pin a full 40-character lowercase hex Git `commit` SHA and exact canonical `bundle_sha256` (computed by `steward::bundle_sha256`).
- Registry CI rejects wildcard permissions (`*:*`, `*:read`, `*:write`, `*:extend`, `<collection>:*`), `people:write`, and reserved system/admin scopes (`proposals`, `sandboxes`, `backups`, `settings`, etc.).
- Every PR runs `.github/workflows/registry.yml`, which validates all entries, verifies in-repo bundles byte-for-byte, and ensures `registry/index.json` is up to date.

---

## Submitting a Native Phone App (`kind: "native"`)

Native iOS and Android apps run on a person's phone outside your Homestead and connect using OAuth sign-in with app-declared schemas.

1. Create `registry/apps/<id>.json` with `kind: "native"`, your app's declared `collections`, and at least one `https://` link (`ios`, `android`, or `homepage`):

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
       "ios": "https://apps.apple.com/app/example",
       "android": "https://play.google.com/store/apps/details?id=example.chorely",
       "homepage": "https://github.com/bob/chorely"
     }
   }
   ```

2. Rebuild the catalog index and validate:

   ```sh
   cargo run -p homestead-cli -- registry build-index
   cargo run -p homestead-cli -- registry validate
   ```

3. Open a Pull Request with your entry and updated `registry/index.json`.

---

## Advisories (`registry/advisories.json`)

If a published app version is later found to have a serious bug or security issue, maintainers add an entry to `registry/advisories.json` and rebuild `registry/index.json`. Matching Homesteads display a clear warning banner on that installed app—never silently deleting family data—so an admin can inspect, undo recent changes, or uninstall.
