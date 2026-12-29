# Permissions, Groups & CEL Policies

Homestead enforces authorization uniformly across REST (`/v1/*`), MCP (`/mcp`), real-time SSE (`/v1/changes:stream`), `?expand=`, blobs, and search (`/v1/search`). Whether a request comes from a web browser, mobile app, CLI script, or AI agent, it runs through the exact same permission engine.

Permissions are built from four clean building blocks:

1. **Principals & Groups (`groups/{id}`):** Separate **who** is acting (`users/*`, `superusers/*`, `apps/*`) from **what software/agent** is calling, and organize users and agents into nestable groups with `member` and `manager` roles.
2. **Resource Grants (`grants/{id}`):** Share or restrict individual records, collections, or blobs—with optional expiration, field masks, and CEL conditions (`allow`, `require_proposal`, or `deny`).
3. **Collection & Field CEL Policies:** Express row-level access, pre/post-mutation checks (`record.*` vs. `next.*`), field-level read redaction and write locks, human approval rules (`approve`), and opt-in public access.
4. **Scoped & Attenuated Tokens + Simulator:** Mint short-lived, CEL-narrowed child tokens for subagents and dry-run any permission check with `homestead explain` / `POST /v1/policies:explain`.

---

## 1. Principals & Groups (`groups/{id}`)

Every authenticated request resolves to a server-verified `ActorContext` that separates the acting `principal` from the calling `client`:

| Caller Shape | Example | Effective Access |
| --- | --- | --- |
| **Direct Human** | Signed-in `users/alex` (or `superusers/alex`) | Full user permissions; `is_human = true`, `is_agent = false`. |
| **User via App** | `users/alex` using `apps/web-app` | Intersection of user permissions and app token scopes (`is_agent = false`). |
| **User via Agent** | `users/alex` via Claude Code (`apps/claude-code`) | Intersection of user permissions and agent scopes, with `is_agent = true` guardrails enforced. |
| **Headless Agent / Service** | Autonomous `apps/invoice-bot` | Uses the agent's own groups, grants, and token scopes (`is_agent = true`). |

### Groups & Group Managers

A **Group** (`groups/{id}`) is a set of principals (`users/*`, `superusers/*`, `apps/*`, or nested `groups/*` up to depth 4; cycles are rejected):

- **Delegated group isolation:** `actor.groups` resolves strictly from `actor.principal` (`user` when present, else `client`)—never the union. A regular user calling through a privileged app never inherits the app's groups. (`actor.client_groups` is exposed separately if a rule needs to match categories of agents.)
- **Group managers (`role: "manager"`):** Group managers can add/remove members of their group **and** approve proposals targeting records owned by that group (`owner == "groups/{id}"`).
- **Built-in group:** `groups/admins` is created automatically and protected from deletion.

```ts
// Create a team group and add a Finance manager
await hs.groups.create({ id: "finance", display_name: "Finance Team" });
await hs.groups.addMember("groups/finance", {
  member: "users/maria",
  role: "manager",
});
```

### Record & Blob Ownership (`owner`)

Every record and blob has an `owner` field accepting `users/{id}`, `superusers/{id}`, `groups/{id}`, or `apps/{id}`. Ownership is a normal data attribute—not a hardcoded bypass—so collection policies always decide what owners can do.

---

## 2. Resource Grants (`grants/{id}`)

Grants let you share a single record, collection, or blob—or add a targeted block—without editing collection schemas:

- **`allow`:** Grants specific verbs (`["read"]`, `["read", "update"]`, `["*"]`), optionally limited to specific `fields`, a CEL `condition`, and an `expire_time`.
- **`require_proposal`:** Grants propose-only access to a non-owner, or requires human approval when a condition matches (for example, `condition: "actor.is_agent"`).
- **`deny`:** Explicit forbid that **always wins** over ownership, collection `allow` rules, and `allow` grants.

```ts
// Hide one sensitive record from all AI assistants without changing collection policy
await hs.grants.create({
  subject: "*",
  resource: "notes/private-journal",
  verbs: ["*"],
  effect: "deny",
  condition: "actor.is_agent",
});

// Share a document read-only with a contractor for 24 hours
await hs.grants.create({
  subject: "users/contractor",
  resource: "documents/doc_q4",
  verbs: ["read"],
  effect: "allow",
  expire_time: new Date(Date.now() + 86_400_000).toISOString(),
});
```

**Anti-escalation rules:** Admins and resource owners can manage grants on their resources. Apps/agents need `grants:manage` scope and can never grant a verb or field they do not hold, nor create an `allow` grant that bypasses their own `require_proposal` rule. Deleting a record, blob, or collection automatically cascades its grants.

---

## 3. Collection & Field-Level CEL Policies

Each collection stores a `policy` object (editable in `homestead.yaml`, the Console **Access & Policy** view, or `PATCH /v1/types/{name}`).

### Zero-Boilerplate `default_posture`

Instead of repeating standard owner/grant checks on every verb, choose a `default_posture`:

| `default_posture` | Baseline Rule | Best For |
| --- | --- | --- |
| `"owner_and_grants"` | Owners and holders of matching grants can read/write (`is_owner(actor, record) \|\| has_grant(...)`). | User, team, and shared collections (`tasks`, `expenses`, `notes`) |
| `"admin_only"` | Only `groups/admins` and explicit grants. | System or sensitive collections (`invoices`, `audit_logs`) |
| `"authenticated_read"` | Any authenticated caller can read; writes follow `owner_and_grants`. | Shared catalogs and directories |
| `"custom"` | No implicit `allow`—only explicit CEL rules and grants. | Full manual control |

### Complete Policy Example

```json
{
  "default_posture": "owner_and_grants",
  "read": {
    "deny": "actor.is_agent && record.confidential == true"
  },
  "update": {
    "require_proposal": "actor.is_agent && (\"status\" in changed_fields || next.amount > 100)"
  },
  "delete": {
    "require_proposal": "actor.is_agent"
  },
  "approve": {
    "allow": "in_group(actor, \"groups/finance\") && next.amount <= 5000",
    "deny": "proposal.acting_person == actor.path"
  },
  "fields": {
    "internal_audit_note": {
      "read": "!actor.is_agent",
      "write": "!actor.is_agent"
    },
    "status": {
      "write": "in_group(actor, \"groups/admins\") || actor.is_agent",
      "require_proposal": "actor.is_agent"
    }
  }
}
```

### Opt-In Public / Anonymous Access

By default, unauthenticated requests receive `401 Unauthorized`, and wildcard `*` grants never match anonymous callers. To expose public content (like a blog, catalog, or waitlist form), write an explicit `allow` CEL rule on that verb:

```yaml
collections:
  posts:
    policy:
      read:
        allow: "record.published == true || actor.is_authenticated"
      fields:
        draft_notes:
          read: "actor.is_authenticated"
```

### CEL Context & Helper Functions

| Context / Helper | Description |
| --- | --- |
| `actor.*` | `kind`, `id`, `path`, `user`, `client`, `principal`, `person`, `role`, `groups`, `client_groups`, `is_authenticated`, `is_human`, `is_agent`, `is_superuser`, `origin_hook`, `trigger_depth` |
| `record.*` | Existing record before the operation (`read`, `update`, `delete`, `approve`) |
| `input.*` | Raw incoming request body or merge patch (`create`, `update`) |
| `next.*` | Candidate record after merging the patch (`create`, `update`, `approve`) |
| `changed_fields` | List of top-level keys modified on `update` (e.g. `"status" in changed_fields`) |
| `proposal.*` | Available in `approve.{allow,deny}`: `id`, `path`, `status`, `title`, `reason`, `proposed_by`, `acting_person`, `target_owner`, `approvers` |
| `is_owner(actor, record)` | True if `owner == actor.principal` or `actor.groups` contains `owner` |
| `in_group(actor, "groups/...")` | True if `actor.groups` contains the group (accepts `"finance"` or `"groups/finance"`) |
| `has_grant(actor, record, "read")` | True if a matching non-expired grant covers the actor on the record or collection |
| **Reference traversal** | Traverse typed `reference` fields up to depth 2 (e.g. `record.project.owner == actor.principal`); missing refs fail closed as `null` |

### Field-Level Redaction & Side-Channel Protection

- **`fields.<f>.read == false`:** Automatically strips `<f>` from `GET`, `LIST`, `:batchGet`, `?expand=`, MCP tool results, and `/v1/changes:stream`.
- **`fields.<f>.write == false`:** Rejects (`403`) any write modifying `<f>`.
- **`fields.<f>.require_proposal == true`:** Routes any write modifying `<f>` to a human-reviewed Proposal (`202 Accepted`).
- **No filter/search leaks:** `?filter=` cannot probe redacted fields (returns `403` for actor-static redaction or treats record-dependent hidden fields as `null`), and `/v1/search` re-verifies hits against the redacted record so hidden text never leaks in search results.

---

## 4. Token Attenuation & Policy Simulator (`:explain`)

### Short-Lived Attenuated Tokens

Any authenticated caller (including an orchestrator agent) can mint a strictly narrower child token via `POST /v1/tokens:attenuate`, `homestead token attenuate`, `hs.tokens.attenuate(...)`, or the `attenuate_token` MCP tool:

```sh
homestead token attenuate \
  --scopes "expenses:read,expenses:propose" \
  --ttl 900 \
  --cel 'record.owner == "groups/finance"'
```

Child tokens can never widen scopes (`write` → `propose` → `read` only), extend expiry beyond the parent (capped at 24h if the parent doesn't expire), or relax parent CEL constraints (AND-ed together).

### Debugging Rules with `homestead explain`

Test what any user or agent can do on any record—without mutating data—using the Console **Policy Simulator**, `homestead explain`, `POST /v1/policies:explain`, or the `explain_policy` MCP tool:

```sh
homestead explain \
  --verb update \
  --resource expenses/exp-laptop \
  --actor apps/expense-agent \
  --input '{"status":"approved"}'
```

Returns the effective decision (`allow`, `require_proposal`, or `deny`), the ordered trace across token scopes, grants, collection rules, and field rules, any `redacted_fields`, and matching `before_*` hooks.

---

## 5. Evaluation Order & Performance Reference

Every authorization check runs one deterministic pipeline where `Deny < RequireProposal < Allow`:

1. **Global & per-agent guardrails:** Check `agent_mode` (`paused`, `read_only`, `propose_only`) and per-agent write/delete velocity limits.
2. **Token check** (when `client != null`): Expiry (`401`) → scope level (`write` / `propose` / `read`) → token `cel_constraint`.
3. **Explicit Deny:** Any matching `effect = "deny"` grant or `<verb>.deny == true` → **`Deny`**.
4. **Row Allow:** Collection `<verb>.allow == true` (or `default_posture`) or matching `allow` / `require_proposal` grant; otherwise **`Deny`** (`404` on read, `403` on write).
5. **Proposal & Field Checks** (writes): Check `fields.<f>.write`, `fields.<f>.require_proposal`, `<verb>.require_proposal`, and `require_proposal` grants. Direct human superusers bypass `require_proposal` unless a rule explicitly references `actor.role` or `actor.groups`.
6. **Read Redaction:** Strip any field excluded by `fields.<f>.read` or a field-scoped grant.

**Built for SQLite speed:** Transitive group memberships are cached in memory (~50 ns lookup), CEL ASTs are pre-parsed per collection, standard `owner_and_grants` list queries push down directly into indexed SQLite `WHERE` clauses, and reference traversals are cached per request.

### Management API Summary

| Method & Path | Purpose |
| --- | --- |
| `GET/POST /v1/groups`, `GET/PATCH/DELETE /v1/groups/{id}` | Manage subject groups |
| `GET/POST /v1/groups/{id}/members`, `DELETE /v1/groups/{id}/members/{member}` | Manage group members & `manager` roles |
| `GET/POST /v1/grants`, `DELETE /v1/grants/{id}`, `GET /v1/{coll}/{id}/grants` | Manage per-record, collection, and blob grants |
| `POST /v1/tokens:attenuate` | Mint a strictly narrower short-lived child token |
| `POST /v1/policies:explain` | Dry-run permission and hook simulator |
