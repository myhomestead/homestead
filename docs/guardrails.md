# Guardrails, kill switch, and undo

When an agent loops, misbehaves on new data, or makes bad edits, you need runtime circuit breakers that act without restarting the server.

Homestead provides four live operator controls in **Agent Activity** (`#/activity`), the CLI, and REST:
1. A global agent kill switch (`agent_mode`)
2. Per-agent write and delete velocity limits
3. One-click Proposal undo and per-agent bulk rollback
4. A live Agent Activity feed with active MCP sessions

---

## Flip the global agent kill switch (`agent_mode`)

`agent_mode` changes how Homestead handles every request with `actor.is_agent == true` across `/mcp` and `/v1/*`. Human users and non-agent apps are not affected.

| Mode | Agent reads | Agent writes | Use when |
| --- | --- | --- | --- |
| `active` | Normal CEL policy | Normal CEL policy | Steady-state operation. |
| `propose_only` | Normal CEL policy | Every write stages a Proposal (`202`) | Rolling out a new prompt or model and reviewing every write. |
| `read_only` | Normal CEL policy | Blocked (`403 Forbidden`) | Investigating an incident while keeping read and search tools online. |
| `paused` | Blocked (`503`) | Blocked (`503`) | Stopping all agent reads, writes, and MCP calls immediately. |

<!-- tabs:start -->
#### CLI
```sh
# Check current mode
homestead guardrails get

# Route all agent writes to the Review Inbox
homestead guardrails set --mode propose_only

# Allow reads only (block all writes and proposals with 403)
homestead guardrails set --mode read_only

# Stop all agent reads, writes, and MCP calls (503)
homestead guardrails set --mode paused

# Resume normal operation
homestead guardrails set --mode active
```

#### REST API
```sh
curl -X PATCH http://localhost:8787/v1/homestead/agent-guardrails \
  -H "Authorization: Bearer $SUPERUSER_TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"agent_mode": "propose_only"}'
```
<!-- tabs:end -->

> [!NOTE]
> Only human superusers (`!actor.is_agent`) can view or change global guardrails and per-agent limits. Agents receive `403 Forbidden`.

---

## Set per-agent velocity limits

Cap how fast one agent app (`apps/{id}`) can write or delete before tripping a circuit breaker. Choose `on_limit: require_proposal` to route excess writes to **Review Inbox**, or `on_limit: deny` to reject them with `429 Too Many Requests`:

<!-- tabs:start -->
#### CLI
```sh
homestead guardrails limits expense-agent \
  --max-writes-per-hour 30 \
  --max-deletes-per-day 5 \
  --on-limit require_proposal
```

#### `homestead.yaml`
```yaml
agents:
  expense-agent:
    display_name: Expense Triage Agent
    scopes:
      - expenses:write
    write_limits:
      max_writes_per_hour: 30
      max_deletes_per_day: 5
      on_limit: require_proposal
```

#### REST API
```sh
curl -X PATCH http://localhost:8787/v1/apps/expense-agent/guardrails \
  -H "Authorization: Bearer $SUPERUSER_TOKEN" \
  -H "Content-Type: application/json" \
  -d '{
    "max_writes_per_hour": 30,
    "max_deletes_per_day": 5,
    "on_limit": "require_proposal"
  }'
```
<!-- tabs:end -->

---

## Undo approved proposals and bulk agent writes

Homestead stores append-only revisions and records which principal authored every write, so you can reverse mistakes without restoring a full backup.

### Undo an approved proposal

Reversing an approved Proposal restores prior field values on updates, undeletes deleted records, and deletes created records in one transaction:

<!-- tabs:start -->
#### CLI
```sh
homestead proposal undo pr_8a1b
```

#### TypeScript SDK
```ts
await hs.proposals.undo("proposals/pr_8a1b");
```

#### Admin Console
Open **Review Inbox** (`#/inbox`) or **Agent Activity** (`#/activity`), select the approved Proposal, and click **Undo**.
<!-- tabs:end -->

### Roll back all writes from one agent since a timestamp

If an autonomous agent made a series of bad edits before you froze writes, undo all of its changes since a UTC timestamp with one command:

```sh
homestead token undo expense-agent --since 2026-12-29T18:00:00Z
```

---

## Monitor live agent activity

Open **Agent Activity** (`#/activity`) in the Admin Console to inspect agent behavior in one view:

- **Global kill switch bar.** Switch between `active`, `propose_only`, `read_only`, and `paused`.
- **Active MCP sessions (`GET /v1/mcp/sessions`).** Inspect every open Streamable HTTP MCP connection, its principal, and its subscribed resources.
- **Recent agent writes and decisions.** Review commits, proposals, revisions, and rejections with one-click **Undo**.
- **Access and auth logs.** Query `GET /v1/access-log?days=7&principal=apps/expense-agent` for 90-day read and write counts, and `GET /v1/auth-events` for session and token events.

---

## Next steps

<!-- cards:start -->
- [Human-in-the-loop approvals](approvals.md): Configure which mutations require approval before they commit.
- [Backups and recovery](backups.md): Protect against catastrophic mistakes with encrypted deduplicated snapshots.
- [Troubleshooting and FAQ](troubleshooting.md): Diagnose `503`, `429`, and `403` responses from guardrails.
<!-- cards:end -->
