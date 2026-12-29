# Blueprints (`homestead.yaml`) & Static Hosting

A **Blueprint** lets you describe your entire Homestead backend—collections, field constraints, CEL access & approval policies, groups, Pull Workers, agent scopes, lifecycle hooks, custom actions, cron schedules, MCP prompts, seed records, and even a static frontend—in one version-controlled `homestead.yaml` file.

You can run any Blueprint in a single command (`homestead up`), iterate locally with live hot-reload (`homestead dev`), apply safe diffs to a production server (`homestead apply`), or export an existing database back to YAML (`homestead export`).

---

## 1. Quick Start: Run or Develop a Blueprint

### Run a local or GitHub Blueprint in one command

```sh
# Local directory containing homestead.yaml
homestead up examples/starter-tasks-blueprint --open

# Remote GitHub Blueprint (prints the full plan & security summary before applying)
homestead up github:owner/repo@v0.2.0
```

### Project-local dev loop (`homestead dev`)

Start a self-contained backend inside any project directory:

```sh
homestead dev --open --typegen src/homestead.d.ts
```

`homestead dev`:
- Stores its SQLite database under `./.homestead/data/homestead.db` (keep `./.homestead/` in `.gitignore`).
- Auto-bootstraps a local dev superuser (`dev@localhost`).
- Applies `./homestead.yaml` if present, watches it for saves, hot-reapplies schema/policy changes, and automatically regenerates `src/homestead.d.ts`.

### Manage Blueprints against a running server

```sh
# Preview exact changes and security impacts without writing
homestead apply -f homestead.yaml --dry-run

# Apply declaratively to your logged-in Homestead server
homestead apply -f homestead.yaml

# Export an existing server into homestead.yaml
homestead export -o homestead.yaml --include-seed

# Inspect or remove installed blueprints
homestead blueprint list
homestead blueprint info starter-tasks
homestead blueprint detach starter-tasks collections/tasks
homestead blueprint remove starter-tasks --prune
```

> **Agent-assisted Blueprints:** Connected MCP agents can inspect installed blueprints (`list_blueprints`), dry-run changes (`plan_blueprint`), and submit proposed manifest updates (`propose_blueprint`) for human review in the Review Inbox—never applying unreviewed schema or policy changes silently.

---

## 2. Anatomy of `homestead.yaml`

Every top-level block except `api_version` and `blueprint` is optional. Here is a complete, realistic example showing how collections, approval policies, zero-worker AI hooks, cron schedules, MCP prompts, and a static frontend fit together:

```yaml
api_version: homestead/v1

blueprint:
  id: expense-hub
  name: Team Expense Hub
  version: 0.1.0
  description: Expenses with human-in-the-loop approvals and weekly AI digests
  license: MIT

# Optional: host a static frontend directly from the Homestead binary
site:
  dir: ./public        # built SPA or static HTML directory
  mount: root          # "app" (isolated origin, default) | "root" (serves at /, Console moves to /_/)
  spa_fallback: true

groups:
  finance:
    display_name: Finance Team
    description: Reviewers who can approve high-value expenses

collections:
  expenses:
    type_name: expense
    prefix: ex
    description: Team expenses managed by humans and AI agents
    fields:
      - { name: merchant, kind: string, required: true, min_length: 1 }
      - { name: amount, kind: number, required: true, minimum: 0 }
      - { name: category, kind: enum, values: [meals, travel, software, hardware, other], default: other }
      - { name: status, kind: enum, values: [submitted, approved, rejected], default: submitted }
      - { name: internal_audit_note, kind: string, description: Hidden from AI agents }
    policy:
      default_posture: owner_and_grants
      update:
        require_proposal: 'actor.is_agent && ("status" in changed_fields || next.amount > 100)'
      delete:
        require_proposal: "actor.is_agent"
      approve:
        # Multi-tenant approval rule: Finance members can approve up to $5,000
        allow: 'in_group(actor, "groups/finance") && next.amount <= 5000'
      fields:
        internal_audit_note:
          read: "!actor.is_agent"
          write: "!actor.is_agent"

# Optional: pre-register scoped agent accounts
agents:
  expense-triage:
    display_name: Expense Triage Agent
    scopes:
      - expenses:write

# Optional: Pull Workers for custom code in any language
workers:
  payout-worker:
    display_name: Payout Worker

# Optional: before_*/after_* CRUD hooks & proposal hooks (Pull Worker, HTTP, or built-in AI)
hooks:
  auto-categorize:
    collection: expenses
    event: before_create
    ai:
      tier: fast
      mode: mutate
      prompt: "Pick the best category for merchant {{next.merchant}} (${{next.amount}})."
      output_schema:
        type: object
        required: [category]
        properties:
          category: { type: string, enum: [meals, travel, software, hardware, other] }
    mutates_fields: [category]

# Optional: typed Custom Actions (auto-exposed on REST, OpenAPI, SDK, CLI, and MCP)
actions:
  summarize-month:
    name: summarize_month
    scope: collection
    collection: expenses
    description: Summarize submitted expenses for the current month
    allow_cel: "actor.is_authenticated"
    ai:
      tier: smart
      prompt: "Summarize these monthly expenses and highlight any anomalies."

# Optional: proactive cron schedules (action, worker, HTTP, or built-in AI)
schedules:
  weekly-digest:
    display_name: Weekly Expense Digest
    cron: "0 9 * * 1"
    timezone: UTC
    action: summarize-month

# Optional: reusable MCP prompts surfaced via prompts/list
mcp_prompts:
  triage-expenses:
    description: Categorize new receipts and flag anything over $100 for Finance approval
    template: "List submitted expenses, categorize small items, and propose approvals for items over $100."

# Optional: idempotent seed records (created only if absent; never overwrites user edits)
seed:
  expenses:
    - id: exp-coffee
      merchant: Blue Bottle Coffee
      amount: 18
      category: meals
      status: submitted
      owner: groups/finance
```

See the runnable examples in [`examples/starter-tasks-blueprint/`](../examples/starter-tasks-blueprint/README.md) and [`examples/expense-approval-agent/`](../examples/expense-approval-agent/README.md).

---

## 3. Static Frontend Hosting (`--public-dir`)

Serve any built frontend (Vite, React, Next.js static export, SvelteKit, Astro, or plain HTML) directly alongside your SQLite API—no separate web server or reverse-proxy routing required:

```sh
homestead serve --public-dir ./dist --open
```

When `--public-dir` (or a Blueprint with `site.mount: root`) serves `/`:

- **Your App UI** is served at `/` with SPA fallback to `index.html` (disable with `--no-spa-fallback`).
- **Homestead Admin Console** stays available at `/_/` (and `/_` redirects to `/_/`).
- **Isolated Admin vs. App Cookies:** Admin Console superuser sessions use `hs_admin` / `__Host-hs_admin` (paired with `X-Homestead-Console: 1`), completely separate from the end-user `hs_session` / `__Host-hs_session` cookie used by hosted frontends. You can stay signed into `/_/` as operator while testing `/` as a signed-out visitor or regular user—signing out of one never signs out the other.
- **Zero-Config Browser SDK:** Call `createClient()` with no arguments inside any Homestead-hosted frontend (`--public-dir` or a Blueprint UI) and `@myhomestead/sdk` automatically targets your Homestead server. Runtime discovery metadata is also served at `/__homestead.json` (`{ "url", "api_url", "mcp_url", "console_url", "blueprint" }`).
- **Hardened File Serving:** Blocks `..` traversal, symlink escapes outside the root, and dotfiles (`.env`, `.git`); supports `ETag` / `304 Not Modified`, precompressed `.br`/`.gz` sidecars, and immutable cache headers for `/assets/*`.

### Blueprint UI Origin Isolation

- **`site.mount: app` (default):** Serves the Blueprint UI on its own isolated browser origin (`http://{blueprint}.apps.localhost:8787/` or `{blueprint}--yourdomain.com`) so operator session cookies are never exposed to third-party Blueprint code. A path fallback at `/apps/{blueprint}/` is served with an opaque-origin CSP (`sandbox allow-scripts allow-forms allow-popups allow-downloads`).
- **`site.mount: root`:** Mounts your own trusted app directly at `/` while keeping the Admin Console at `/_/`.

### Opt-In Public / Anonymous Collections

Every collection denies unauthenticated traffic (`401 Unauthorized`) by default, and wildcard `*` grants never apply to anonymous visitors. To expose a public storefront, blog, docs site, or waitlist form, set an explicit CEL `allow` rule on that verb:

```yaml
collections:
  posts:
    policy:
      read:
        allow: "record.published == true || actor.is_authenticated"
      fields:
        internal_notes:
          read: "actor.is_authenticated"
  waitlist:
    policy:
      create:
        allow: "true" # rate-limited per IP; add require_proposal: "true" for human review
```

---

## 4. Safety & Conflict Rules (`homestead apply`)

Every `POST /v1/blueprints:apply` validates the entire plan before writing anything. If a blocking conflict is detected, Homestead returns `409 Conflict` with **zero partial writes**:

- **Ownership protection:** Refuses to overwrite resources owned by another Blueprint or unmanaged resources already in the database. Pass `--adopt` to claim unmanaged resources; Homestead never steals resources from another Blueprint.
- **Manual Console drift detection:** Tracks a `last_applied_hash` per managed resource and refuses to silently clobber edits made in the Console. Run `homestead export` to capture Console edits, or pass `--force-conflicts` for manifest-wins.
- **Breaking schema guard:** Removing fields, changing field types, narrowing enums, or adding `required: true` on non-empty collections requires `--allow-breaking`.
- **Security downgrade guard:** Widening agent scopes, disabling `local_only`, or removing `require_proposal`, `deny`, or `!actor.is_agent` rules is flagged explicitly and requires `--allow-security-changes`.
- **Safe removal:** Removing a collection from `homestead.yaml` marks it `orphaned` rather than deleting data. Pass `--prune` to remove empty orphaned collections, or `--prune --force-delete-data` to delete non-empty ones.
- **Idempotent seeding:** Seed records are created only if their explicit `id` does not yet exist; user edits are never overwritten unless `--reset-seed` is passed.
