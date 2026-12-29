# Access, Proposals & Agent Guardrails

Traditional backends force an all-or-nothing choice for AI agents: either lock them into read-only mode or hand them full write access and hope for the best.

Homestead solves this with a **tri-state authorization engine** built directly into the database layer:

| Decision | HTTP Status | What Happens |
| --- | --- | --- |
| **Allow** | `200 OK` | The write commits to SQLite immediately and returns the record. |
| **RequireProposal** | `202 Accepted` | The change is staged as a reviewable **Proposal** linked to an AEP-151 **Operation** (`done: false`) until a human approves, requests changes, or rejects it. |
| **Deny** | `403 Forbidden` | The request is rejected immediately with RFC 9457 Problem Details. |

Scopes, collection CEL policies, field rules, `before_*` hooks, and runtime guardrails all compose cleanly under one rule: **the strictest decision always wins** (`Deny` overrides `RequireProposal`, which overrides `Allow`).

---

## 1. How Tri-State Proposals Work

### Step 1: Set a `require_proposal` rule (or `:propose` scope)

You can trigger human review in three ways:
1. **Token scope (`<collection>:propose`):** Every write made with that token is automatically staged for review—even if the collection policy would otherwise allow it.
2. **Collection or field CEL rule:** Escalate only risky writes (for example, large amounts or sensitive status changes) while letting routine edits commit immediately:

```yaml
collections:
  expenses:
    policy:
      default_posture: owner_and_grants
      update:
        require_proposal: 'actor.is_agent && ("status" in changed_fields || next.amount > 100)'
      delete:
        require_proposal: "actor.is_agent"
```

*(New collections automatically ship with `delete.require_proposal = "actor.is_agent"`, so agents can never silently delete data unless you explicitly allow it.)*

3. **Dynamic `before_*` hook escalation:** A Pull Worker, HTTP webhook, or AI hook can inspect external context (such as a monthly budget) and return `{ "decision": "require_proposal", "reason": "..." }`.

### Step 2: The caller receives `202 Accepted` + an AEP-151 Operation

When a mutating call (`POST`, `PATCH`, `DELETE`, `:undelete`, link/schema mutation, blueprint apply, or Custom Action) requires approval, Homestead creates a `proposals/{id}` and returns an ongoing `operations/{id}`:

```json
{
  "path": "operations/op_9f3k2m",
  "id": "op_9f3k2m",
  "done": false,
  "metadata": {
    "kind": "proposal_approval",
    "proposal": "proposals/pr_8a1b",
    "actor": "apps/expense-agent",
    "reason": "policy rule: actor.is_agent && (\"status\" in changed_fields || next.amount > 100)"
  }
}
```

- **MCP agents** are automatically subscribed to `homestead://operations/{id}` and receive an instant SSE wakeup (`notifications/resources/updated`) the moment a human acts—zero polling.
- **SDK callers** can branch with `hs.isOperation(res)` and call `await hs.operations.wait(res)`, or simply pass `{ wait: true }` to wait automatically over SSE.
- **Multi-step atomic proposals:** Agents or apps can bundle 1 to 100 changes (including `$ref:0` intra-batch references) into one reviewable unit via `POST /v1/proposals` or the `propose_changes` MCP tool.

### Step 3: Human review, revisions, or 1-click undo

Humans can review proposals with field-level before/after diffs from four synchronized surfaces:

- **Console Review Inbox (`#/inbox`):** Live pending badge, inline edit-before-approve, **Approve**, **Request changes**, **Reject**, and **Undo** after approval.
- **CLI (`homestead proposal`):**
  ```sh
  homestead proposal list --status pending
  homestead proposal get pr_8a1b
  homestead proposal approve pr_8a1b --note "Verified receipt"
  homestead proposal request-changes pr_8a1b --note "Split hardware and accessories into separate line items"
  homestead proposal reject pr_8a1b --reason "Duplicate request"
  homestead proposal undo pr_8a1b
  ```
- **Slack Bot ([`integrations/slack/`](../integrations/slack/README.md)):** Outbound Socket Mode bot (no public URL needed) posting interactive Block Kit diff cards synced bi-directionally with the Console and CLI.
- **macOS Menu-Bar App ([`desktop-macos/`](../desktop-macos/README.md)):** Native macOS notifications with inline Approve/Reject actions.

---

## 2. The Revision Loop (`needs_revision`)

Real reviews aren't always binary approve/reject. When a reviewer wants the agent to fix something before committing:

1. **Reviewer requests changes:** Calls `POST /v1/proposals/{id}:requestChanges` (`homestead proposal request-changes` or **Request changes** in the Console) with a `note`.
2. **Agent wakes up with feedback:** The proposal status changes from `pending` to `needs_revision`, and the agent receives the reviewer's note over SSE (the linked Operation stays `done: false`).
3. **Agent revises in place:** The agent calls `revise_proposal` over MCP (or `POST /v1/proposals/{id}:revise` / `hs.proposals.revise(...)`) with updated changes and a note. The proposal returns to `pending` with full revision history attached so the reviewer can approve immediately.

---

## 3. Multi-Tenant Human Approvals (`policy.approve` & Group Managers)

By default, approval authority follows clear tenant boundaries:

- **Private user records (`owner == "users/sam"`):** Strictly `users/sam` (never another user or app).
- **Group-owned records (`owner == "groups/finance"`):** Superusers, **group managers** (`role: "manager"` in `groups/finance`), or non-agent apps with explicit `proposals:decide` scope.
- **Schema, Blueprint, blob, or global action proposals:** Superusers (or non-agent apps with `proposals:decide`).

For custom multi-tenant workflows (such as approval thresholds, peer review, or department routing), add a `policy.approve` block to any collection:

```yaml
collections:
  expenses:
    policy:
      approve:
        # Any Finance team member can approve expenses up to $5,000;
        # higher amounts require a Finance manager or Finance Director group.
        allow: 'in_group(actor, "groups/finance") && (next.amount <= 5000 || in_group(actor, "groups/finance-directors"))'
        # Optional hard deny (overrides allow, group managers, and even superuser break-glass):
        deny: 'proposal.acting_person == actor.path'
```

**Available CEL variables in `policy.approve`:**
- `actor.*` — the reviewing human (`path`, `user`, `groups`, `is_human`, `is_superuser`, etc.)
- `record.*` / `next.*` / `changed_fields` — the before and proposed-after state of each record in the proposal
- `proposal.*` — `id`, `path`, `status`, `title`, `reason`, `policy_reason`, `proposed_by`, `acting_person`, `target_owner`, `approvers`

**Personalized reviewer queues:** Pass `?can_decide=true` to `GET /v1/proposals` (or `hs.proposals.list({ canDecide: true })`) to show each signed-in human only the proposals they are actually authorized to decide.

### Hard Security Invariants

1. **Agents can never approve or reject:** Any request with `actor.is_agent == true` is unconditionally blocked (`403`) on `:approve`, `:reject`, `:requestChanges`, and `:undo`.
2. **No self-approval on shared records:** A user cannot approve a proposal they submitted directly on a shared/group record, and an app with `proposals:decide` can never approve its own proposal.
3. **Optimistic concurrency (`base_etag`):** If a record changed while a proposal was waiting, approval fails cleanly with `412 Precondition Failed` unless the human passes `force: true`.
4. **Automatic `recheck_on_approval` hooks:** A `before_*` hook with `recheck_on_approval: true` re-runs right before commit (for example, to re-verify a spending cap that may have changed while the proposal sat in the queue).
5. **Runaway caps & TTL:** Pending proposals are capped at 50 per proposer (`429`) and automatically expire after 14 days (completing the linked Operation with HTTP `408`).

---

## 4. Runtime Agent Guardrails, Kill Switch & 1-Click Undo

Even with well-written CEL policies, operators need live circuit breakers when an agent misbehaves. Manage these in **Agent Activity** (`#/activity`) or via CLI/API:

### Global Agent Mode (Emergency Kill Switch)

```sh
# Inspect current mode
homestead guardrails get

# Route ALL agent writes to the Review Inbox
homestead guardrails set --mode propose_only

# Allow agent reads, block all writes and proposals (403)
homestead guardrails set --mode read_only

# Full emergency stop: block all agent reads, writes, and MCP calls (503)
homestead guardrails set --mode paused

# Resume normal operation
homestead guardrails set --mode active
```

API: `GET` / `PATCH /v1/homestead/agent-guardrails` (`{ "agent_mode": "active" | "propose_only" | "read_only" | "paused" }`).

### Per-Agent Velocity / Blast-Radius Limits

Limit how fast any individual agent can write or delete before tripping a circuit breaker:

```sh
homestead guardrails limits expense-agent \
  --max-writes-per-hour 30 \
  --max-deletes-per-day 5 \
  --on-limit require_proposal   # or "deny" (returns 429)
```

API: `GET` / `PATCH /v1/apps/{id}/guardrails`.

### 1-Click Undo & Agent Activity Feed

- **Proposal Undo:** Approved proposals can be rolled back cleanly in one step via **Undo** in the Console, `homestead proposal undo <id>`, `POST /v1/proposals/{id}:undo`, or `hs.proposals.undo(path)`.
- **Per-Agent Bulk Undo:** Roll back all changes made by a specific agent since a timestamp with `homestead token undo <app-id> --since 2026-12-28T00:00:00Z`.
- **Agent Activity View (`#/activity`):** Inspect live MCP sessions (`GET /v1/mcp/sessions`), recent agent writes, proposal decisions, and trigger the kill switch or undo actions from one dashboard.

---

## 5. Actor Identity Model (Why Agents Can't Bypass Rules)

Homestead never trusts spoofable headers like `User-Agent`. Every request resolves to a server-verified `ActorContext`:

- **Direct human sessions** (Console/app password or WebAuthn passkey): `is_human = true`, `is_agent = false`.
- **Every request to `/mcp`:** unconditionally forces `is_agent = true` (even with a superuser token).
- **OAuth 2.1 agent connections & tokens with `kind = "agent"`:** keep `is_agent = true` across `/mcp`, REST `/v1/*`, search, and SSE streams—so an agent cannot evade rules by switching from MCP to REST.
- **Non-agent apps (`kind = "app"`):** `is_human = false`, `is_agent = false`. Only non-agent apps can be granted `proposals:read` / `proposals:decide` (for example, the Slack approval bot).

---

## 6. HTTP & SDK Quick Reference

### Proposals & Operations Endpoints

| Method | Route | Purpose |
| --- | --- | --- |
| `GET` | `/v1/proposals` | List proposals (`?status=pending\|needs_revision\|approved\|rejected\|cancelled\|expired&can_decide=true`) |
| `POST` | `/v1/proposals` | Submit an explicit multi-op batch proposal (`202 Accepted` + Operation) |
| `GET` | `/v1/proposals/{id}` | Fetch proposal details, revision history, and live before/after snapshots |
| `POST` | `/v1/proposals/{id}:approve` | Approve (with optional inline `edits`, `note`, `force`) and commit atomically |
| `POST` | `/v1/proposals/{id}:reject` | Reject with optional `{ reason }` |
| `POST` | `/v1/proposals/{id}:requestChanges` | Move to `needs_revision` with `{ note }` and wake the waiting agent |
| `POST` | `/v1/proposals/{id}:revise` | Proposer updates changes and resubmits as `pending` |
| `POST` | `/v1/proposals/{id}:undo` | Roll back an approved proposal |
| `GET` | `/v1/operations` / `/v1/operations/{id}` | Inspect pending or completed AEP-151 Operations |
| `POST` | `/v1/operations/{id}:cancel` | Cancel a pending Operation and its linked Proposal |

### `@myhomestead/sdk` Helpers

- `hs.isOperation(res)` — TypeScript type guard for `202 Accepted` responses
- `hs.operations.{list, get, wait, cancel}` — inspect or await AEP-151 Operations over SSE
- `hs.proposals.{list, get, create, approve, reject, requestChanges, revise, undo}` — full human-in-the-loop workflow from TypeScript
- Pass `{ wait: true, timeoutMs }` to any SDK write (`create`, `update`, `delete`, `undelete`, `actions.invoke`) to transparently await approval over SSE.
