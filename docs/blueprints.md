# Blueprints & Static Hosting

A **Blueprint** (`homestead.yaml`) lets you declare your entire Homestead backend—collections, field constraints, CEL access & approval rules, groups, Pull Workers, agent scopes & guardrails, hooks, actions, schedules, MCP prompts, seed data, and even a static frontend—in one version-controlled file.

Pair Blueprints with Homestead's built-in **static frontend hosting (`--public-dir`)** to ship an entire web app + API + AI backend in a single binary.

---

## 1. Local Dev & One-Command Blueprints

<!-- tabs:start -->
#### Project Dev Loop (`homestead dev`)
```sh
homestead dev --open --typegen src/homestead.d.ts
```
- Stores SQLite data under `./.homestead/data/homestead.db` (keep `.homestead/` in `.gitignore`).
- Auto-bootstraps a local dev superuser (`dev@localhost`).
- Applies `./homestead.yaml`, watches it for saves, hot-reapplies schema/policy diffs, and regenerates `src/homestead.d.ts`.

#### Launch Any Blueprint (`homestead up`)
```sh
# Local directory containing homestead.yaml
homestead up examples/starter-tasks-blueprint --open

# Remote GitHub Blueprint (prints full plan & security summary before applying)
homestead up github:owner/repo@v0.3.0
```

#### Apply & Export on a Running Server
```sh
# Preview exact diff and security impacts without writing
homestead apply -f homestead.yaml --dry-run

# Apply declaratively to your logged-in Homestead server
homestead apply -f homestead.yaml

# Export an existing server into homestead.yaml
homestead export -o homestead.yaml --include-seed

# Inspect or manage installed blueprints
homestead blueprint list
homestead blueprint info my-app
homestead blueprint detach my-app collections/tasks
homestead blueprint remove my-app --prune
```
<!-- tabs:end -->

> [!TIP]
> Connected MCP agents can inspect installed blueprints (`list_blueprints`), dry-run diffs (`plan_blueprint`), and submit manifest updates (`propose_blueprint`) for human review in the Review Inbox—never applying unreviewed schema or policy changes silently.

---

## 2. Anatomy of `homestead.yaml`

Every top-level block except `api_version` and `blueprint` is optional:

```yaml
api_version: homestead/v1

blueprint:
  id: expense-tracker
  name: Team Expense Tracker
  version: 0.1.0
  description: Expenses with human-in-the-loop approvals and weekly AI digests
  license: MIT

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
      - { name: internal_audit_note, kind: string }
    policy:
      default_posture: owner_and_grants
      update:
        require_proposal: 'actor.is_agent && ("status" in changed_fields || next.amount > 100)'
      delete:
        require_proposal: "actor.is_agent"
      approve:
        allow: 'in_group(actor, "groups/finance") && next.amount <= 5000'
      fields:
        internal_audit_note:
          read: "!actor.is_agent"
          write: "!actor.is_agent"

agents:
  expense-triage:
    display_name: Expense Triage Agent
    scopes: [expenses:write]
    write_limits:
      max_writes_per_hour: 30
      on_limit: require_proposal

workers:
  payout-worker:
    display_name: Payout Worker

hooks:
  auto-categorize:
    collection: expenses
    event: before_create
    ai:
      tier: fast
      mode: mutate
      prompt: 'Pick the best category for merchant "{{next.merchant}}" (${{next.amount}}).'
      output_schema:
        type: object
        required: [category]
        properties:
          category: { type: string, enum: [meals, travel, software, hardware, other] }
    mutates_fields: [category]

actions:
  summarize-month:
    name: summarize_month
    scope: collection
    collection: expenses
    allow_cel: "actor.is_authenticated"
    ai:
      tier: smart
      prompt: "Summarize these monthly expenses and highlight any anomalies."

schedules:
  weekly-digest:
    display_name: Weekly Expense Digest
    cron: "0 9 * * 1"
    timezone: UTC
    action: summarize-month

mcp_prompts:
  triage-expenses:
    description: Categorize new receipts and flag anything over $100 for Finance approval
    template: "List submitted expenses, categorize small items, and propose approvals for items over $100."

seed:
  expenses:
    - id: exp-coffee
      merchant: Blue Bottle Coffee
      amount: 18
      category: meals
      status: submitted
      owner: groups/finance
```

See the full schema reference in [CLI & `homestead.yaml` Reference](reference/cli-and-yaml.md#homesteadyaml-schema).

---

## 3. Static Frontend Hosting (`--public-dir`)

Serve any built frontend (Vite, React, Next.js static export, SvelteKit, Astro, or plain HTML) directly from the Homestead binary—no separate nginx or CDN needed:

```sh
homestead serve --public-dir ./dist --open
```

When `--public-dir` (or a Blueprint with `site.mount: root`) serves `/`:

- **Your App UI** owns `/` with SPA fallback to `index.html` (disable with `--no-spa-fallback`).
- **Admin Console** automatically moves to **`/_/`** (`/_` redirects to `/_/`).
- **Isolated Admin vs. App Cookies:** Operator sessions use `hs_admin` / `__Host-hs_admin` (paired with `X-Homestead-Console: 1`), completely separate from end-user `hs_session` / `__Host-hs_session` cookies. Stay signed into `/_/` while testing `/` as a signed-out visitor or regular user.
- **Zero-Config Browser SDK:** Call `createClient()` with no arguments inside any hosted frontend; `@myhomestead/sdk` automatically connects same-origin. Runtime metadata is also served at `/__homestead.json` (`{ url, api_url, mcp_url, console_url, blueprint }`).
- **Hardened Static Serving:** Blocks `..` traversal, symlink escapes outside the root, and dotfiles (`.env`, `.git`); supports `ETag` / `304 Not Modified`, precompressed `.br`/`.gz` sidecars, and immutable cache headers for `/assets/*`.

### Blueprint Origin Isolation (`site.mount`)

- **`site.mount: app` (default):** Serves third-party Blueprint UIs on an isolated browser origin (`http://{blueprint}.apps.localhost:8787/` or `{blueprint}--yourdomain.com`) so operator cookies are never exposed to untrusted UI code. Path fallback `/apps/{blueprint}/` uses an opaque-origin sandbox CSP.
- **`site.mount: root`:** Mounts your own trusted frontend at `/` while keeping the Admin Console at `/_/`.

---

## 4. Safety & Conflict Guards (`homestead apply`)

Every `POST /v1/blueprints:apply` validates the entire plan **before writing a single row**. Blocking conflicts return `409 Conflict` with zero partial writes:

| Guard | Behavior | Override Flag |
| --- | --- | --- |
| **Ownership isolation** | Refuses to overwrite resources owned by another Blueprint or unmanaged resources already in SQLite. | `--adopt` (claims unmanaged resources only; never steals from another Blueprint) |
| **Console drift detection** | Tracks `last_applied_hash` per managed resource and refuses to clobber manual Console edits. | Run `homestead export`, or pass `--force-conflicts` |
| **Breaking schema guard** | Blocks field removals, type changes, enum narrowing, or new `required: true` on non-empty collections. | `--allow-breaking` |
| **Security downgrade guard** | Flags scope widening, disabling `local_only`, or removing `require_proposal` / `deny` / `!actor.is_agent`. | `--allow-security-changes` |
| **Safe removal** | Collections removed from YAML are marked `orphaned` instead of deleted. | `--prune` (empty only) or `--prune --force-delete-data` |
| **Idempotent seeding** | Seed records are created only if their `id` doesn't exist yet; user edits are preserved. | `--reset-seed` |

---

## Next Steps

<!-- cards:start -->
- [Going to Production](production.md) — Deploy your Homestead binary and hosted frontend behind HTTPS.
- [CLI & `homestead.yaml` Reference](reference/cli-and-yaml.md) — Every YAML key and CLI apply flag.
- [Recipes & Cookbook](recipes.md) — Full-stack blueprints ready to copy and run.
<!-- cards:end -->
