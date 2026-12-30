---
name: homestead-permissions
description: Designs and debugs Homestead Permissions v2 using nested Subject Groups, per-resource Grants, Collection and Field CEL policies, opt-in public anonymous access, AI agent guardrails, and homestead explain.
---

Use this skill whenever writing collection policies, field-level redaction rules, multi-tenant access controls, public anonymous routes, human-in-the-loop approval rules, or debugging `403 Forbidden` / `202 Accepted` responses in Homestead.

## 1. Permissions v2 Mental Model

Homestead runs one unified authorization engine across REST (`/v1/*`), MCP (`/mcp`), SSE (`/v1/changes:stream`), `?expand=`, blobs, and hybrid search (`/v1/search`). Strictest decision wins (`Deny > RequireProposal > Allow`).

Combine three primitives:
1. **Groups (`groups/{id}`):** Nested subject groups up to depth 4 (cycle-checked). Members carry `role: "member"` or `role: "manager"`. Managers can add/remove members of that group, invite new users into that group (`POST /v1/auth:createInvite`), and approve Proposals on records owned by that group.
2. **Grants (`grants/{id}`):** Per-record, per-collection, or per-blob overrides with `effect: "allow" | "require_proposal" | "deny"`, optional `fields`, CEL `condition`, and `expire_time`.
3. **Collection & Field CEL Policies:** Declarative rules attached to each collection schema.

## 2. Recommended Pattern: Role → Capability Nested Groups

Avoid hardcoding role names (`role-admin`, `role-finance`, `role-pastor`) directly inside CEL policies. Instead, separate **role groups** from **capability groups** via nested group membership:

```yaml
groups:
  role-admin:
    display_name: Administrators
  role-finance-chair:
    display_name: Finance Chair
  role-member:
    display_name: Members
    members:
      - member: groups/role-admin
        role: manager
  cap-donations-write:
    display_name: Capability - Record Donations
    members:
      - groups/role-finance-chair
  cap-directory-read:
    display_name: Capability - Read Directory
    members:
      - groups/role-admin
      - groups/role-finance-chair
      - groups/role-member
```

Then write policies against capability groups (`in_group(actor, "groups/cap-donations-write")`). Adding a new custom role later only requires adding a group edge—zero CEL rewrites.

> **Separation-of-duties note:** Keep `group_members` roles strictly `"member" | "manager"` and do not grant non-finance admins `manager` on finance groups if they also hold invite privileges.

## 3. Exact CEL Syntax, Roots & Built-ins

Homestead CEL helper names are **snake_case** (never camelCase):

| Identifier | Available in | Meaning |
| --- | --- | --- |
| `actor.*` | All rules | `kind` (`"anonymous"`, `"user"`, `"superuser"`, `"app"`), `id`, `path`, `user`, `client`, `principal`, `role`, `groups`, `client_groups`, `is_authenticated`, `is_human`, `is_agent`, `is_superuser`, `origin_hook`, `trigger_depth` |
| `record.*` | `read`, `update`, `delete`, `approve` | Existing persisted record (`null` on create) |
| `input.*` | `create`, `update` | Raw incoming request body / JSON Merge Patch |
| `next.*` | `create`, `update`, `approve` | Candidate record after applying patch (`null` on delete) |
| `changed_fields` | `update`, `approve` | Top-level keys changed on `PATCH` (e.g. `"status" in changed_fields`) |
| `proposal.*` | `approve.{allow,deny}` | `id`, `path`, `status`, `title`, `reason`, `policy_reason`, `proposed_by`, `acting_person`, `target_owner`, `approvers` |
| `is_owner(actor, record)` | All rules | `record.owner == actor.principal` or `actor.groups` contains `record.owner` |
| `in_group(actor, "groups/...")` | All rules | Transitive membership in `actor.groups` (accepts `"finance"` or `"groups/finance"`) |
| `has_grant(actor, record, "read")` | All rules | Active, non-expired grant for actor on record |
| `record.<ref_field>.<attr>` | All rules | Reference traversal up to depth 2 (missing targets evaluate to `null`) |

### `default_posture` options

- `owner_and_grants` — owners + matching grants read/write (default for multi-tenant data).
- `admin_only` — only `groups/admins` + explicit grants (sensitive collections like ledgers/audit logs).
- `authenticated_read` — any signed-in user reads; writes follow `owner_and_grants`.
- `custom` — no implicit `allow`; every verb relies solely on explicit CEL rules and grants.

## 4. Field-Level Redaction & Opt-In Public Pages

Unauthenticated requests receive `401` by default, and `*` grants never match anonymous callers. To build a public shareable page (e.g. a zero-login potluck sign-up or public CMS page) without leaking private fields:

```yaml
collections:
  events:
    policy:
      default_posture: custom
      read:
        allow: 'record.is_public == true || in_group(actor, "groups/cap-events-read")'
      create:
        allow: 'in_group(actor, "groups/cap-events-manage")'
      delete:
        allow: 'in_group(actor, "groups/cap-events-manage")'
        require_proposal: "actor.is_agent"
      fields:
        internal_notes:
          read: "actor.is_authenticated"
        coordinator_phone:
          read: 'in_group(actor, "groups/cap-events-manage")'

  signups:
    policy:
      default_posture: custom
      read:
        allow: 'record.event.is_public == true || actor.is_authenticated'
      create:
        allow: 'next.event.is_public == true || actor.is_authenticated'
      fields:
        signer_email:
          read: 'in_group(actor, "groups/cap-events-manage")'
```

- Redacted fields (`fields.<f>.read == false`) are stripped across `GET`, `LIST`, `:batchGet`, `?expand=`, `/v1/search`, MCP, and SSE `/v1/changes:stream`, and cannot be probed via `?filter=`.
- Always keep `delete.require_proposal: "actor.is_agent"` on important collections so connected AI agents propose deletes for human approval rather than executing them directly.

## 5. Debugging with `homestead explain`

Never guess why a request returned `403` or `202`—run the dry-run policy simulator:

```sh
homestead explain --verb update --resource expenses/ex1 --actor users/alice --input '{"status":"approved"}'
```

Or via SDK / MCP: `hs.policies.explain({ verb, resource, actor, input })` or the `explain_policy` MCP tool.
