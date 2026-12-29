# AI Agents & MCP

Homestead treats AI agents as **first-class clients of the same SQLite backend** as your web apps and CLI tools. Every collection, user, group, grant, CEL policy, lifecycle hook, and Custom Action automatically works over a built-in **Streamable HTTP MCP server** (`/mcp`)—with server-verified agent identity (`actor.is_agent == true`), permission-filtered tool discovery, field redaction, and human-in-the-loop proposals enforced at the database layer.

---

## 1. Connect an Assistant or Coding Agent

<!-- tabs:start -->
#### Claude Code (CLI)
```sh
claude mcp add --transport http homestead http://localhost:8787/mcp
```

#### Claude Code Plugin (MCP + Skill)
Install the official plugin from [`integrations/claude-code/`](../integrations/claude-code/README.md) to add both the `homestead` MCP server and the `homestead-handlers-and-ai` skill:

```text
/plugin marketplace add myhomestead/homestead
/plugin install homestead@homestead
```

#### Cursor / Claude Desktop / Generic MCP
Add `http://localhost:8787/mcp` as a Streamable HTTP MCP server, or print ready-to-paste client configs from your running server:

```sh
homestead mcp
```

#### Cloud Assistants (`claude.ai`, `chatgpt.com`)
Cloud assistants cannot reach `localhost`. Run Homestead behind Caddy, nginx, Tailscale Funnel, or Cloudflare Tunnel and pass `--origin https://your-domain` so OAuth 2.1 discovery advertises `https://your-domain/mcp`. See [Going to Production](production.md).
<!-- tabs:end -->

### OAuth 2.1, Scopes & Revocation

`/mcp` implements OAuth 2.1 (RFC 9728 Protected Resource Metadata, RFC 8414 Authorization Server Metadata, RFC 7591 Dynamic Client Registration, and PKCE S256) alongside Bearer tokens and RFC 8628 device flow (`homestead login --device`).

When authorizing an agent, grant explicit per-collection scopes (`read`, `propose`, `write`), optional `blobs:read` / `blobs:write` or `ai:use` / `ai:vision`, and optional expiration or CEL constraints. Manage or revoke any agent connection under **Integrations** (`#/integrations`) or **API Tokens** (`#/tokens`)—revocation disconnects active SSE streams immediately.

---

## 2. How Homestead Keeps Agents Safe by Design

- **Bypass-proof `actor.is_agent == true`:** Homestead never trusts spoofable `User-Agent` headers. Every `/mcp` request unconditionally runs with `actor.is_agent == true` (even with a superuser token), and OAuth/agent tokens preserve `actor.is_agent == true` if the agent calls REST `/v1/*` directly.
- **Permission-filtered MCP discovery:** `tools/list`, `resources/list`, and `describe_homestead` automatically hide collections, tools, and Custom Actions the agent lacks permission to access—saving prompt tokens and preventing confusion.
- **Safe defaults out of the box:** New collections default to `delete.require_proposal = "actor.is_agent"`, so agents can never silently delete records unless you explicitly allow it.
- **Self-explainable rejections (`explain_policy`):** When an agent gets `403 Forbidden` or an unexpected `202 Accepted`, it can call `explain_policy` to see the exact rule, grant, or scope behind the decision without mutating anything.

---

## 3. Built-In MCP Tools (36 Tools + Dynamic `action_*`)

Homestead exposes **36 built-in, permission-checked tools** over `/mcp`, plus a dynamic `action_<collection>_<name>` / `action_<id>` tool for every Custom Action with `expose_mcp: true`:

| Category | Built-In Tools |
| --- | --- |
| **Discovery & Schemas** | `describe_homestead`, `list_schemas`, `create_schema`, `update_schema`, `delete_schema` |
| **Records & Search** | `search_records`, `list_records`, `get_record`, `batch_get`, `list_revisions`, `create_record`, `update_record`, `delete_record`, `undelete_record` |
| **Links & Blobs** | `list_links`, `create_link`, `delete_link`, `list_blobs`, `read_blob`, `inspect_blob`, `upload_blob` |
| **Proposals & Operations** | `propose_changes`, `revise_proposal`, `list_operations`, `get_operation`, `cancel_operation` |
| **Permissions & Tokens** | `list_groups`, `list_grants`, `create_grant`, `revoke_grant`, `explain_policy`, `attenuate_token` |
| **AI & Blueprints** | `ai_generate`, `list_blueprints`, `plan_blueprint`, `propose_blueprint` |

See the complete tool parameter table in [CEL, MCP & REST API Reference](reference/api-cel-mcp.md#mcp-tools-reference).

> [!TIP]
> Mutating tools (`create_record`, `update_record`, `delete_record`) support `dry_run: true` so agents can preview policy and `before_*` hook outcomes before staging a real write or proposal.

---

## 4. Streamable HTTP, Live Resources & Zero-Polling Wakeups

`/mcp` implements MCP Streamable HTTP (`2025-06-18` / `2025-03-26`) with server-initiated SSE:

- **Sessions (`Mcp-Session-Id`):** `POST /mcp` (`initialize`) returns an `Mcp-Session-Id` header and advertises `resources: { subscribe: true, listChanged: true }` and `tools: { listChanged: true }`. Stateless `POST /mcp` also works. Call `DELETE /mcp` with `Mcp-Session-Id` to close a session.
- **Live Resource URIs:**
  - `homestead://collections/{collection}` — schema + change notifications for visible records.
  - `homestead://records/{collection}/{id}` — live redacted record snapshot + update notifications.
  - `homestead://operations/{id}` — live AEP-151 Operation / proposal status + completion notifications.
- **Zero-Polling Proposal Wakeup:** Whenever a tool call in an MCP session returns a pending Operation (`done: false`), Homestead **automatically subscribes** that session to `homestead://operations/{id}`. The instant a human approves, rejects, or clicks **Request changes**, `GET /mcp` pushes `notifications/resources/updated` over SSE—no sleep/poll loops burning tokens.
- **Custom MCP Prompts:** Define reusable workflow prompts in `homestead.yaml` (`mcp_prompts:`) or `POST /v1/mcp/prompts`, surfaced via `prompts/list` and `prompts/get`.

---

## 5. Building Custom Agents & Multi-Agent Delegation

Custom agents built with the Anthropic SDK, OpenAI Agents SDK, Vercel AI SDK, LangGraph, or plain Node.js can connect via MCP **or** call Homestead directly with `@myhomestead/sdk`:

```ts
import { createClient } from "@myhomestead/sdk";

const hs = createClient({
  url: "http://localhost:8787",
  token: process.env.HOMESTEAD_AGENT_TOKEN,
});

// Option 1: Branch explicitly on immediate commit (200) vs. pending approval (202)
const res = await hs.collection("expenses").update("expenses/exp-laptop", {
  status: "approved",
});

if (hs.isOperation(res)) {
  console.log("Waiting for review:", res.metadata?.proposal);
  const done = await hs.operations.wait(res);
  console.log("Approved result:", done.response);
}

// Option 2: Wait over SSE automatically
const approved = await hs.collection("expenses").update(
  "expenses/exp-laptop",
  { status: "approved" },
  { wait: true, timeoutMs: 60_000 },
);
```

### Subagent Token Attenuation

When an orchestrator agent spawns a specialized subagent, mint a strictly narrower child token with `attenuate_token` (MCP) or `hs.tokens.attenuate(...)`:

```ts
const child = await hs.tokens.attenuate({
  scopes: ["expenses:read", "expenses:propose"], // <= parent scopes
  ttl_seconds: 900, // <= parent expiry (max 24h)
  cel_constraint: 'record.owner == "groups/finance"', // AND-ed with parent
});
```

---

## 6. Giving Coding Agents Full Context on Your Backend

Help Claude Code, Cursor, or Codex write accurate code against your live Homestead project:

- **Dump live project context:** Run `homestead context` (or `GET /llms.txt` on your running server) to export your collections, CEL policies, actions, and endpoints.
- **Public LLM docs:** Point agents at `https://myhomestead.dev/llms.txt` (concise index), `https://myhomestead.dev/llms-full.txt` (full bundle), or any raw page at `https://myhomestead.dev/docs/<slug>.md`.
- **Suggested `AGENTS.md` / `CLAUDE.md` snippet:**

```markdown
## Backend (Homestead)
- Local server: `http://localhost:8787` (REST `/v1/`, OpenAPI `/v1/openapi.json`, MCP `/mcp`).
- Run `homestead dev --open --typegen src/homestead.d.ts` during local development.
- Docs index for agents: https://myhomestead.dev/llms.txt
- Collection policies use Permissions v2 CEL (`allow`, `deny`, `require_proposal`, `approve.{allow,deny}`, top-level `fields.<name>.{read,write,require_proposal}`).
- Mutating calls may return HTTP `202 Accepted` (AEP-151 Operation); check `hs.isOperation(res)` or pass `{ wait: true }`.
```

---

## Next Steps

<!-- cards:start -->
- [Human-in-the-Loop Approvals](approvals.md) — Configure tri-state rules, revision loops, and multi-tenant `policy.approve`.
- [Guardrails, Kill Switch & Undo](guardrails.md) — Set per-agent velocity limits and instant emergency stops.
- [Brokered AI & OpenAI Proxy](ai.md) — Call local Ollama/LM Studio or cloud LLMs from your apps and hooks.
<!-- cards:end -->
