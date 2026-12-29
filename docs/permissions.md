# Permissions & Multi-Tenancy

Homestead enforces **one unified authorization engine (Permissions v2)** across REST (`/v1/*`), MCP (`/mcp`), real-time SSE (`/v1/changes:stream`), `?expand=`, blobs, and hybrid search (`/v1/search`).

Instead of scattering permission checks across frontend routes, backend controllers, and MCP wrappers, you express access once using four composable building blocks:

1. **Groups (`groups/{id}`):** Nestable sets of users and apps with `member` and `manager` roles.
2. **Resource Grants (`grants/{id}`):** Share or block individual records, collections, or blobs—with optional expiration, field masks, and CEL conditions.
3. **Collection & Field CEL Policies:** Row-level access, pre/post-mutation checks (`record.*` vs. `next.*`), field redaction, human approval rules (`approve`), and opt-in public access.
4. **Policy Simulator (`homestead explain`):** Dry-run any check for any user or agent without mutating data.

---

## 1. Groups, Ownership & Multi-Tenancy

Every record and blob has an `owner` field accepting `users/{id}`, `superusers/{id}`, `groups/{id}`, or `apps/{id}`. Ownership is a normal data attribute—not a hardcoded bypass—so collection policies always decide what owners can do.

A **Group** (`groups/{id}`) holds users, superusers, apps, or nested groups (up to depth 4; cycles are rejected). `groups/admins` is created automatically.

```ts
// Model a multi-tenant workspace or department as a group
await hs.groups.create({ id: "acme", display_name: "Acme Corp" });

// Add a regular member and a group manager
await hs.groups.addMember("groups/acme", { member: "users/sam", role: "member" });
await hs.groups.addMember("groups/acme", { member: "users/maria", role: "manager" });
```

- **Group managers (`role: "manager"`):** Can add/remove members of their own group **and** approve human-in-the-loop proposals on records owned by that group (`owner == "groups/acme"`).
- **Delegated group isolation:** `actor.groups` always resolves strictly from `actor.principal` (`user` when present, else `client`)—never the union. A regular user calling through a privileged app never inherits the app's groups (`actor.client_groups` is exposed separately if needed).

---

## 2. Resource Grants (`grants/{id}`)

Grants let you share or restrict a single record, collection, or blob without modifying collection schemas:

| Effect | Behavior |
| --- | --- |
| `allow` | Grants specified verbs (`["read"]`, `["read", "update"]`, `["*"]`), optionally limited to `fields`, a CEL `condition`, and `expire_time`. |
| `require_proposal` | Grants propose-only access to a non-owner, or requires human approval when `condition` matches. |
| `deny` | Explicit forbid that **always wins** over ownership, collection `allow` rules, and `allow` grants. |

```ts
// Hide one sensitive note from all AI agents without changing collection policy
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

> [!NOTE]
> **Anti-escalation:** Admins and resource owners can manage grants on their resources. Apps/agents require `grants:manage` scope, can never grant verbs or fields they don't hold, and can never create an `allow` grant that bypasses their own `require_proposal` rule. Deleting a record or collection cascades its grants automatically.

---

## 3. Collection & Field-Level CEL Policies

Each collection stores a `policy` object (editable in `homestead.yaml`, **Access & Policy** at `#/access`, or `PATCH /v1/types/{name}`).

### Zero-Boilerplate `default_posture`

Pick a baseline posture so you don't have to repeat owner/grant checks on every verb:

| `default_posture` | Baseline Rule | Best For |
| --- | --- | --- |
| `"owner_and_grants"` | Owners (`is_owner(actor, record)`) and holders of matching grants can read/write. | User, team, and multi-tenant collections (`tasks`, `expenses`, `notes`) |
| `"admin_only"` | Only `groups/admins` and explicit grants. | Sensitive or operator collections (`invoices`, `audit_logs`) |
| `"authenticated_read"` | Any authenticated caller can read; writes follow `owner_and_grants`. | Shared catalogs and directories |
| `"custom"` | No implicit `allow`—only explicit CEL rules and grants. | Full manual control |

### Complete Policy Shape

Notice that `fields.<name>` and `approve.{allow,deny}` are **top-level keys** inside `policy`:

```yaml
collections:
  expenses:
    policy:
      default_posture: owner_and_grants
      read:
        deny: "actor.is_agent && record.confidential == true"
      update:
        require_proposal: 'actor.is_agent && ("status" in changed_fields || next.amount > 100)'
      delete:
        require_proposal: "actor.is_agent"
      approve:
        allow: 'in_group(actor, "groups/finance") && next.amount <= 5000'
        deny: "proposal.acting_person == actor.path"
      fields:
        internal_audit_note:
          read: "!actor.is_agent"
          write: "!actor.is_agent"
        status:
          write: 'in_group(actor, "groups/admins") || actor.is_agent'
          require_proposal: "actor.is_agent"
```

### Field-Level Redaction & Side-Channel Protection

- **`fields.<f>.read == false`:** Strips `<f>` from `GET`, `LIST`, `:batchGet`, `?expand=`, MCP results, and `/v1/changes:stream`.
- **`fields.<f>.write == false`:** Rejects (`403`) any write modifying `<f>`.
- **`fields.<f>.require_proposal == true`:** Routes any write modifying `<f>` to a human-reviewed Proposal (`202 Accepted`).
- **No filter or search leaks:** `?filter=` cannot probe redacted fields (returns `403` for actor-static redaction or treats record-dependent hidden fields as `null`), and `/v1/search` re-verifies hits against the redacted record.

### Opt-In Public / Anonymous Access

By default, unauthenticated traffic gets `401 Unauthorized`, and wildcard `*` grants never match anonymous visitors. To expose a public blog, catalog, or waitlist form, add an explicit `allow` CEL rule on that verb:

```yaml
collections:
  posts:
    policy:
      read:
        allow: "record.published == true || actor.is_authenticated"
      fields:
        draft_notes:
          read: "actor.is_authenticated"
  waitlist:
    policy:
      create:
        allow: "true" # rate-limited per IP; add require_proposal: "true" to moderate submissions
```

---

## 4. CEL Variables & Helper Functions

| Expression | Available In | Description |
| --- | --- | --- |
| `actor.*` | All rules | `kind`, `id`, `path`, `user`, `client`, `principal`, `role`, `groups`, `client_groups`, `is_authenticated`, `is_human`, `is_agent`, `is_superuser`, `origin_hook`, `trigger_depth` |
| `record.*` | `read`, `update`, `delete`, `approve` | Existing record before the operation |
| `input.*` | `create`, `update` | Raw incoming request body or merge patch |
| `next.*` | `create`, `update`, `approve` | Candidate record after merging the patch |
| `changed_fields` | `update`, `approve` | Top-level keys modified (e.g. `"status" in changed_fields`) |
| `proposal.*` | `approve.{allow,deny}` | `id`, `path`, `status`, `title`, `reason`, `proposed_by`, `acting_person`, `target_owner`, `approvers` |
| `is_owner(actor, record)` | All rules | True if `record.owner == actor.principal` or `actor.groups` contains `record.owner` |
| `in_group(actor, "groups/...")` | All rules | True if `actor.groups` contains the group (accepts `"finance"` or `"groups/finance"`) |
| `has_grant(actor, record, "read")` | All rules | True if a matching non-expired grant covers the actor |
| **Reference traversal** | All rules | Traverse typed `reference` fields up to depth 2 (e.g. `record.project.owner == actor.principal`); missing refs fail closed as `null` |

---

## 5. Evaluation Order & Debugging with `homestead explain`

Every check runs one deterministic lattice where **strictest always wins** (`Deny < RequireProposal < Allow`):

1. **Guardrails:** Global `agent_mode` (`paused`, `read_only`, `propose_only`) + per-agent velocity limits.
2. **Token check** (when `client != null`): Expiry (`401`) → scope level (`write` / `propose` / `read`) → token `cel_constraint`.
3. **Explicit Deny:** Any matching `deny` grant or `<verb>.deny == true` → **`Deny`**.
4. **Row Allow:** Collection `<verb>.allow == true` (or `default_posture`) or matching `allow` / `require_proposal` grant; otherwise **`Deny`** (`404` on read, `403` on write).
5. **Proposal & Field Rules** (writes): Check `fields.<f>.write`, `fields.<f>.require_proposal`, `<verb>.require_proposal`, and `require_proposal` grants. Direct human superusers bypass `require_proposal` unless a rule explicitly references `actor.role` or `actor.groups`.
6. **Read Redaction:** Strip fields excluded by `fields.<f>.read` or a field-scoped grant.

### Dry-Run Any Rule Without Mutating Data

Use the Console **Policy Simulator** (`#/access`), `homestead explain`, `hs.policies.explain(...)`, or the MCP `explain_policy` tool:

```sh
homestead explain \
  --verb update \
  --resource expenses/exp-laptop \
  --actor apps/expense-agent \
  --input '{"status":"approved"}'
```

Returns the effective `decision` (`allow`, `require_proposal`, or `deny`), the ordered `trace` across scopes, grants, collection rules, and field rules, `redacted_fields`, `sql_pushdown`, and matching `before_*` hooks.

---

## Next Steps

<!-- cards:start -->
- [Human-in-the-Loop Approvals](approvals.md) — Configure tri-state proposals, revision loops, and multi-tenant `policy.approve`.
- [AI Agents & MCP](agents.md) — See how `actor.is_agent` and permission-filtered MCP discovery protect your data.
- [CEL, MCP & REST API Reference](reference/api-cel-mcp.md) — Complete CEL reference and management endpoints.
<!-- cards:end -->
