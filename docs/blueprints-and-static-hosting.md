# Declarative Blueprints (`homestead.yaml`) & Static App Hosting

Homestead can serve your static frontend alongside its SQLite database, AEP REST API, Auth v2, and MCP server—and reconcile entire app/agent setups declaratively from a single `homestead.yaml` file.

---

## 1. Static Single-App Hosting (`--public-dir`)

Serve any built frontend (Vite, React, Next.js static export, SvelteKit, plain HTML) directly from the single Homestead binary:

```sh
homestead serve --public-dir ./dist --open
```

When `--public-dir` (or a blueprint with `site.mount: root`) owns `/`:
- **Your App UI** is served at `/` (with SPA fallback to `index.html`; disable with `--no-spa-fallback`).
- **Homestead Admin Console** is always available at `/_/` (and `/_` redirects to `/_/`).
- **Runtime discovery** is served at `/__homestead.json` (`{ "url", "api_url", "mcp_url", "console_url", "blueprint" }`) so frontends never hardcode `http://localhost:8787` at build time.
- **Hardened file serving:** blocks `..`, symlink escapes outside root, and dotfiles (`.env`, `.git`); supports `ETag` / `304 Not Modified`, precompressed `.br`/`.gz` sidecars, and immutable cache headers for `/assets/*`.

---

## 2. Project-Local Dev Loop (`homestead dev`)

Start a zero-friction local backend in any project directory:

```sh
homestead dev --open --typegen src/homestead.d.ts
```

- Stores data locally under `./.homestead/data/homestead.db`.
- Auto-bootstraps a local dev superuser (`dev@localhost`).
- Automatically applies `./homestead.yaml` (if present), watches it for saves, hot-reapplies schema/policy changes, and regenerates TypeScript types.

---

## 3. Shareable Blueprints (`homestead up`, `apply`, `export`, `blueprint`)

Run a local or GitHub Blueprint in one command:

```sh
# Local folder containing homestead.yaml
homestead up examples/starter-tasks-blueprint --open

# Remote GitHub Blueprint (downloads tarball, prints plan & permissions, prompts before applying)
homestead up github:owner/repo@v0.1.0

# Dry-run / apply against a logged-in remote Homestead
homestead apply -f homestead.yaml --dry-run
homestead apply -f homestead.yaml

# Export an existing database into homestead.yaml
homestead export -o homestead.yaml --include-seed

# Manage installed blueprints
homestead blueprint list
homestead blueprint info starter-tasks
homestead blueprint detach starter-tasks collections/tasks
homestead blueprint remove starter-tasks --prune
```

### Blueprint UI Origin Isolation
- **`site.mount: app` (default):** serves the Blueprint UI on its own isolated browser origin (`http://{blueprint}.apps.localhost:8787/` or `{blueprint}--yourdomain.com`) so Hub session cookies are never exposed. A path fallback at `/apps/{blueprint}/` is also served with an opaque-origin CSP (`sandbox allow-scripts allow-forms allow-popups allow-downloads`).
- **`site.mount: root`:** mounts the operator's own trusted app at `/` while keeping Console at `/_/`.

---

## 4. Conflict & Removal Safety Rules

Every `POST /v1/blueprints:apply` validates the full plan before writing and returns `409 Conflict` with zero changes written when a blocking conflict is detected:

- **Ownership collision:** refuses to modify resources owned by another blueprint or pre-existing unmanaged resources (pass `--adopt` to claim unmanaged resources; never steals from another blueprint).
- **Manual Console drift:** tracks a `last_applied_hash` per managed resource and refuses to silently overwrite edits made in the Console (run `homestead export` to keep them, or pass `--force-conflicts` for manifest-wins).
- **Breaking schema changes:** removing fields, changing field types, narrowing enums, or adding `required: true` on non-empty collections requires `--allow-breaking`.
- **Security downgrades:** widening agent scopes, disabling `local_only`, or removing `require_proposal` / `deny` / `!actor.is_agent` rules is flagged and requires `--allow-security-changes`.
- **Removing a collection from `homestead.yaml`:** retained and marked `orphaned` by default so renames or typos never delete data. Pass `--prune` to delete empty unreferenced collections, or `--prune --force-delete-data` to explicitly delete non-empty collections.
- **Seed records:** strictly create-if-absent by explicit `id` (never overwrites user edits unless `--reset-seed` is passed).
