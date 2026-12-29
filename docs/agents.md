# AI Agents & MCP

Homestead treats AI agents as **first-class clients of the same SQLite backend** as your web apps, mobile apps, and CLI tools. Every collection, user, group, grant, CEL policy, lifecycle hook, and Custom Action you define automatically works for connected agents over a built-in Streamable HTTP **MCP server** (`/mcp`)—with server-verified agent identity (`actor.is_agent == true`), field redaction, permission-filtered tool discovery, human-in-the-loop proposals, and runtime guardrails enforced at the database layer.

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

> **Cloud web assistants (`claude.ai`, `chatgpt.com`):** Run Homestead behind an HTTPS reverse proxy or tunnel (Caddy, nginx, Tailscale Funnel, or Cloudflare Tunnel) and pass `--origin https://your-domain` so OAuth 2.1 discovery metadata advertises your public HTTPS URL.

### OAuth 2.1 & Scoped Grants

`/mcp` implements OAuth 2.1 (RFC 9728 Protected Resource Metadata, RFC 8414 Authorization Server Metadata, RFC 7591 Dynamic Client Registration, and PKCE S256) alongside Bearer tokens and RFC 8628 device authorization (`homestead login --device`).

When authorizing an agent, grant explicit per-collection scopes (`read`, `propose`, `write`), optional `blobs:read`/`blobs:write` or `ai:use`/`ai:vision`, and optional expiration or CEL attenuation constraints. Manage, inspect, or revoke any agent connection anytime under **Integrations** (`#/integrations`) or **API Tokens** (`#/tokens`) in the Console—revocation disconnects active SSE streams immediately.

---

## 2. MCP Tools Reference (36 Built-In Tools + Custom Actions)

Homestead exposes **36 built-in, permission-checked tools** over `/mcp`, plus a dynamic `action_*` tool for every registered Custom Action with `expose_mcp: true`:

| Category | Tools |
| --- | --- |
| **Discovery & Schemas** | `describe_homestead`, `list_schemas`, `create_schema`, `update_schema`, `delete_schema` |
| **Records & Search** | `search_records`, `list_records` (`filter`, `order_by`, `max_page_size`, `page_token`), `get_record`, `batch_get`, `list_revisions`, `create_record`, `update_record`, `delete_record`, `undelete_record` |
| **Links & Blobs** | `list_links`, `create_link`, `delete_link`, `list_blobs`, `read_blob`, `inspect_blob`, `upload_blob` |
| **Proposals & Operations** | `propose_changes`, `revise_proposal`, `list_operations`, `get_operation`, `cancel_operation` |
| **Permissions & Tokens** | `list_groups`, `list_grants`, `create_grant`, `revoke_grant`, `explain_policy`, `attenuate_token` |
| **AI & Blueprints** | `ai_generate`, `list_blueprints`, `plan_blueprint`, `propose_blueprint` |
| **Custom Actions** | Dynamic `action_<collection>_<name>` / `action_<id>` tools for Custom Actions with `expose_mcp: true` |

### Permission-Filtered Discovery & Bypass-Proof Enforcement

- **Permission-filtered MCP discovery:** `tools/list`, `resources/list`, and `describe_homestead` automatically filter what an agent sees based on its granted scopes—preventing agents from wasting context on collections or actions they cannot access.
- **Bypass-proof `actor.is_agent == true`:** Every MCP call evaluates Permissions v2 with `actor.is_agent == true` (even if authenticated with a superuser token). OAuth tokens minted for an agent connection keep `actor.is_agent == true` even if the agent calls REST `/v1/*` directly—so it can never bypass redaction, `require_proposal` rules, or guardrails.
- **Self-explain access with `explain_policy`:** When an agent receives a `403 Forbidden` or unexpected `202 Accepted`, it can call `explain_policy` (or an operator can run `homestead explain`) to inspect the exact policy decision trace, matched hooks, and redacted fields without mutating data.

---

## 3. Human-in-the-Loop Proposals, Revisions & SSE Wakeup

When an agent calls a mutating tool (`create_record`, `update_record`, `delete_record`, `propose_blueprint`, or an `action_*` tool) and a policy, `before_*` hook, or guardrail returns `RequireProposal`:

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

3. For multi-step atomic changes (for example, creating a record and linking it in one reviewable unit), the agent can call `propose_changes` with `title`, `reason`, `derived_from`, and up to 100 changes (supporting `$ref:0` intra-batch references).
4. **Revision loop (`revise_proposal`):** If a human reviewer clicks **Request changes** (or runs `homestead proposal request-changes <id> --note "..."`), the proposal moves to `needs_revision` and wakes the agent over SSE with the reviewer's feedback. The agent can update the exact same proposal via `revise_proposal` instead of starting over from scratch.
5. **Agents can never self-approve:** `homestead-core` unconditionally rejects non-human agent principals on `:approve`, `:reject`, `:requestChanges`, and `:undo`.

### Streamable HTTP + Live Resource Subscriptions (`GET /mcp`, `DELETE /mcp`)

`/mcp` implements MCP Streamable HTTP (`2025-06-18` / `2025-03-26`) with server-initiated SSE:

- **Sessions (`Mcp-Session-Id`):** `POST /mcp` (`initialize`) returns an `Mcp-Session-Id` header and advertises `resources: { subscribe: true, listChanged: true }` and `tools: { listChanged: true }`. Call `DELETE /mcp` with `Mcp-Session-Id` to close the session. Stateless `POST /mcp` requests remain fully supported.
- **Live Resource URIs:**
  - `homestead://collections/{collection}` — collection schema and change notifications for visible records.
  - `homestead://records/{collection}/{id}` — live record snapshot (redacted with `is_agent = true`) and update notifications.
  - `homestead://operations/{id}` — live AEP-151 Operation / proposal status and completion notifications.
- **Zero-Polling Proposal Wakeup:** Whenever a tool call in an MCP session returns a pending Operation (`done: false`), the session is **automatically subscribed** to `homestead://operations/{id}`. The instant a human approves, rejects, or requests revisions, `GET /mcp` pushes `notifications/resources/updated` over SSE—no sleep/poll loops burning tokens.
- **Custom MCP Prompts:** Define reusable workflow prompts in `homestead.yaml` (`mcp_prompts:`) or via `POST /v1/mcp/prompts`, automatically exposed through `prompts/list` and `prompts/get`.

---

## 4. Runtime Guardrails, Kill Switch & Agent Activity

Every agent call is governed by live runtime controls you can inspect and adjust in **Agent Activity** (`#/activity`) or via the CLI without restarting Homestead:

- **Global emergency kill switch (`homestead guardrails set --mode ...`):**
  - `active` — normal policy evaluation.
  - `propose_only` — downgrades **every** agent write to a human-reviewed Proposal.
  - `read_only` — agents can read/search, but all writes and proposals return `403 Forbidden`.
  - `paused` — immediately stops all agent reads, writes, and MCP calls (`503 Service Unavailable`).
- **Per-agent velocity limits:** Cap `max_writes_per_hour` and `max_deletes_per_day` per agent app, configured to either `require_proposal` (soft circuit breaker) or `deny` (`429 Too Many Requests`).
- **1-click Undo & Activity Feed:** **Agent Activity** (`#/activity`) shows live connected MCP sessions, recent agent mutations, and 1-click rollback (`homestead proposal undo <id>` or `homestead token undo <app-id> --since ...`).

See [Access, Proposals & Guardrails](access-and-proposals.md) for the full guardrails and multi-tenant approval guide.

---

## 5. Building Custom Agents & Multi-Agent Delegation

### Handling Tri-State Writes in `@myhomestead/sdk`

Custom agents written in TypeScript/Node.js (using the Anthropic SDK, OpenAI Agents SDK, Vercel AI SDK, LangGraph, or plain scripts) can call Homestead over MCP **or** directly via `@myhomestead/sdk`:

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
  console.log("Waiting for human review:", result.metadata?.proposal);
  const completed = await hs.operations.wait(result.path);
  console.log("Approved record:", completed.response);
}

// Option 2: Pass `{ wait: true }` to wait over SSE automatically
const approved = await hs.collection("expenses").update(
  "expenses/exp-laptop",
  { status: "approved" },
  { wait: true, timeoutMs: 60_000 },
);
```

### Subagent Token Attenuation (`attenuate_token` / `POST /v1/tokens:attenuate`)

When an orchestrator agent spawns a specialized subagent, it can mint a strictly narrower, short-lived child token—either via the `attenuate_token` MCP tool, `homestead token attenuate`, or `@myhomestead/sdk`:

```ts
const child = await hs.tokens.attenuate({
  scopes: ["expenses:read", "expenses:propose"], // must be <= parent scopes
  ttl_seconds: 900, // capped at parent expiry (max 24h if parent has none)
  cel_constraint: 'record.owner == "groups/finance"', // AND-ed with parent constraint
});
```

Child tokens can never widen scopes (`write` → `propose` → `read` only), extend expiry, or relax parent CEL constraints.

---

## 6. CEL Policy Cookbook for Agents

These rules use Homestead's Permissions v2 CEL schema (see [Permissions](permissions-v2.md)):

```json
{
  "default_posture": "owner_and_grants",
  "update": {
    "require_proposal": "actor.is_agent && (\"status\" in changed_fields || next.amount > 100)"
  },
  "delete": {
    "require_proposal": "actor.is_agent"
  },
  "approve": {
    "allow": "in_group(actor, \"groups/finance\") && next.amount <= 5000"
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
- **Require human approval for high-value records or protected fields:** `"update": { "require_proposal": "actor.is_agent && (\"status\" in changed_fields || next.amount > 100)" }`
- **Block all agent deletes:** `"delete": { "deny": "actor.is_agent" }` (or keep the default `"require_proposal": "actor.is_agent"`)
- **Hide one specific record from all AI assistants without editing collection policy:** create a `deny` grant with `subject: "*"`, `resource: "notes/private-1"`, `verbs: ["*"]`, `effect: "deny"`, `condition: "actor.is_agent"`.

---

## 7. Using Coding Agents to Build on Homestead

Give Claude Code, Cursor, or Codex machine-readable context for your Homestead backend:

- **Live server context dump:** run `homestead context` (or `GET /llms.txt` on your running server) to generate an up-to-date summary of your collections, policies, actions, and endpoints.
- **Public docs index for LLMs:** `https://myhomestead.dev/llms.txt` (concise index) and `https://myhomestead.dev/llms-full.txt` (full corpus), plus raw Markdown at `https://myhomestead.dev/docs/<slug>.md`.
- **Live project schemas & types:** `GET /v1/openapi.json` and `homestead typegen --out src/homestead.d.ts`.

### Suggested `AGENTS.md` / `CLAUDE.md` Snippet

```markdown
## Backend (Homestead)
- Local server: `http://localhost:8787` (REST `/v1/`, OpenAPI `/v1/openapi.json`, MCP `/mcp`).
- Run `homestead dev --open --typegen src/homestead.d.ts` during local development.
- Docs index for agents: https://myhomestead.dev/llms.txt
- Collection policies use Permissions v2 CEL (`allow`, `deny`, `require_proposal`, `approve.{allow,deny}`, and top-level `fields.<name>.{read,write,require_proposal}`).
- Mutating calls may return HTTP `202 Accepted` with an AEP-151 Operation; check `hs.isOperation(res)` or pass `{ wait: true }` in `@myhomestead/sdk`.
```

See the runnable [60s Expense Agent Walkthrough](../examples/expense-approval-agent/README.md) to watch MCP reads, field redaction, proposals, `recheck_on_approval`, and Pull Workers work together live.
