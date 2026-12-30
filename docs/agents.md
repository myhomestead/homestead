# AI agents and MCP

AI agents connect to the same SQLite database as your web apps and CLI tools through Homestead's built-in Streamable HTTP MCP server at `/mcp`. Every collection, user, group, grant, CEL policy, hook, and Custom Action applies to connected agents. Homestead enforces `actor.is_agent == true`, permission-filtered tool discovery, field redaction, and human-in-the-loop proposals at the database layer.

---

## Connect an assistant or coding agent

<!-- tabs:start -->
#### Claude Code CLI
```sh
claude mcp add --transport http homestead http://localhost:8787/mcp
```

#### Claude Code plugin
Install the plugin from [`integrations/claude-code/`](../integrations/claude-code/README.md) to add the `homestead` MCP server and four companion coding skills (`homestead-blueprints`, `homestead-permissions`, `homestead-auth-and-invites`, and `homestead-handlers-and-ai`):

```text
/plugin marketplace add myhomestead/homestead
/plugin install homestead@homestead
```

#### Cursor, Claude Desktop, or other MCP clients
Add `http://localhost:8787/mcp` as a Streamable HTTP MCP server, or print client configs from your running server:

```sh
homestead mcp
```

#### Cloud assistants (`claude.ai` or `chatgpt.com`)
Cloud assistants cannot reach `localhost`. Run Homestead behind Caddy, nginx, Tailscale Funnel, or Cloudflare Tunnel and pass `--origin https://your-domain` so OAuth 2.1 discovery advertises `https://your-domain/mcp`. See [Going to production](production.md).
<!-- tabs:end -->

### OAuth 2.1, scopes, and revocation

`/mcp` implements OAuth 2.1 (RFC 9728 Protected Resource Metadata, RFC 8414 Authorization Server Metadata, RFC 7591 Dynamic Client Registration, and PKCE S256). It also accepts Bearer tokens and RFC 8628 device tokens (`homestead login --device`).

When you authorize an agent, grant explicit per-collection scopes (`read`, `propose`, or `write`), optional `blobs:read`, `blobs:write`, `ai:use`, or `ai:vision`, and optional expiry or CEL constraints. Inspect or revoke any agent connection in **Integrations** (`#/integrations`) or **API Tokens** (`#/tokens`). Revocation disconnects active SSE streams immediately.

---

## How Homestead isolates agent access

- **Server-verified `actor.is_agent == true`.** Homestead ignores spoofable `User-Agent` headers. Every `/mcp` request sets `actor.is_agent` to `true`, even with a superuser token. Agent OAuth tokens keep `actor.is_agent == true` on REST `/v1/*` as well.
- **Permission-filtered MCP discovery.** `tools/list`, `resources/list`, and `describe_homestead` omit collections, tools, and Custom Actions that the caller cannot access.
- **Proposal-gated deletes by default.** New collections start with `delete.require_proposal = "actor.is_agent"`, so agents cannot delete records without approval unless you change the rule.
- **Self-service policy explanations (`explain_policy`).** When an agent receives `403 Forbidden` or an unexpected `202 Accepted`, it can call `explain_policy` to read the exact rule, grant, or scope trace without changing data.

---

## Built-in MCP tools (36 tools plus dynamic `action_*`)

`/mcp` exposes 36 built-in permission-checked tools, plus one dynamic `action_<collection>_<name>` or `action_<id>` tool for every Custom Action with `expose_mcp: true`:

| Category | Built-in tools |
| --- | --- |
| Discovery and schemas | `describe_homestead`, `list_schemas`, `create_schema`, `update_schema`, `delete_schema` |
| Records and search | `search_records`, `list_records`, `get_record`, `batch_get`, `list_revisions`, `create_record`, `update_record`, `delete_record`, `undelete_record` |
| Links and blobs | `list_links`, `create_link`, `delete_link`, `list_blobs`, `read_blob`, `inspect_blob`, `upload_blob` |
| Proposals and operations | `propose_changes`, `revise_proposal`, `list_operations`, `get_operation`, `cancel_operation` |
| Permissions and tokens | `list_groups`, `list_grants`, `create_grant`, `revoke_grant`, `explain_policy`, `attenuate_token` |
| AI and Blueprints | `ai_generate`, `list_blueprints`, `plan_blueprint`, `propose_blueprint` |

See the full parameter table in [CEL, MCP, and REST API reference](reference/api-cel-mcp.md#mcp-tools-reference).

> [!TIP]
> Pass `dry_run: true` to `create_record`, `update_record`, or `delete_record` to preview policy and `before_*` hook outcomes before writing or staging a Proposal.

---

## Streamable HTTP, live resources, and SSE wakeups

`/mcp` implements MCP Streamable HTTP (`2025-06-18` and `2025-03-26`) with server-initiated SSE:

- **Sessions (`Mcp-Session-Id`).** `POST /mcp` (`initialize`) returns an `Mcp-Session-Id` header and advertises `resources: { subscribe: true, listChanged: true }` and `tools: { listChanged: true }`. Stateless `POST /mcp` calls also work. Send `DELETE /mcp` with `Mcp-Session-Id` to close a session.
- **Live resource URIs.** Subscribe to `homestead://collections/{collection}` for schema and record updates, `homestead://records/{collection}/{id}` for redacted record updates, or `homestead://operations/{id}` for AEP-151 Operation updates.
- **Automatic proposal wakeups.** When a tool call in an MCP session returns a pending Operation (`done: false`), Homestead subscribes that session to `homestead://operations/{id}`. When a human approves, rejects, or requests changes, `GET /mcp` sends `notifications/resources/updated` over SSE so the agent does not poll in a loop.
- **Custom MCP prompts.** Declare reusable prompts in `homestead.yaml` (`mcp_prompts:`) or with `POST /v1/mcp/prompts`. Homestead exposes them through `prompts/list` and `prompts/get`.

---

## Build custom agents and delegate to subagents

Custom agents written with the Anthropic SDK, OpenAI Agents SDK, Vercel AI SDK, LangGraph, or plain Node.js can connect through `/mcp` or `@myhomestead/sdk`:

```ts
import { createClient } from "@myhomestead/sdk";

const hs = createClient({
  url: "http://localhost:8787",
  token: process.env.HOMESTEAD_AGENT_TOKEN,
});

// Option 1: branch on immediate commit (200) or pending approval (202)
const res = await hs.collection("expenses").update("expenses/exp-laptop", {
  status: "approved",
});

if (hs.isOperation(res)) {
  console.log("Waiting for review:", res.metadata?.proposal);
  const done = await hs.operations.wait(res);
  console.log("Approved record:", done.response);
}

// Option 2: wait for completion over SSE automatically
const approved = await hs.collection("expenses").update(
  "expenses/exp-laptop",
  { status: "approved" },
  { wait: true, timeoutMs: 60_000 },
);
```

### Attenuate tokens for subagents

When an orchestrator agent spawns a subagent, mint a narrower, short-lived child token with `attenuate_token` (MCP) or `hs.tokens.attenuate(...)`:

```ts
const child = await hs.tokens.attenuate({
  scopes: ["expenses:propose"], // narrower than or equal to parent scopes
  ttl_seconds: 900, // capped at parent expiry (max 24h)
  cel_constraint: 'record.owner == "groups/finance"', // combined with parent via AND
});
```

---

## Give coding agents project context

Help Claude Code, Cursor, or Codex generate accurate code for your backend:

- Run `homestead context` (or fetch `GET /llms.txt` from your running server) to print your collections, CEL policies, actions, and endpoints.
- Point agents at `https://myhomestead.dev/llms.txt` (concise index), `https://myhomestead.dev/llms-full.txt` (full bundle), or any raw page at `https://myhomestead.dev/docs/<slug>.md`.
- Add this snippet to your project's `AGENTS.md` or `CLAUDE.md`:

```markdown
## Backend (Homestead)
- Local server: `http://localhost:8787` (REST `/v1/`, OpenAPI `/v1/openapi.json`, MCP `/mcp`).
- Run `homestead dev --open --typegen src/homestead.d.ts` during local development.
- Docs index for agents: https://myhomestead.dev/llms.txt
- Collection policies use Permissions v2 CEL (`allow`, `deny`, `require_proposal`, `approve.{allow,deny}`, top-level `fields.<name>.{read,write,require_proposal}`).
- Mutating calls may return HTTP `202 Accepted` (AEP-151 Operation). Check `hs.isOperation(res)` or pass `{ wait: true }`.
```

---

## Next steps

<!-- cards:start -->
- [Human-in-the-loop approvals](approvals.md): Configure tri-state rules, revision loops, and multi-tenant `policy.approve`.
- [Guardrails, kill switch, and undo](guardrails.md): Set per-agent velocity limits and instant emergency stops.
- [Brokered AI and OpenAI proxy](ai.md): Call local Ollama, LM Studio, or cloud LLMs from your apps and hooks.
<!-- cards:end -->
