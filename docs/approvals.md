# Human-in-the-loop approvals

Homestead builds a tri-state authorization engine into the database layer so routine agent edits commit while risky edits wait for a human:

| Decision | HTTP status | Behavior |
| --- | --- | --- |
| `Allow` | `200 OK` | The write commits to SQLite immediately and returns the record. |
| `RequireProposal` | `202 Accepted` | Homestead stages a `proposals/{id}` linked to an AEP-151 `operations/{id}` (`done: false`) until a human approves, requests changes, or rejects it. |
| `Deny` | `403 Forbidden` | Homestead rejects the request with RFC 9457 Problem Details. |

Token scopes, collection CEL rules, field rules, `before_*` hooks, and runtime guardrails combine under one rule: the strictest decision wins (`Deny` overrides `RequireProposal`, which overrides `Allow`).

---

## Trigger human review

You can trigger approval in three ways:

1. **Grant a `:propose` scope (`<collection>:propose`).** Every write made with that token stages a Proposal even when collection policy would otherwise allow it.
2. **Add a `require_proposal` CEL rule on a collection or field.** Routine edits commit immediately while gated fields or thresholds pause for review:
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
3. **Escalate from a `before_*` hook.** Set `can_require_proposal: true` on the hook so a Pull Worker, HTTP webhook, or AI handler can inspect external state (such as a monthly budget) and return `{ "decision": "require_proposal", "reason": "Over monthly budget" }`.

---

## Proposal lifecycle and revision loop

Reviewers do not have to choose only between approve and reject. Homestead supports an in-place revision loop before anything commits:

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
      ▼ (optional one-click rollback)
    :undo
```

### Multi-step atomic proposals

Bundle 1 to 100 changes (record creates, updates, deletes, links, schema edits, or blob deletes) into one reviewable Proposal with `POST /v1/proposals`, `hs.proposals.create(...)`, or MCP `propose_changes`. Use `$ref:0` to link records created earlier in the same batch. When approved, the entire batch commits in one SQLite transaction.

### Request changes and revise (`needs_revision`)

1. A reviewer clicks **Request changes** in **Review Inbox** (`#/inbox`), runs `homestead proposal request-changes <id> --note "..."`, or calls `hs.proposals.requestChanges(id, "Attach the receipt blob.")`.
2. Homestead moves the Proposal to `needs_revision` and pushes an SSE notification with the reviewer's note to the waiting MCP session or SDK client. The linked Operation stays `done: false`.
3. The agent calls `revise_proposal` over MCP (or `hs.proposals.revise(id, { changes, note })`) with updated changes. Status returns to `pending` with the comment and revision history preserved.

---

## Multi-tenant approvals (`policy.approve` and group managers)

Default approval rights follow tenant boundaries:

- **Private user records (`owner == "users/sam"`).** Only `users/sam` can approve.
- **Group-owned records (`owner == "groups/finance"`).** Superusers, group managers (`role: "manager"` in `groups/finance`), and non-agent apps with `proposals:decide` can approve.
- **Schema, Blueprint, blob, or global action proposals.** Superusers and non-agent apps with `proposals:decide` can approve.

For custom approval ceilings, peer review, or department routing, add `policy.approve` to a collection:

```yaml
collections:
  expenses:
    policy:
      approve:
        # Finance members can approve up to $5,000. Higher amounts need Finance Directors.
        allow: 'in_group(actor, "groups/finance") && (next.amount <= 5000 || in_group(actor, "groups/finance-directors"))'
        # Hard deny blocks self-approval and overrides even superuser break-glass.
        deny: "proposal.acting_person == actor.path"
```

> [!TIP]
> On a `create` proposal, `record` is `null` because the record does not exist yet. On a `delete` proposal, `next` is `null`. Use `in_group(actor, proposal.target_owner)` for tenant approval rules that cover creates, updates, and deletes uniformly. `proposal.proposed_by` is the client or agent that submitted the proposal (`apps/...`), while `proposal.acting_person` is the human user it acted for (`users/...`, or `null` for headless agents).

### Build a reviewer queue (`?can_decide=true`)

Pass `canDecide: true` to show each signed-in human only the proposals they can decide:

```ts
const queue = await hs.proposals.list({ status: "pending", canDecide: true });

await hs.proposals.approve(queue[0], { note: "Verified receipt" });
await hs.proposals.requestChanges(queue[0], "Split hardware and accessories into two items");
await hs.proposals.reject(queue[0], { reason: "Duplicate submission" });
```

---

## Where humans review proposals

Every review client stays synchronized with the same SQLite queue:

<!-- tabs:start -->
#### Admin Console (`#/inbox`)
Shows a live pending badge, field-level before and after diffs, inline edit-before-approve, **Approve**, **Request changes**, **Reject**, and **Undo** after approval.

#### CLI (`homestead proposal`)
```sh
homestead proposal list --status pending
homestead proposal get pr_8a1b
homestead proposal approve pr_8a1b --note "Verified receipt"
homestead proposal request-changes pr_8a1b --note "Attach receipt PDF"
homestead proposal reject pr_8a1b --reason "Duplicate"
homestead proposal undo pr_8a1b
```

#### Slack bot
Run the outbound Socket Mode bot in [`integrations/slack/`](../integrations/slack/README.md) with no public webhook URL. It posts interactive Block Kit diff cards synced with the Admin Console and CLI.

#### macOS menu-bar app
[`desktop-macos/`](../desktop-macos/README.md) shows native macOS notifications with inline Approve and Reject actions.
<!-- tabs:end -->

---

## Hard security invariants

1. **Agents cannot decide or undo proposals.** Any request with `actor.is_agent == true` receives `403 Forbidden` on `:approve`, `:reject`, `:requestChanges`, and `:undo`.
2. **No self-approval on shared records.** Users cannot approve proposals they submitted directly on shared or group records. Non-agent apps with `proposals:decide` cannot approve their own proposals.
3. **Optimistic concurrency (`base_etag`).** If a record changed while a Proposal waited in the queue, approval fails with `412 Precondition Failed` unless the reviewer passes `force: true`.
4. **Approval rechecks (`recheck_on_approval`).** Any `before_*` hook with `recheck_on_approval: true` runs again right before an approved change commits.
5. **Caps and expiration.** Pending proposals are capped at 50 per proposer (`429 Too Many Requests`) and expire after 14 days (completing the linked Operation with HTTP `408`).

---

## Next steps

<!-- cards:start -->
- [Guardrails, kill switch, and undo](guardrails.md): Add global circuit breakers, per-agent rate limits, and bulk rollback.
- [Hooks, actions, and schedules](automation.md): Run `after_proposal_create`, `after_proposal_decide`, and `recheck_on_approval` hooks.
- [Recipes and cookbook](recipes.md): Copy a React approval queue component powered by `canDecide: true`.
<!-- cards:end -->
