# Blueprints and static hosting

A **Blueprint** (`homestead.yaml`) declares your Homestead backend in one version-controlled file. It can define collections, field constraints, CEL access and approval rules, groups, Pull Workers, agent scopes and guardrails, hooks, Custom Actions, schedules, MCP prompts, seed data, and a static frontend.

Pair a Blueprint with built-in static frontend hosting (`--public-dir`) to ship a web app, API, and AI backend in one binary.

---

## Local development and one-command Blueprints

<!-- tabs:start -->
#### Project dev loop (`homestead dev`)
```sh
homestead dev --open --typegen src/homestead.d.ts
```
- Stores SQLite data under `./.homestead/data/homestead.db` (add `.homestead/` to `.gitignore`).
- Creates a local development superuser (`dev@localhost`).
- Applies `./homestead.yaml`, watches it for saves, reapplies schema and policy diffs, and regenerates `src/homestead.d.ts`.

#### Launch any Blueprint (`homestead up`)
```sh
# Local directory containing homestead.yaml
homestead up examples/starter-tasks-blueprint --open

# Remote GitHub Blueprint (prints full plan and security summary before applying)
homestead up github:owner/repo@v0.3.0
```

#### Apply and export on a running server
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
> Connected MCP agents can inspect installed Blueprints (`list_blueprints`), dry-run diffs (`plan_blueprint`), and submit manifest updates (`propose_blueprint`) for human review in the Review Inbox. Agents never apply unreviewed schema or policy changes directly.

---

## Anatomy of `homestead.yaml`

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

auth:
  signup_mode: invite_only   # open | invite_only | closed
  password_min_length: 8
  allow_passkeys: true

groups:
  finance:
    display_name: Finance Team
    description: Reviewers who can approve high-value expenses
    members:
      - groups/finance-leads
      - { member: groups/admins, role: manager }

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

See the full schema in [CLI and `homestead.yaml` reference](reference/cli-and-yaml.md#homesteadyaml-schema).

---

## Static frontend hosting (`--public-dir`)

Serve any built frontend (Vite, React, Next.js static export, SvelteKit, Astro, or plain HTML) directly from the Homestead binary without a separate nginx server or CDN:

```sh
homestead serve --public-dir ./dist --open
```

When `--public-dir` or a Blueprint with `site.mount: root` serves `/`:

- **App UI at `/`.** Your frontend owns `/` with SPA fallback to `index.html`. Pass `--no-spa-fallback` to disable the fallback.
- **Admin Console at `/_/`.** The Admin Console moves to `/_/`, and `/_` redirects to `/_/`.
- **Isolated admin and app cookies.** Operator sessions use `hs_admin` or `__Host-hs_admin` paired with `X-Homestead-Console: 1`. End-user sessions use `hs_session` or `__Host-hs_session`. You can stay signed into `/_/` while testing `/` as a signed-out visitor or regular user.
- **Same-origin browser SDK.** Call `createClient()` with no arguments inside any hosted frontend, and `@myhomestead/sdk` connects same-origin. Homestead also serves runtime metadata at `/__homestead.json` (`{ url, api_url, mcp_url, console_url, blueprint }`).
- **Hardened static serving.** Homestead blocks `..` traversal, symlink escapes outside the root, and dotfiles such as `.env` and `.git`. It supports `ETag` with `304 Not Modified`, precompressed `.br` and `.gz` sidecars, and immutable cache headers for `/assets/*`.

### Blueprint origin isolation (`site.mount`)

- **`site.mount: app` (default).** Serves third-party Blueprint UIs on an isolated browser origin (`http://{blueprint}.apps.localhost:8787/` or `{blueprint}--yourdomain.com`) so untrusted UI code cannot read operator cookies. The path fallback `/apps/{blueprint}/` adds an opaque-origin sandbox CSP.
- **`site.mount: root`.** Mounts your own trusted frontend at `/` while keeping the Admin Console at `/_/`.

---

## Safety and conflict guards (`homestead apply`)

Every `POST /v1/blueprints:apply` request validates the entire plan before writing a row. Blocking conflicts return `409 Conflict` with zero partial writes:

| Guard | Behavior | Override flag |
| --- | --- | --- |
| **Ownership isolation** | Refuses to overwrite resources owned by another Blueprint or unmanaged resources already in SQLite. | `--adopt` (claims unmanaged resources only, never steals from another Blueprint) |
| **Console drift detection** | Tracks `last_applied_hash` per managed resource and refuses to overwrite manual Admin Console edits. | Run `homestead export`, or pass `--force-conflicts` |
| **Breaking schema guard** | Blocks field removals, type changes, enum narrowing, or new `required: true` constraints on non-empty collections. | `--allow-breaking` |
| **Security downgrade guard** | Flags scope widening, disabling `local_only`, or removing `require_proposal`, `deny`, or `!actor.is_agent`. | `--allow-security-changes` |
| **Safe removal** | Marks collections removed from YAML as `orphaned` instead of deleting them. | `--prune` (empty only) or `--prune --force-delete-data` |
| **Idempotent seeding** | Creates seed records only if their `id` does not exist yet, preserving user edits. | `--reset-seed` |

---

## Next steps

<!-- cards:start -->
- [Going to production](production.md): Deploy your Homestead binary and hosted frontend behind HTTPS.
- [CLI and `homestead.yaml` reference](reference/cli-and-yaml.md): Every YAML key and CLI apply flag.
- [Recipes and cookbook](recipes.md): Full-stack Blueprints ready to copy and run.
<!-- cards:end -->
