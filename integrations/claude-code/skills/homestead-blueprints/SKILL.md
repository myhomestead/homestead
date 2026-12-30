---
name: homestead-blueprints
description: Authors, validates, applies, and exports declarative homestead.yaml Blueprints (api_version: homestead/v1), including collections, field constraints, nested parents, groups with members, auth settings, hooks, actions, schedules, static site mounts, and idempotent seed records.
---

Use this skill whenever designing, editing, or troubleshooting a Homestead Blueprint (`homestead.yaml`) or running `homestead dev`, `homestead up`, `homestead apply`, or `homestead export`.

## 1. Exact `homestead.yaml` Schema (`api_version: homestead/v1`)

Manifests enforce `deny_unknown_fields`: unknown top-level or nested keys fail parsing. Only `blueprint.id` is required; every resource section is optional.

```yaml
api_version: homestead/v1

blueprint:
  id: parish-hub
  name: Parish Hub
  version: 0.1.0
  description: Church directory, giving, and volunteer scheduling.

# Optional static frontend served directly by Homestead
site:
  dir: ./dist
  mount: root          # "app" (default, /apps/{id}/) or "root" (/ with Admin Console moved to /_/)
  spa_fallback: true

# Optional declarative Auth v2 settings
auth:
  signup_mode: invite_only        # open | invite_only | closed
  password_min_length: 10         # 6..=128
  require_email_verification: false
  allow_passkeys: true

# Optional groups with declarative member/manager edges (including nested groups)
groups:
  role-admin:
    display_name: Administrators
  role-member:
    display_name: Members
    members:
      - member: groups/role-admin
        role: manager             # "member" (default) | "manager"
  cap-directory-read:
    display_name: Capability - Read Directory
    members:
      - groups/role-admin         # shorthand string defaults to role: "member"
      - groups/role-member

collections:
  churches:
    type_name: church             # lowercase identifier (1-48 chars, starts with letter)
    prefix: ch                    # 2 lowercase ASCII letters
    fields:
      - name: name
        kind: string
        required: true
        min_length: 2
        max_length: 120
      - name: slug
        kind: string
        required: true
        immutable: true           # cannot be changed after first non-null value
        pattern: "^[a-z0-9-]+$"
    policy:
      default_posture: authenticated_read

  churches/members:
    parent: churches              # nested subcollection path: churches/{ch}/members/{id}
    type_name: member
    prefix: mb
    fields:
      - name: user_path
        kind: reference
        collection: users         # built-in users collection is always available
      - name: display_name
        kind: string
        required: true
      - name: status
        kind: enum
        values: [active, inactive]
        default: active
      - name: joined_at
        kind: timestamp
        default_now: true         # stamps UTC RFC 3339 on create

workers:
  mailer:
    display_name: Outbound Mailer

hooks:
  send-invite:
    collection: auth
    event: auth_invite_created
    worker: mailer
    token_mode: none

seed:
  churches:
    - id: grace                   # explicit id is REQUIRED for idempotency
      name: Grace Community
      slug: grace
      owner: groups/role-admin
```

## 2. Exact Field Kinds & Constraints

Do not guess field kind names—Homestead uses these exact identifiers:

| `kind` | Kind-specific keys | Notes |
| --- | --- | --- |
| `string` | `min_length`, `max_length`, `pattern` | Supports `default`, `default_now`, `immutable`, `searchable` |
| `enum` | `values: [...]` | Removing an existing enum value is a breaking schema change |
| `number` | `minimum`, `maximum`, `exclusive_minimum`, `exclusive_maximum`, `multiple_of` | Floating point (`f64`) |
| `integer` | `minimum`, `maximum`, `exclusive_minimum`, `exclusive_maximum`, `multiple_of` | Exact 64-bit integer (`i64`) |
| `bool` | — | Use `bool` (not `boolean`) |
| `timestamp` | — | RFC 3339 UTC; supports `default_now: true` |
| `money` | — | `{ amount: number, currency: string }` |
| `reference` | `collection: "<name>"` | Points to another collection, `users`, or `blobs` (e.g. `blobs/{id}`) |
| `array` | `of: { kind: ... }`, `min_items`, `max_items`, `unique_items` | Nested element kind uses the same schema |
| `object` | `fields: [...]` | Structured nested object |

## 3. Topological Ordering & Idempotent Seeding

- **Automatic dependency ordering:** Homestead topologically orders `collections` and `seed` by both `parent` relationships and `reference.collection` targets, so you do not need to manually sort map keys in `homestead.yaml`.
- **Seed rules:** Every row under `seed.<collection>` **must** specify an explicit `id` (lowercase alphanumeric/hyphen, starting with a letter). Seed records are created only if missing (`--reset-seed` recreates them).
- **Environment variable expansion:** `${VAR}` and `${VAR:-default}` are supported inside `homestead.yaml` for secrets like webhook URLs or signing secrets.

## 4. Safety Guards & CLI Workflows

```sh
# Local dev loop: starts ./.homestead/, watches homestead.yaml, runs live TypeScript typegen
homestead dev --typegen src/homestead.d.ts

# Boot a local or GitHub Blueprint in one command
homestead up ./homestead.yaml --mount root

# Always dry-run in CI / production before applying
homestead apply -f homestead.yaml --dry-run
homestead apply -f homestead.yaml --yes

# Export a live server's collections, groups, auth block, and automation back to YAML
homestead export -o homestead.yaml --blueprint-id my-app --include-seed
```

### Handling plan conflicts safely

| Conflict kind | Why it happens | Safe resolution |
| --- | --- | --- |
| `OwnershipCollision` | Resource already exists unmanaged or owned by another blueprint | Pass `--adopt` to bring unmanaged resources under this blueprint |
| `BreakingSchemaChange` | Removing a field/enum value, making an optional field required, or tightening string/number/integer/array constraints | Review impact on existing rows, then pass `--allow-breaking` if intentional |
| `SecurityDowngrade` | Relaxing a collection policy, widening agent scopes, or loosening `auth.signup_mode` / `password_min_length` / `require_email_verification` | Verify intent, then pass `--allow-security-changes` |
| `Drift` | Resource was modified out-of-band in the Console or API | Inspect diff; pass `--force-conflicts` to overwrite with YAML |
