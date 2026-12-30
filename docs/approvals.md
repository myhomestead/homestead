# Human-in-the-Loop Approvals

Traditional backends force an all-or-nothing choice for AI agents: lock them into read-only mode, or hand them full write access and hope for the best.

Homestead builds a **tri-state authorization engine** directly into the database layer:

| Decision | HTTP Status | What Happens |
| --- | --- | --- |
| **Allow** | `200 OK` | The write commits to SQLite immediately and returns the record. |
| **RequireProposal** | `202 Accepted` | The change is staged as a reviewable **Proposal** (`proposals/{id}`) linked to an AEP-151 **Operation** (`done: false`) until a human approves, requests changes, or rejects it. |
| **Deny** | `403 Forbidden` | Rejected immediately with RFC 9457 Problem Details. |

Scopes, collection CEL rules, field rules, `before_*` hooks, and runtime guardrails all compose under one invariant: **the strictest decision always wins** (`Deny < RequireProposal < Allow`).

---

## 1. Three Ways to Trigger Human Review

1. **Propose-only token scope (`<collection>:propose`):** Every write made with that token is automatically staged for review—even if the collection policy would otherwise allow it.
2. **Collection or field CEL rule (`require_proposal`):** Let routine edits commit immediately while escalating sensitive mutations:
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
3. **Dynamic `before_*` hook escalation:** Set `can_require_proposal: true` on a `before_*` hook so a Pull Worker, HTTP webhook, or AI hook can check live external context (like a monthly budget) and return `{ "decision": "require_proposal", "reason": "Over monthly budget" }`.

---

## 2. The Proposal Lifecycle & Revision Loop

Real reviews aren't always binary approve/reject. Homestead supports a full back-and-forth revision loop before anything commits:

```text
  Agent calls update_record / propose_changes
                  │
                  ▼ (202 Accepted + operations/{id}, done: false)
           ┌─────────────┐
           │   pending   │ ◄────────── Agent calls revise_proposal / :revise
           └──────┬──────┘                     ▲
                  │                            │ (SSE wakeup with reviewer note)
      ┌───────────┼───────────────┐            │
      ▼           ▼               ▼            │
  :approve     :reject      :requestChanges ───┘
      │           │         (status: needs_revision)
      ▼           ▼
   approved    rejected
      │
      ▼ (optional 1-click rollback)
    :undo
```

### Multi-Step Atomic Proposals

Agents or apps can bundle **1 to 100 changes** (record creates/updates/deletes, links, schema changes, or blob deletes—supporting `$ref:0` intra-batch references) into a single reviewable Proposal via `POST /v1/proposals`, `hs.proposals.create(...)`, or the MCP `propose_changes` tool. When approved, the entire batch commits atomically in one SQLite transaction.

### The Revision Loop (`needs_revision`)

1. **Reviewer requests changes:** Clicks **Request changes** in the Console Review Inbox (`#/inbox`), runs `homestead proposal request-changes <id> --note "..."`, or calls `hs.proposals.requestChanges(id, "Please attach the receipt blob.")`.
2. **Agent wakes up with feedback:** Status moves to `needs_revision` and Homestead pushes an SSE notification to the waiting MCP session or SDK client. The linked Operation stays `done: false`.
3. **Agent revises in place:** The agent calls `revise_proposal` over MCP (or `hs.proposals.revise(id, { changes, note })`) with updated changes. Status returns to `pending` with the full comment & revision history preserved.

---

## 3. Multi-Tenant Approvals (`policy.approve` & Group Managers)

By default, approval authority respects tenant boundaries:

- **Private user records (`owner == "users/sam"`):** Strictly `users/sam`.
- **Group-owned records (`owner == "groups/finance"`):** Superusers, **group managers** (`role: "manager"` in `groups/finance`), or non-agent apps with `proposals:decide` scope.
- **Schema, Blueprint, blob, or global action proposals:** Superusers (or non-agent apps with `proposals:decide`).

For custom multi-tenant workflows—such as approval ceilings, peer review, or department routing—add `policy.approve` to any collection:

```yaml
collections:
  expenses:
    policy:
      approve:
        # Finance members can approve up to $5,000; higher requires a Finance Director
        allow: 'in_group(actor, "groups/finance") && (next.amount <= 5000 || in_group(actor, "groups/finance-directors"))'
        # Hard deny: no one can approve a proposal they originated (overrides even superuser break-glass)
        deny: "proposal.acting_person == actor.path"
```

> [!TIP]
> **`proposal.target_owner` vs. `record.owner`:** On a `create` proposal, `record` is `null` (the record doesn't exist yet); on a `delete` proposal, `next` is `null`. Prefer `in_group(actor, proposal.target_owner)` for tenant approval rules that cover creates, updates, and deletes uniformly. Similarly, `proposal.proposed_by` is the client/agent that submitted the proposal (`apps/...`), while `proposal.acting_person` is the human user it acted on behalf of (`users/...`, or `null` for headless agents).

### Personalized Reviewer Queues (`?can_decide=true`)

Build an in-app "Pending My Approval" inbox in a few lines of TypeScript:

```ts
// Returns only proposals the signed-in human is authorized to approve/reject
const queue = await hs.proposals.list({ status: "pending", canDecide: true });

// Approve (with optional inline field edits), request changes, or reject
await hs.proposals.approve(queue[0], { note: "Verified receipt" });
await hs.proposals.requestChanges(queue[0], "Split hardware and accessories into two items");
await hs.proposals.reject(queue[0], { reason: "Duplicate submission" });
```

---

## 4. Synchronized Review Surfaces

Every proposal can be reviewed with full before/after field diffs from four synchronized interfaces:

<!-- tabs:start -->
#### Admin Console (`#/inbox`)
Live pending counter, field-level before/after diffs, inline edit-before-approve, **Approve**, **Request changes**, **Reject**, and **Undo** after approval.

#### CLI (`homestead proposal`)
```sh
homestead proposal list --status pending
homestead proposal get pr_8a1b
homestead proposal approve pr_8a1b --note "Verified receipt"
homestead proposal request-changes pr_8a1b --note "Attach receipt PDF"
homestead proposal reject pr_8a1b --reason "Duplicate"
homestead proposal undo pr_8a1b
```

#### Slack Bot
Run the outbound Socket Mode bot in [`integrations/slack/`](../integrations/slack/README.md) (no public webhook URL needed) to post interactive Block Kit diff cards synced bi-directionally with the Console and CLI.

#### macOS Menu-Bar App
[`desktop-macos/`](../desktop-macos/README.md) delivers native macOS notifications with inline Approve / Reject actions.
<!-- tabs:end -->

---

## 5. Hard Security Invariants

1. **Agents can never self-approve:** Any request with `actor.is_agent == true` is unconditionally blocked (`403`) on `:approve`, `:reject`, `:requestChanges`, and `:undo`.
2. **No self-approval on shared records:** Users cannot approve proposals they directly submitted on shared/group records, and non-agent apps with `proposals:decide` can never approve their own proposals.
3. **Optimistic concurrency (`base_etag`):** If a record changed while a proposal waited in the queue, approval fails cleanly with `412 Precondition Failed` unless the human explicitly passes `force: true`.
4. **Automatic `recheck_on_approval`:** Mark any `before_*` hook with `recheck_on_approval: true` to re-run business invariants (like spending caps or inventory checks) right before the approved change commits.
5. **Runaway protection & expiration:** Pending proposals are capped at **50 per proposer** (`429`) and automatically expire after **14 days** (completing the linked Operation with HTTP `408`).

---

## Next Steps

<!-- cards:start -->
- [Guardrails, Kill Switch & Undo](guardrails.md) — Add live global circuit breakers, per-agent rate limits, and bulk rollback.
- [Hooks, Actions & Schedules](automation.md) — Trigger `after_proposal_create` / `after_proposal_decide` hooks and `recheck_on_approval`.
- [Recipes & Cookbook](recipes.md) — Copy-paste a React approval inbox UI powered by `canDecide: true`.
<!-- cards:end -->
