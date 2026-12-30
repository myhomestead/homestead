# Permissions and multi-tenancy

Homestead runs one authorization engine (Permissions v2) across REST (`/v1/*`), MCP (`/mcp`), real-time SSE (`/v1/changes:stream`), `?expand=`, blobs, and hybrid search (`/v1/search`).

Access rules combine four building blocks:
1. Groups (`groups/{id}`) for nested teams with `member` and `manager` roles
2. Resource grants (`grants/{id}`) for sharing or blocking one record, collection, or blob
3. Collection and field CEL policies for row rules, field redaction, approval rules, and opt-in public access
4. The policy simulator (`homestead explain`) for dry-running any check without mutating data

---

## Model multi-tenancy with groups and ownership

Every record and blob has an `owner` field that holds `users/{id}`, `superusers/{id}`, `groups/{id}`, or `apps/{id}`. Ownership is a regular field checked by collection policies rather than a hardcoded bypass.

A group (`groups/{id}`) contains users, superusers, apps, or nested groups up to depth 4. Homestead rejects group cycles and creates `groups/admins` automatically.

```ts
// Model a multi-tenant workspace as a group
await hs.groups.create({ id: "acme", display_name: "Acme Corp" });

// Add a regular member and a group manager
await hs.groups.addMember("groups/acme", { member: "users/sam", role: "member" });
await hs.groups.addMember("groups/acme", { member: "users/maria", role: "manager" });
```

- **Group managers (`role: "manager"`).** Managers can add or remove members of their group. They can also approve Proposals on records owned by that group (`owner == "groups/acme"`).
- **Delegated group isolation.** `actor.groups` resolves from `actor.principal` (`user` when present, otherwise `client`), never from their union. A regular user calling through a privileged app does not inherit the app's groups. Use `actor.client_groups` when a rule needs to match an agent category.

---

## Share or block specific items with grants (`grants/{id}`)

Use grants to share or restrict a single record, collection, or blob without editing collection schemas:

| Effect | Behavior |
| --- | --- |
| `allow` | Grants listed verbs (`["read"]`, `["read", "update"]`, or `["*"]`), with optional `fields`, CEL `condition`, and `expire_time`. |
| `require_proposal` | Grants propose-only access to a non-owner, or requires human approval when `condition` matches. |
| `deny` | Explicit block that overrides ownership, collection `allow` rules, and `allow` grants. |

```ts
// Hide one private note from all AI agents without changing collection policy
await hs.grants.create({
  subject: "*",
  resource: "notes/private-journal",
  verbs: ["*"],
  effect: "deny",
  condition: "actor.is_agent",
});

// Share one document read-only with a contractor for 24 hours
await hs.grants.create({
  subject: "users/contractor",
  resource: "documents/doc_q4",
  verbs: ["read"],
  effect: "allow",
  expire_time: new Date(Date.now() + 86_400_000).toISOString(),
});
```

> [!NOTE]
> Admins and resource owners can manage grants on their resources. Apps and agents need the `grants:manage` scope, cannot grant verbs or fields they do not hold, and cannot create an `allow` grant that bypasses their own `require_proposal` rule. Deleting a record or collection deletes its grants.

---

## Write collection and field CEL policies

Each collection stores a `policy` object. Edit it in `homestead.yaml`, **Access & Policy** (`#/access`), or `PATCH /v1/types/{name}`.

### Choose a `default_posture`

Set `default_posture` so you do not have to repeat standard owner and grant checks on every verb:

| `default_posture` | Baseline rule | Best fit |
| --- | --- | --- |
| `"owner_and_grants"` | Owners (`is_owner(actor, record)`) and holders of matching grants can read and write. | User, team, and multi-tenant collections (`tasks`, `expenses`, `notes`). |
| `"admin_only"` | Only `groups/admins` and explicit grants can access records. | Operator or sensitive collections (`invoices`, `audit_logs`). |
| `"authenticated_read"` | Any authenticated caller can read. Writes follow `owner_and_grants`. | Shared catalogs and directories. |
| `"custom"` | No implicit `allow`. Only explicit CEL rules and grants apply. | Full manual control. |

### Full policy shape

`fields.<name>` and `approve.{allow,deny}` are top-level keys inside `policy`:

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

### Field-level redaction and side-channel protection

- When `fields.<f>.read` evaluates to `false`, Homestead strips `<f>` from `GET`, `LIST`, `:batchGet`, `?expand=`, MCP responses, and `/v1/changes:stream`.
- When `fields.<f>.write` evaluates to `false`, Homestead rejects any write that modifies `<f>` with `403 Forbidden`.
- When `fields.<f>.require_proposal` evaluates to `true`, Homestead routes any write that modifies `<f>` to a human-reviewed Proposal (`202 Accepted`).
- Filter queries (`?filter=`) cannot probe redacted fields. Actor-static redaction returns `403 Forbidden`, and record-dependent hidden fields evaluate as `null`. `/v1/search` re-verifies hits against the redacted record so hidden text never leaks.

### Opt-in public access

Unauthenticated requests receive `401 Unauthorized` by default, and wildcard `*` grants never match anonymous callers. To expose a public blog, catalog, or waitlist form, add an explicit `allow` CEL rule on that verb:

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

## CEL variables and helper functions

| Expression | Available in | Description |
| --- | --- | --- |
| `actor.*` | All rules | `kind`, `id`, `path`, `user`, `client`, `principal`, `role`, `groups`, `client_groups`, `is_authenticated`, `is_human`, `is_agent`, `is_superuser`, `origin_hook`, `trigger_depth` |
| `record.*` | `read`, `update`, `delete`, `approve` | Existing record before the operation (`null` on create proposals) |
| `input.*` | `create`, `update` | Raw incoming request body or merge patch |
| `next.*` | `create`, `update`, `approve` | Candidate record after merging the patch (`null` on delete proposals) |
| `changed_fields` | `update`, `approve` | Top-level keys modified on `PATCH` (for example `"status" in changed_fields`) |
| `proposal.*` | `approve.{allow,deny}` | `id`, `path`, `status`, `title`, `reason`, `policy_reason`, `proposed_by`, `acting_person`, `target_owner`, `approvers` |
| `is_owner(actor, record)` | All rules | True when `record.owner == actor.principal` or `actor.groups` contains `record.owner` |
| `in_group(actor, "groups/...")` | All rules | True when `actor.groups` contains the group (accepts `"finance"` or `"groups/finance"`) |
| `has_grant(actor, record, "read")` | All rules | True when an active, non-expired grant covers the actor |
| Reference traversal | All rules | Traverses typed `reference` fields up to depth 2 (for example `record.project.owner == actor.principal`). Missing references evaluate as `null`. |

---

## Evaluation order and `homestead explain`

Every authorization check runs in one fixed order where the strictest decision wins (`Deny` overrides `RequireProposal`, which overrides `Allow`):

1. **Guardrails.** Check global `agent_mode` (`paused`, `read_only`, `propose_only`) and per-agent velocity limits.
2. **Token checks.** When `client` is present, verify expiry (`401`), scope level (`write`, `propose`, `read`), and token `cel_constraint`.
3. **Explicit deny.** Any matching `deny` grant or `<verb>.deny == true` returns `Deny`.
4. **Row allow.** Require `<verb>.allow == true` (or `default_posture`) or a matching `allow` or `require_proposal` grant. Otherwise return `Deny` (`404` on read, `403` on write).
5. **Proposal and field rules.** On writes, evaluate `fields.<f>.write`, `fields.<f>.require_proposal`, `<verb>.require_proposal`, and `require_proposal` grants. Direct human superusers bypass `require_proposal` unless a rule references `actor.role` or `actor.groups`.
6. **Read redaction.** Strip fields excluded by `fields.<f>.read` or a field-scoped grant.

### Dry-run any rule with `homestead explain`

Simulate what any user or agent can do on any record without mutating data. Use the **Policy Simulator** (`#/access`), `homestead explain`, `hs.policies.explain(...)`, or MCP `explain_policy`:

```sh
homestead explain \
  --verb update \
  --resource expenses/exp-laptop \
  --actor apps/expense-agent \
  --input '{"status":"approved"}'
```

The response returns the effective `decision` (`allow`, `require_proposal`, or `deny`), the ordered `trace` across scopes, grants, collection rules, and field rules, any `redacted_fields`, `sql_pushdown`, and matching `before_*` hooks.

---

## Next steps

<!-- cards:start -->
- [Human-in-the-loop approvals](approvals.md): Configure tri-state proposals, revision loops, and multi-tenant `policy.approve`.
- [AI agents and MCP](agents.md): See how `actor.is_agent` and permission-filtered MCP discovery protect your data.
- [CEL, MCP, and REST API reference](reference/api-cel-mcp.md): Read the complete CEL reference and management endpoints.
<!-- cards:end -->
