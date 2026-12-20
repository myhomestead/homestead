# Homestead Granular Permissions Architecture (v2)

This specification defines **Homestead's granular, domain-agnostic permissioning system** — extending the tri-state Policy Engine (`Allow` / `RequireProposal` / `Deny`), AEP-151 Operations, and Proposals shipped in [access-and-proposals.md](./access-and-proposals.md).

---

## 1. Design Goals & Positioning

Homestead is an **Agentic Backend-as-a-Service (BaaS)**. Its permission model combines the strongest ergonomics from existing BaaS and authorization platforms while adding first-class agent safety:

- **Zero-boilerplate ergonomics**: Declarative rules on every collection, safe default postures, and bounded reference traversal (`record.project.owner == actor.principal`).
- **Supabase RLS rigor**: Pre- and post-mutation checks (`record.*` before vs. `next.*` after, mirroring `USING` / `WITH CHECK`) and composable `deny` (`RESTRICTIVE`) rules enforced uniformly across REST, MCP, Search, Expand, Blobs, and `/v1/changes`.
- **Appwrite / Zanzibar sharing**: Built-in nestable **`groups/{id}`** and expiring per-record / per-collection / per-blob **`grants/{id}`** with optional field masks and CEL conditions.
- **Cedar / OAuth agent safety**: Explicit `deny` (forbid always wins), declarative **field-level redaction & write-locking**, **short-lived CEL-attenuated tokens** for subagents, **tri-state `RequireProposal` (`202` AEP-151 Operations)**, and an inspectable **`POST /v1/policies:explain`** simulator.

---

## 2. Building Block 1: Principals (`user` + `client`) & Groups (`groups/{id}`)

### 2.1 Principals & Delegated Requests

Every request separates **who is acting (`principal`)** from **what software or agent is making the call (`client`)**:

| Principal Kind | Canonical Path | Examples | Can Own Records, Join Groups, Hold Grants? |
| --- | --- | --- | --- |
| **Superuser (Operator)** | `superusers/{id}` | `superusers/alex` | Yes (bypasses policies on direct REST; subject to agent rules on MCP) |
| **User (Human)** | `users/{id}` | `users/alex`, `users/sam` | Yes |
| **Service / Agent Account** | `apps/{id}` | `apps/invoice-bot`, `apps/stripe-sync` | Yes (for headless/autonomous workloads) |

Every authenticated request resolves to a server-verified `ActorContext`:

```json
{
  "user": "users/alex",
  "client": "apps/claude-code",
  "principal": "users/alex",
  "kind": "agent",
  "path": "apps/claude-code",
  "id": "claude-code",
  "person": "users/alex",
  "role": null,
  "groups": ["groups/finance", "groups/household"],
  "client_groups": ["groups/mcp-assistants"],
  "scopes": ["receipts:read", "expenses:propose"],
  "is_human": false,
  "is_agent": true,
  "is_superuser": false
}
```

#### Four Caller Shapes
1. **Direct Human** (`user = users/alex`, `client = null`, `is_human = true`, `is_agent = false`): Full user permissions; no token scope ceiling.
2. **User via App** (`user = users/alex`, `client = apps/recipes`, `is_human = false`, `is_agent = false`): Strict intersection `user ∩ client_token`.
3. **User via Agent** (`user = users/alex`, `client = apps/claude-code`, `is_human = false`, `is_agent = true`): Strict intersection `user ∩ client_token`, plus `actor.is_agent == true` guardrails (MCP requests always force `is_agent = true`).
4. **Headless / Autonomous Agent** (`user = null`, `client = apps/invoice-bot`, `principal = apps/invoice-bot`, `is_human = false`, `is_agent = true`): Uses the agent's own groups, grants, and token scopes — no fake "bot user" account required.

### 2.2 Groups (`groups/{id}`)

A **Group** is strictly a set of **subjects (principals)** — never a folder of data records.

#### Allowed Members
1. **Users & Superusers** (`users/{id}`, `superusers/{id}`)
2. **Service / Agent Principals** (`apps/{id}`)
3. **Other Groups** (`groups/{id}`), nested up to **depth 4** (cycles rejected on write with `400 InvalidArgument`).

#### SQLite Schema
```sql
CREATE TABLE IF NOT EXISTS groups (
    id           TEXT PRIMARY KEY,       -- lowercase AEP-122 id, e.g. "admins", "household", "org-acme"
    display_name TEXT NOT NULL,
    description  TEXT NOT NULL DEFAULT '',
    create_time  TEXT NOT NULL,
    update_time  TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS group_members (
    group_id    TEXT NOT NULL REFERENCES groups(id) ON DELETE CASCADE,
    member      TEXT NOT NULL,           -- "users/{id}" | "superusers/{id}" | "apps/{id}" | "groups/{id}"
    role        TEXT NOT NULL DEFAULT 'member', -- "member" | "manager"
    expire_time TEXT,                    -- optional RFC 3339 expiry
    create_time TEXT NOT NULL,
    PRIMARY KEY (group_id, member)
);
CREATE INDEX IF NOT EXISTS group_members_by_member ON group_members (member);
```

#### Delegated Group Isolation Invariant
- `actor.groups` resolves **strictly** from `actor.principal` (`user` when present, else `client`) — **never** the union of `user` and `client`. A non-privileged user calling through a privileged bot cannot inherit the bot's groups.
- `actor.client_groups` separately exposes the transitive groups of `actor.client` when policies want to match categories of software/agents (e.g. `actor.client_groups.contains("groups/trusted-bots")`).

#### HTTP API
- `GET /v1/groups` — list groups (Admins see all; non-admins see groups they belong to or manage)
- `POST /v1/groups` — create a group (Admin or `groups:write`)
- `GET /v1/groups/{id}`, `PATCH /v1/groups/{id}`, `DELETE /v1/groups/{id}`
- `GET /v1/groups/{id}/members` — list members (Admins, group managers, or group members)
- `POST /v1/groups/{id}/members` — add `{ member, role?, expire_time? }` (Admins or group `manager`)
- `DELETE /v1/groups/{id}/members/{member_encoded}` (or `?member=...`) — remove member (Admins or group `manager`)

### 2.3 Real Record & Blob Ownership (`owner`)

`schema::validate_owner` accepts:
- `"users/{id}"` / `"superusers/{id}"` (private to one user or superuser)
- `"groups/{id}"` (owned by a group, e.g. `"groups/finance"`, `"groups/org-acme"`)
- `"apps/{id}"` (owned by a headless service/agent principal)
- `"household"` (backwards-compatible default alias resolved identically to `"groups/household"`)

`owner` is a **data attribute**, not a hardcoded bypass — whether an owner has access to a collection is determined by the collection's policy (`default_posture` + explicit rules).

---

## 3. Building Block 2: Resource Grants (`grants/{id}`)

Grants provide per-record, per-collection, and per-blob sharing, temporary access, and targeted `deny` / `require_proposal` overrides without altering collection schemas.

### 3.1 SQLite Schema
```sql
CREATE TABLE IF NOT EXISTS grants (
    id          TEXT PRIMARY KEY,        -- "gr_..."
    subject     TEXT NOT NULL,           -- "users/{id}" | "superusers/{id}" | "groups/{id}" | "apps/{id}" | "*"
    resource    TEXT NOT NULL,           -- "{coll}/{id}" | "{coll}" | "blobs/{id}" | "*"
    verbs       TEXT NOT NULL,           -- JSON array: ["read"], ["read","update"], ["*"]
    effect      TEXT NOT NULL DEFAULT 'allow', -- "allow" | "require_proposal" | "deny"
    fields      TEXT,                    -- optional JSON array restricting grant to specific fields
    condition   TEXT,                    -- optional CEL predicate (validated on create)
    granted_by  TEXT NOT NULL,
    expire_time TEXT,                    -- optional RFC 3339 automatic expiration
    create_time TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS grants_by_subject  ON grants (subject, resource);
CREATE INDEX IF NOT EXISTS grants_by_resource ON grants (resource);
```

### 3.2 Semantics & Effects
- **`allow`**: Grants matching verbs on `resource` to `subject` (optionally limited to `fields` and gated by `condition`).
- **`require_proposal`**: Either grants *propose-only* access to a non-owner, or downgrades an owner's direct access when `condition` matches (e.g., `subject: "users/sam", resource: "notes/n1", effect: "require_proposal", condition: "actor.is_agent"`).
- **`deny`**: Explicit **forbid** that overrides ownership, collection `allow`, and `allow` grants (e.g., `"Hide from AI assistants"`: `subject: "*", resource: "notes/diary", verbs: ["*"], effect: "deny", condition: "actor.is_agent"`).

### 3.3 Granting Authority & Anti-Escalation
1. **Admins** (`in_group(actor, "groups/admins")`) can create/revoke grants on any resource.
2. **Resource Owners** (`is_owner(actor, resource)`) can create/revoke grants on records or blobs they own (without needing Admin privileges).
3. **Apps/Agents** require `grants:manage` scope **and** cannot grant a `verb` or `field` they do not themselves hold, nor create an `allow` grant that bypasses their own `require_proposal` gate.
4. Deleting a record, blob, or collection automatically cascades and deletes its grants.

### 3.4 HTTP API
- `GET /v1/grants?subject=&resource=&effect=` — list visible grants (Admins see all; owners see grants on their resources; subjects see grants targeting them)
- `POST /v1/grants` — create a grant (validates `subject`, `resource`, `verbs`, `effect`, optional `fields`, optional CEL `condition`, and anti-escalation)
- `DELETE /v1/grants/{id}` — revoke a grant (Admin, grantor, or resource owner)
- `GET /v1/{collection}/{id}/grants` — convenience endpoint listing grants targeting one specific record

---

## 4. Building Block 3: Collection & Field-Level CEL Policies (`CollectionPolicy` v2)

### 4.1 Zero-Boilerplate `default_posture`
`owner` never silently bypasses policy. Instead, `CollectionPolicy.default_posture` expands to clean baseline `allow` rules when a verb has no explicit `allow` override:

| `default_posture` | Expanded Baseline | Typical Use |
| --- | --- | --- |
| `"owner_and_grants"` | `read/create/update/delete.allow = "is_owner(actor, record) \|\| has_grant(actor, record, <verb>)"` (+ `is_owner(actor, next)` on writes) | Normal user, team, and household data (`tasks`, `notes`, `documents`) |
| `"admin_only"` | `read/create/update/delete.allow = "in_group(actor, \"groups/admins\") \|\| has_grant(actor, record, <verb>)"` | Sensitive/system collections (`users`, `invoices`, `audit_logs`) |
| `"authenticated_read"` | `read.allow = "true"`, writes use `owner_and_grants` | Directories, shared catalogs |
| `"custom"` | No implicit `allow` (only explicit `allow` CEL rules + `grants`) | Full manual control |

### 4.2 Row-Level Rules (`allow`, `deny`, `require_proposal`)
Every verb (`read`, `create`, `update`, `delete`) supports:
- `allow`: optional CEL predicate
- `deny`: optional CEL explicit **forbid** (always wins over `allow` and `allow` grants)
- `require_proposal`: optional CEL predicate (mutating verbs only; routes to `202 Accepted` AEP-151 Operation)

#### Extended Policy CEL Context & Helpers
- **Roots**: `actor.*` (`user`, `client`, `principal`, `kind`, `id`, `path`, `person`, `role`, `groups`, `client_groups`, `is_human`, `is_agent`), `record.*` (before), `input.*` (raw body/patch), **`next.*`** (merged post-patch record on `update` and candidate record on `create`, mirroring Supabase `WITH CHECK`), `changed_fields` (list of modified top-level keys on `update`).
- **Functions**:
  - `is_owner(actor, record)` / `is_owner(actor, next)` — true when `owner == actor.principal || actor.groups.contains(owner)` (treating `"household"` ≡ `"groups/household"`).
  - `in_group(actor, "groups/...")` — true when `actor.groups` contains the target group (accepts `"admins"` or `"groups/admins"`).
  - `has_grant(actor, record, "read")` — true when a matching non-expired `allow` (or `require_proposal`) grant covers `actor.principal` / `actor.groups` / `"*"` on `record.path`, collection, or `"*"`.
- **Bounded Reference Traversal**:
  - When a field is declared `Kind::Reference { collection }`, rules may traverse up to **depth 2** (e.g., `record.project.owner == actor.principal` or `has_grant(actor, record.project, "read")`). Missing/broken references evaluate to `null` (safe fail-closed).

### 4.3 Field-Level Policies (`fields.<name>`)
```json
{
  "default_posture": "owner_and_grants",
  "read": {
    "deny": "actor.is_agent && record.confidential == true"
  },
  "fields": {
    "ssn": {
      "read": "actor.is_human && record.owner == actor.user",
      "write": "actor.is_human && record.owner == actor.user"
    },
    "status": {
      "write": "in_group(actor, \"groups/admins\") || actor.is_agent",
      "require_proposal": "actor.is_agent"
    }
  }
}
```

- **`fields.<f>.read == false`**: Silently redacts `f` from `GET`, `LIST`, `batchGet`, `expand` (`included`), MCP responses, and `/v1/changes`.
- **`fields.<f>.write == false`**: Rejects (`Deny`) any `POST` or `PATCH` touching `f`.
- **`fields.<f>.require_proposal == true`**: Routes any `POST` or `PATCH` touching `f` to `RequireProposal` (`202 Accepted`).
- **Side-Channel Protection**:
  - `?filter=` referencing a field that is redacted for the actor rejects with `403 PermissionDenied` (for actor-static redaction) or evaluates the redacted field as `null` (for record-dependent redaction) so callers cannot binary-search hidden values.
  - `/v1/search` (FTS5) re-verifies candidate hits against the actor's **redacted** record text so hidden fields never leak through search hits or snippets.

---

## 5. Building Block 4: Scoped, Attenuated & Short-Lived Tokens + `:explain`

### 5.1 Token Schema Extensions
```sql
ALTER TABLE tokens ADD COLUMN cel_constraint TEXT; -- optional CEL narrowing expression
ALTER TABLE tokens ADD COLUMN expire_time    TEXT; -- optional RFC 3339 expiry (NULL = non-expiring)
```
- `POST /v1/apps/{id}:issueToken` accepts optional `{ scopes?, ttl_seconds?, expire_time?, cel_constraint? }`.
- **`POST /v1/tokens:attenuate`**: Allows any authenticated caller (including an orchestrator agent) to mint a strictly narrower short-lived child token:
  1. Child `scopes` must be a subset of (or strictly lower level than: `write` → `propose` → `read`) parent scopes.
  2. Child `expire_time` cannot exceed parent `expire_time` (capped to 24h when parent has no expiry).
  3. Child `cel_constraint` is combined via `parent_constraint && child_constraint`.

### 5.2 Unified Evaluation Pipeline
Every authorization check runs one deterministic pipeline with lattice meet `Deny < RequireProposal < Allow`:

1. **Token Check** (when `client != null`): Expiry (`401`) → Scope check (`Allow | RequireProposal | Deny`) → `cel_constraint` (`false` ⇒ `Deny`).
2. **Explicit Deny**: Any matching `effect = "deny"` Grant OR Collection `<verb>.deny == true` ⇒ **`Deny`**.
3. **Row Allow**: Collection `<verb>.allow == true` (or `default_posture` expansion) OR matching `allow`/`require_proposal` Grant ⇒ else **`Deny`** (`404` on read, `403` on write).
4. **Proposal & Field Checks** (mutating verbs):
   - Any touched field with `fields.<f>.write == false` ⇒ **`Deny`**.
   - Any touched field with `fields.<f>.require_proposal == true`, OR `<verb>.require_proposal == true`, OR access granted solely via `effect = "require_proposal"` Grant ⇒ **`RequireProposal`**.
   - Direct human Admins (`is_human && in_group("groups/admins")`) bypass `require_proposal` unless the rule explicitly references `actor.role` / `actor.groups`.
5. **Lattice Meet**: `min(Step 1, Step 2, Step 3, Step 4)`.
6. **Read Redaction**: Strip all fields where `fields.<f>.read == false` or excluded by a field-scoped Grant.

### 5.3 Performance & Scaling
1. **In-Memory Transitive Group Closure Cache**: Recomputed lazily on `groups`/`group_members` writes (~50 ns lookup per request).
2. **Pre-Parsed CEL AST Cache**: Compiled `PolicyExpr` ASTs cached per collection in `Store` (~1–2 µs evaluation, zero string re-parsing per row).
3. **SQL Pushdown on `LIST`**:
   - Composite index `records(collection, owner)` + `grants(subject, resource)` + `grants(resource)`.
   - Standard `owner_and_grants` visibility pushes `owner IN (...) OR path IN (SELECT resource FROM grants ...)` and unconditional `effect = 'deny'` exclusions directly into SQLite before `LIMIT`/`OFFSET`.
   - Simple CEL predicates (`record.field == lit`) push down via `filter::compile`; only residual predicates run in Rust on surviving candidate rows.
4. **Once-Per-Request Constant Folding**: Field `read` rules that only inspect `actor.*` evaluate once per request instead of per row.
5. **Bounded Per-Request Reference Cache**: Reference traversals (`record.project.owner`, depth ≤ 2) cache parent rows per request so 50 child records load their parent once.

### 5.4 `POST /v1/policies:explain`
Dry-run simulator (Admin-only, or caller simulating themselves) returning the exact decision, ordered trace across every layer, `redacted_fields`, and `sql_pushdown: bool`.

---

## 6. Default Groups, Policies & Console UX

1. **Built-in Group**:
   - `groups/admins` is provisioned automatically on initialization and protected from deletion. Additional nested groups (e.g. `groups/team`, `groups/editors`) can be created via API, CLI, or Console.
2. **Default Collection Policies**:
   - `users`: `actor.path == record.path || actor.is_superuser || has_grant(actor, record, "read")` for reads; superusers manage user records.
   - Custom collections: `default_posture = "owner_and_grants"`, with `delete.require_proposal = "actor.is_agent"`.
3. **Console & SDK Ergonomics**:
   - **Groups & Grants UI**: Manage nested groups, per-record/collection grants (including expiring grants and `"Hide from AI assistants"` deny grants with `condition: "actor.is_agent"`), and field-level policies.
   - **Policy Simulator**: Interactive "Test what an actor/agent can do" panel powered by `POST /v1/policies:explain`.
   - **SDK & MCP**: `hs.groups.*`, `hs.grants.*`, `hs.policies.explain`, `hs.tokens.attenuate`, plus MCP tools (`list_groups`, `list_grants`, `explain_policy`).
