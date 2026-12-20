# AI Agents & MCP

Homestead exposes a Streamable HTTP **MCP server** (`/mcp`) protected by OAuth 2.1 (RFC 9728 / RFC 8414 / RFC 7591 / PKCE S256) and Bearer tokens. Every MCP connection is automatically classified as an agent (`actor.is_agent == true`) by the Permissions v2 policy engine, so human-in-the-loop proposal rules, field redaction, and deny grants apply seamlessly.

## Connect an Assistant

**Claude Code / CLI MCP clients:**

```sh
claude mcp add --transport http homestead http://localhost:8787/mcp
```

**Claude Desktop / Cursor / ChatGPT / Gemini:**
Add `{homestead_url}/mcp` as a Streamable HTTP MCP server. *(Cloud web assistants like `claude.ai` and `chatgpt.com` need a public HTTPS address — run Homestead behind a reverse proxy or tunnel and start it with `--origin https://your-domain`.)*

When authorizing an OAuth connection, you grant explicit per-collection scopes (`read`, `propose`, `write`), optional `blobs:read`/`blobs:write`, and optional TTL or CEL attenuation constraints. Grants can be edited or revoked anytime under **AI & MCP** or **Tokens** in the Data UI.

## MCP Tools

Homestead exposes focused, permission-checked tools over `/mcp`, plus every registered Custom Action with `expose_mcp: true`:

| Category | Tools |
| --- | --- |
| **Discovery & Schemas** | `describe_homestead`, `list_schemas`, `create_schema`, `update_schema`, `delete_schema` |
| **Data & Search** | `search_records`, `list_records` (supports `filter`, `order_by`, `max_page_size`, `page_token`), `get_record`, `create_record`, `update_record`, `delete_record`, `list_links`, `read_blob` |
| **Permissions & Explain** | `list_groups`, `list_grants`, `create_grant`, `revoke_grant`, `explain_policy` |
| **Proposals & Operations** | `propose_changes`, `list_operations`, `get_operation`, `cancel_operation` |
| **Custom Actions** | Dynamic `action_*` tools for every registered Custom Action with `expose_mcp: true` |

> **Consistent Authorization:** Every MCP tool evaluates Permissions v2 with `actor.is_agent == true` (including superuser tokens over `/mcp`), enforcing identical row visibility, field-level read redaction, `?filter=` side-channel guards, blob grants/denies, link endpoint checks, and `require_proposal` rules as agent REST and SSE streams. See [`examples/expense-approval-agent/`](../examples/expense-approval-agent/README.md) for a runnable end-to-end example.

## Human-in-the-Loop Proposals & AEP-151 Operations

When an agent calls a mutating tool (`create_record`, `update_record`, `delete_record`, or an `action_*` tool) and a Permissions v2 policy or `before_*` hook returns `RequireProposal`, Homestead stages a `proposals/{id}` and returns a pending AEP-151 Operation (`done: false`). Agents can never approve their own proposals — a human approves or rejects them in the Data UI (**Proposals**) or via API.

## Real-Time Push & MCP Resources (`GET /mcp`, `DELETE /mcp`)

`/mcp` implements MCP Streamable HTTP (`2025-06-18` / `2025-03-26`) with server-initiated Server-Sent Events:

- **Sessions (`Mcp-Session-Id`):** `POST /mcp` (`initialize`) returns an `Mcp-Session-Id` header and advertises `resources: { subscribe: true, listChanged: true }` and `tools: { listChanged: true }`. Call `DELETE /mcp` with `Mcp-Session-Id` to terminate the session and close its SSE stream. Stateless `POST /mcp` calls without `Mcp-Session-Id` remain fully supported.
- **Live Resource URIs (`resources/templates/list`, `resources/read`, `resources/subscribe`, `resources/unsubscribe`):**
  - `homestead://collections/{collection}` — collection schema and change notifications for visible records.
  - `homestead://records/{collection}/{id}` — live record snapshot (Permissions v2 redacted with `is_agent = true`) and update notifications.
  - `homestead://operations/{id}` — live AEP-151 Operation / proposal status and completion notifications.
- **Zero-Polling Proposal Wakeup:** Whenever a tool call inside an MCP session returns a pending AEP-151 Operation (`done: false`, waiting for human approval), the session is automatically subscribed to `homestead://operations/{id}`. The instant a human approves or rejects the proposal, `GET /mcp` pushes `notifications/resources/updated` over SSE.
- **Resumption & Security:** `GET /mcp` supports `Last-Event-ID` cursor resumption, emits `notifications/resources/list_changed` on schema updates and `notifications/tools/list_changed` when custom actions change, enforces Permissions v2 (`is_agent = true`, including agent deny grants and field redaction) on every event, and closes immediately if the OAuth/Bearer token is revoked.
