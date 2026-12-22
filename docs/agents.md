# AI Agents & MCP

Homestead treats AI agents as **first-class clients of the same SQLite backend** as your web apps, mobile apps, and CLI tools. Every collection, user, group, grant, CEL policy, lifecycle hook, and Custom Action you define for your app automatically works for connected agents over a built-in Streamable HTTP **MCP server** (`/mcp`)—with server-verified agent identity (`actor.is_agent == true`), field redaction, and human-in-the-loop proposals enforced at the database layer.

---

## 1. Connect an Assistant or Coding Agent

### Claude Code (Streamable HTTP MCP)

```sh
claude mcp add --transport http homestead http://localhost:8787/mcp
```

### Claude Code Plugin (MCP + Skill)

Install the official plugin from [`integrations/claude-code/`](../integrations/claude-code/README.md) to add both the `homestead` MCP server and the `homestead-handlers-and-ai` skill (covering Pull Workers, lifecycle hooks, custom actions, and brokered `hs.ai`):

```text
/plugin marketplace add myhomestead/homestead
/plugin install homestead@homestead
```

### Claude Desktop, Cursor, ChatGPT, and Gemini

Add `{homestead_url}/mcp` (for example `http://localhost:8787/mcp`) as a Streamable HTTP MCP server, or run `homestead mcp` to print ready-to-paste client configuration.

> **Cloud web assistants (`claude.ai`, `chatgpt.com`):** Run Homestead behind a reverse proxy or tunnel (Caddy, nginx, Tailscale Funnel, Cloudflare Tunnel) and start it with `--origin https://your-domain` so OAuth 2.1 discovery metadata advertises your public HTTPS URL.

### OAuth 2.1 & Scoped Grants

`/mcp` implements OAuth 2.1 (RFC 9728 Protected Resource Metadata, RFC 8414 Authorization Server Metadata, RFC 7591 Dynamic Client Registration, and PKCE S256) as well as Bearer tokens and RFC 8628 device flow (`homestead login --device`).

When authorizing an agent, grant explicit per-collection scopes (`read`, `propose`, `write`), optional `blobs:read`/`blobs:write`, and optional expiration or CEL attenuation constraints. Manage or revoke any agent connection anytime under **AI & MCP** or **Tokens** in the Console—revocation disconnects active SSE streams immediately.

---

## 2. MCP Tools Reference

Homestead exposes 22 built-in, permission-checked tools over `/mcp`, plus a dynamic `action_*` tool for every registered Custom Action with `expose_mcp: true`:

| Category | Tools |
| --- | --- |
| **Discovery & Schemas** | `describe_homestead`, `list_schemas`, `create_schema`, `update_schema`, `delete_schema` |
| **Data, Links & Blobs** | `search_records`, `list_records` (`filter`, `order_by`, `max_page_size`, `page_token`), `get_record`, `create_record`, `update_record`, `delete_record`, `list_links`, `read_blob` |
| **Permissions & Explain** | `list_groups`, `list_grants`, `create_grant`, `revoke_grant`, `explain_policy` |
| **Proposals & Operations** | `propose_changes`, `list_operations`, `get_operation`, `cancel_operation` |
| **Custom Actions** | Dynamic `action_<collection>_<name>` / `action_<id>` tools for Custom Actions with `expose_mcp: true` |

### Bypass-Proof Authorization Across MCP and REST

Every MCP tool evaluates Permissions v2 with `actor.is_agent == true` (including superuser tokens over `/mcp`), enforcing identical row visibility, field-level read redaction, `?filter=` side-channel guards, blob grants/denies, link checks, and `require_proposal` rules as REST and SSE streams. OAuth tokens minted for an agent connection also keep `actor.is_agent == true` if the agent calls `/v1/*` directly, preventing policy bypasses.

### Debugging Agent Access with `explain_policy`

When an agent gets a `403 Forbidden` or unexpected `202 Accepted`, it (or an operator) can call `explain_policy` (or `POST /v1/policies:explain`) to inspect the exact decision trace, matched hooks, and redacted fields without mutating data.

---

## 3. Human-in-the-Loop Proposals & Zero-Polling SSE Wakeup

When an agent calls a mutating tool (`create_record`, `update_record`, `delete_record`, or an `action_*` tool) and a Permissions v2 policy or `before_*` hook returns `RequireProposal`:

1. Homestead stages a `proposals/{id}` containing the exact diff (and `base_etag` for optimistic concurrency).
2. The tool returns a pending **AEP-151 Operation** (`done: false`):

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

3. For multi-step atomic changes (e.g., creating a record and linking it in one reviewable unit), an agent can call `propose_changes` with `title`, `reason`, `derived_from`, and up to 100 changes (supporting `$ref:0` intra-batch references).
4. **Agents can never approve or reject their own proposals**—`crates/core` unconditionally rejects non-human principals on `:approve` and `:reject`.

### Streamable HTTP + Live Resource Subscriptions (`GET /mcp`, `DELETE /mcp`)

`/mcp` implements MCP Streamable HTTP (`2025-06-18` / `2025-03-26`) with server-initiated Server-Sent Events:

- **Sessions (`Mcp-Session-Id`):** `POST /mcp` (`initialize`) returns an `Mcp-Session-Id` header and advertises `resources: { subscribe: true, listChanged: true }` and `tools: { listChanged: true }`. Call `DELETE /mcp` with `Mcp-Session-Id` to close the session. Stateless `POST /mcp` calls without `Mcp-Session-Id` remain fully supported.
- **Live Resource URIs (`resources/templates/list`, `resources/read`, `resources/subscribe`, `resources/unsubscribe`):**
  - `homestead://collections/{collection}` — collection schema and change notifications for visible records.
  - `homestead://records/{collection}/{id}` — live record snapshot (Permissions v2 redacted with `is_agent = true`) and update notifications.
  - `homestead://operations/{id}` — live AEP-151 Operation / proposal status and completion notifications.
- **Zero-Polling Proposal Wakeup:** Whenever a tool call inside an MCP session returns a pending AEP-151 Operation (`done: false`), the session is **automatically subscribed** to `homestead://operations/{id}`. The instant a human approves or rejects the proposal in the Console (or via API), `GET /mcp` pushes `notifications/resources/updated` over SSE—no sleep/poll loops burning context tokens.
- **Resumption & Live Schema Updates:** `GET /mcp` supports `Last-Event-ID` cursor resumption, emits `notifications/resources/list_changed` when collections change and `notifications/tools/list_changed` when Custom Actions change, enforces Permissions v2 (`is_agent = true`) on every event, and closes immediately if the token is revoked.

---

## 4. Building Custom Agents & Multi-Agent Delegation

### Handling Tri-State Writes in `@myhomestead/sdk`

Custom agents written in TypeScript/Node.js (using the Anthropic SDK, OpenAI Agents SDK, Vercel AI SDK, LangGraph, or plain scripts) can call Homestead via MCP **or** directly through `@myhomestead/sdk`:

```ts
import { createClient } from "@myhomestead/sdk";

const hs = createClient({
  url: "http://localhost:8787",
  token: process.env.HOMESTEAD_AGENT_TOKEN,
});

// Option 1: Inspect whether a write committed immediately (200) or paused for approval (202)
const result = await hs.collection("expenses").update("expenses/exp-laptop", {
  status: "approved",
});

if (hs.isOperation(result)) {
  console.log("Waiting for human review:", result.metadata.proposal);
  const completed = await hs.operations.wait(result.path);
  console.log("Approved record:", completed.response);
}

// Option 2: Or pass `{ wait: true }` to wait over SSE automatically
const approved = await hs.collection("expenses").update(
  "expenses/exp-laptop",
  { status: "approved" },
  { wait: true, timeoutMs: 60_000 },
);
```

### Subagent Token Attenuation (`POST /v1/tokens:attenuate`)

When an orchestrator agent spawns a specialized subagent, it can mint a strictly narrower, short-lived child token—without needing superuser privileges:

```ts
const child = await hs.tokens.attenuate({
  scopes: ["expenses:read", "expenses:propose"], // must be <= parent scopes
  ttl_seconds: 900, // capped at parent expiry (max 24h if parent has none)
  cel_constraint: 'record.owner == "groups/finance"', // AND-ed with parent constraint
});
```

Child tokens can never widen scopes (`write` → `propose` → `read` only), extend expiry, or relax parent CEL constraints.

---

## 5. CEL Policy Cookbook for Agents

These rules use Homestead's verified Permissions v2 CEL schema (see [Permissions v2](permissions-v2.md) and [`examples/expense-approval-agent/setup.mjs`](../examples/expense-approval-agent/setup.mjs)):

```json
{
  "default_posture": "owner_and_grants",
  "update": {
    "require_proposal": "actor.is_agent && (\"status\" in changed_fields || next.amount > 100)"
  },
  "delete": {
    "require_proposal": "actor.is_agent"
  },
  "fields": {
    "internal_audit_note": {
      "read": "!actor.is_agent",
      "write": "!actor.is_agent"
    }
  }
}
```

Common patterns:
- **Hide sensitive fields from agents (across REST, MCP, SSE, `?filter=`, and FTS5 search):** `"fields": { "ssn": { "read": "!actor.is_agent", "write": "!actor.is_agent" } }`
- **Require human approval when an agent touches high-value records or protected fields:** `"update": { "require_proposal": "actor.is_agent && (\"status\" in changed_fields || next.amount > 100)" }`
- **Allow routine agent updates but block all agent deletes:** `"delete": { "deny": "actor.is_agent" }` (or `"require_proposal": "actor.is_agent"`, which is Homestead's safe default on new collections)
- **Hide a specific record from all AI assistants without changing collection policy:** create a `deny` grant with `subject: "*"`, `resource: "notes/private-1"`, `verbs: ["*"]`, `effect: "deny"`, `condition: "actor.is_agent"`.

---

## 6. Using Coding Agents to Build on Homestead

Whether you are building a traditional web/mobile app or an agentic workflow on Homestead, give your coding agent (Claude Code, Cursor, Codex) machine-readable context:

- **Live docs index for LLMs:** `https://myhomestead.dev/llms.txt` (concise index) and `https://myhomestead.dev/llms-full.txt` (full corpus).
- **Raw Markdown docs:** append `.md` to any docs slug (e.g., `https://myhomestead.dev/docs/agents.md`, `https://myhomestead.dev/docs/permissions-v2.md`).
- **Live project schemas & types:** point your agent at `GET /v1/openapi.json` on your running server or generate types with `homestead typegen --out src/homestead.d.ts`.

### Suggested `AGENTS.md` / `CLAUDE.md` Snippet

```markdown
## Backend (Homestead)
- Local server: `http://localhost:8787` (REST `/v1/`, OpenAPI `/v1/openapi.json`, MCP `/mcp`).
- Docs index for agents: https://myhomestead.dev/llms.txt
- Run `homestead typegen --out src/homestead.d.ts` after schema changes.
- Collection policies use Permissions v2 CEL (`allow`, `deny`, `require_proposal`, and top-level `fields.<name>.{read,write,require_proposal}`).
- Mutating calls may return HTTP `202 Accepted` with an AEP-151 Operation; check `hs.isOperation(res)` or pass `{ wait: true }` in `@myhomestead/sdk`.
```

See the runnable end-to-end [Expense Approval Agent walkthrough](../examples/expense-approval-agent/README.md) to watch MCP reads, field redaction, proposals, `recheck_on_approval`, and Pull Workers run together in 60 seconds.
