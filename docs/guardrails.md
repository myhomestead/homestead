# Guardrails, Kill Switch & Undo

Even with well-written CEL policies, operators need **live runtime circuit breakers** when an agent enters a loop, misbehaves on new data, or makes a mistake you want to roll back immediately.

Homestead provides four operator controls—all adjustable live with **zero server restart** via **Agent Activity** (`#/activity`), the CLI, or REST:

1. **Global Agent Kill Switch (`agent_mode`)**
2. **Per-Agent Velocity & Blast-Radius Limits**
3. **1-Click Proposal Undo & Per-Agent Bulk Rollback**
4. **Live Agent Activity Feed & Active MCP Sessions**

---

## 1. Global Agent Kill Switch (`agent_mode`)

Change how Homestead treats **every** AI agent (`actor.is_agent == true`) across both `/mcp` and REST `/v1/*` instantly, without affecting human users or non-agent web apps:

| Mode | Agent Reads | Agent Writes | Use When |
| --- | --- | --- | --- |
| `active` | Normal CEL policy | Normal CEL policy | Default steady-state operation. |
| `propose_only` | Normal CEL policy | **Every** write staged as a Proposal (`202`) | Deploying a new prompt/model and you want to review every mutation. |
| `read_only` | Normal CEL policy | Blocked (`403 Forbidden`) | Investigating an incident while keeping agent search/read tools online. |
| `paused` | Blocked (`503`) | Blocked (`503`) | Emergency full stop across all MCP and REST agent traffic. |

<!-- tabs:start -->
#### CLI
```sh
# Check current mode
homestead guardrails get

# Downgrade ALL agent writes to human-reviewed proposals
homestead guardrails set --mode propose_only

# Allow reads only (block all writes and proposals with 403)
homestead guardrails set --mode read_only

# Emergency stop: block all agent reads, writes, and MCP calls (503)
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
> Only human superusers (`!actor.is_agent`) can view or modify global guardrails and per-agent limits. Agents are unconditionally rejected (`403 Forbidden`).

---

## 2. Per-Agent Velocity & Blast-Radius Limits

Cap how fast any individual agent app (`apps/{id}`) can write or delete before tripping a circuit breaker. When a limit is reached, choose either a **soft trip** (`require_proposal`, routing excess writes to the Review Inbox) or a **hard trip** (`deny`, returning `429 Too Many Requests`):

<!-- tabs:start -->
#### CLI
```sh
homestead guardrails limits expense-agent \
  --max-writes-per-hour 30 \
  --max-deletes-per-day 5 \
  --on-limit require_proposal   # or "deny"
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

## 3. 1-Click Proposal Undo & Per-Agent Bulk Rollback

Because Homestead records append-only revisions and tracks which principal authored every write, you can reverse mistakes cleanly without restoring an entire database backup.

### Roll Back an Approved Proposal (1-Click Undo)

Approved proposals can be reversed atomically—restoring prior field values for updates, undeleting deleted records, and deleting records created by the proposal:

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
Open **Review Inbox** (`#/inbox`) or **Agent Activity** (`#/activity`), select the approved proposal, and click **Undo**.
<!-- tabs:end -->

### Bulk-Undo Everything an Agent Touched Since a Timestamp

If an autonomous agent made a series of bad edits before you paused it, roll back all of that agent's writes since a given UTC timestamp in one command:

```sh
homestead token undo expense-agent --since 2026-12-29T18:00:00Z
```

---

## 4. Monitoring Live Agent Activity

Open **Agent Activity** (`#/activity`) in the Admin Console for a single-pane operational view of your agents:

- **Global kill switch bar:** Flip between `active`, `propose_only`, `read_only`, and `paused` in one click.
- **Live MCP sessions (`GET /v1/mcp/sessions`):** See every active Streamable HTTP MCP connection, its principal, and its subscribed resources.
- **Recent agent mutations & decisions:** Inspect every commit, proposal, revision, and rejection alongside 1-click **Undo**.
- **Access & Auth logs:** Query `GET /v1/access-log?days=7&principal=apps/expense-agent` for daily read/write summaries (90-day retention) and `GET /v1/auth-events` for token/session events.

---

## Next Steps

<!-- cards:start -->
- [Human-in-the-Loop Approvals](approvals.md) — Fine-tune which mutations require approval before they commit.
- [Backups & Recovery](backups.md) — Protect against catastrophic mistakes with encrypted deduplicated snapshots.
- [Troubleshooting & FAQ](troubleshooting.md) — Diagnose `503`, `429`, and `403` responses from guardrails.
<!-- cards:end -->
