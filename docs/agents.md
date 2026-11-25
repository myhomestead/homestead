# Building with agents

Homestead2 is built to have its apps written and meshed by AI agents. An agent
connects over MCP, inspects schemas, builds in a sandbox, and proposes apps or
bindings. A person approves.

## Connect an agent

**Claude Code:** install the plugin, which adds the MCP server and a
building skill:

```
/plugin marketplace add rambleraptor/homestead2
/plugin install homestead@homestead
```

It asks for your Homestead's address. Then `/mcp`, choose `homestead`, and
sign in.

**Any MCP client:** the server is `{homestead}/mcp` (Streamable HTTP). Clients
that support MCP authorization sign in by themselves:

```sh
claude mcp add --transport http homestead http://localhost:8787/mcp
```

**From a terminal:** `homestead login --hub http://localhost:8787` signs the
CLI in the same way.

## Signing in (OAuth)

The hub is its own OAuth 2.1 authorization server, following the MCP
authorization spec:

- An unauthenticated `/mcp` call gets `401` with
  `WWW-Authenticate: Bearer resource_metadata="{base}/.well-known/oauth-protected-resource/mcp", scope="build"`.
- `/.well-known/oauth-protected-resource[/mcp]` (RFC 9728) names the hub as
  its authorization server; `/.well-known/oauth-authorization-server`
  (RFC 8414) lists the endpoints and `S256`.
- Clients register at `/oauth/register` (RFC 7591, public clients only).
  Redirects must be HTTPS or this computer (`127.0.0.1`, `localhost`,
  `[::1]`, any port), and must match exactly when used.
- `/oauth/authorize` needs PKCE S256, `scope=build`, and a `resource` of
  `{base}/mcp`. It sends the person to the console's approval page
  (`#/authorize/{id}`), which says who is asking and where sign-in finishes.
- Admins and members can approve; guests can't. Approving can also let the
  agent read chosen collections for up to a day. Without that, an agent
  only builds: `schema:read`, `sandboxes:write`, `proposals:write`.
- `/oauth/token` swaps the code (good for two minutes, once) for an access
  token (`hso_…`, one hour) and a refresh token (`hsr_…`). Refresh tokens
  rotate on every use. A reused code or refresh token ends the connection.
- A connection lapses after 30 days unused. People see theirs, and admins
  everyone's, under Settings → Agents, and Disconnect ends one at once
  (`DELETE /v1/agent-connections/{id}`). `/oauth/revoke` (RFC 7009) works too.

`{base}` is the address the client used: `http://localhost:…` on the
computer the hub runs on, otherwise the Homestead's own address.

**Tokens instead:** for agents that can't sign in, an admin makes one in
Settings → Agents, or by hand. These don't expire, so prefer signing in.

```sh
curl -X POST 'localhost:8787/v1/apps?id=claude' -H "authorization: Bearer $ADMIN" \
  -H 'content-type: application/json' \
  -d '{"display_name": "Claude", "scopes": ["schema:read", "sandboxes:write", "proposals:write"]}'
curl -X POST localhost:8787/v1/apps/claude:issueToken -H "authorization: Bearer $ADMIN"
claude mcp add --transport http homestead http://localhost:8787/mcp \
  --header "Authorization: Bearer hsa_…"
```

## How agents learn the workflow

- **When they connect,** the server's instructions give the loop in one
  paragraph and send them to `read_docs`.
- **`read_docs`** returns `docs/building.md`, a guide written for agents:
  how to work, dynamic schema design, the rules that get proposals approved,
  patterns, and a checklist. `topic: "reference"` returns `docs/apps.md`.
- **`get_example`** returns a complete working app to start from:
  `grocery-list` (declares `grocery_items`, uses `/_homestead/ui.css`,
  `listAll`, and live `watch`) or `receipt-tagger` (declares `receipts`, trigger
  handler with `receipts:extend`). Automated
  tests install both on a fresh Homestead and verify zero steward warnings.
- **Resources:** the guide, the reference and every example file, for
  clients that let people @-mention them.
- **Prompts:** `build_app {idea}`, `change_app {app, change}`, and
  `mesh_apps {goal}`. Claude Code shows them as `/mcp__homestead__build_app`
  and `/mcp__homestead__mesh_apps`.
- **In your live Homestead Apps folder** (`~/Homestead Apps` by default,
  configurable in Settings → General → Apps folder or `--apps-dir`), the hub
  automatically writes `AGENTS.md`, `CLAUDE.md`, and four Agent Skills under
  `.agents/skills/` and `.claude/skills/` (`homestead-build-app`,
  `homestead-edit-app`, `homestead-handlers-and-ai`, `homestead-mesh-schemas`),
  plus `.homestead/homestead.d.ts` and `tsconfig.json` inside each installed app
  folder. Point any coding agent directly at the folder — code edits take effect
  immediately, while `manifest.json` changes wait for admin approval.
- **In a standalone folder,** `homestead new <id>` (or `--from <example>`) writes
  `AGENTS.md`, with the CLI loop, rules and patterns, and a `CLAUDE.md` that
  imports it. Neither file goes into the bundle.

## Tools

| Tool | Does |
| --- | --- |
| `read_docs` | The building guide (`docs/building.md`), or the reference (`docs/apps.md`) with `topic: "reference"` |
| `get_example` | A complete example app's files, or the list of examples |
| `describe_homestead` | Registered collections (`people` plus app-defined schemas), active bindings, installed apps and their permissions |
| `list_schemas` | All household `collections`, saved `app_schemas`, and active `bindings` |
| `suggest_bindings` | Candidate `field_map` bindings for overlapping app or household collections |
| `propose_binding` | Proposes an `upsert_binding` mapping with a dry-run projection preview for an admin to approve |
| `list_records` | Real records the agent may read |
| `validate_app` | Checks a bundle and returns the admin's permission list and steward notes (including schema overlaps), changing nothing |
| `create_sandbox` | A throwaway Homestead copying installed apps/schemas and seeding sample data |
| `sandbox_install` | Installs a bundle (text files, plus optional base64 binaries) in a sandbox |
| `sandbox_run_handler` | Runs a handler there and returns its result, logs or error |
| `sandbox_call` | Any API call inside the sandbox, as its admin or another person |
| `sandbox_preview` | Fetches a page from the sandbox, plus a URL a person can open |
| `propose_app` | Proposes installing or upgrading the app for real |
| `propose_changes` | Proposes record changes for real |
| `get_proposal` | A proposal's state and any rejection reason |

The sandbox token never leaves the hub; tools act inside the sandbox for the
agent. An agent can only use sandboxes it made.

## Meshing apps and Bridges

Because Homestead has no hardcoded domain types, two apps (including compiled
native mobile apps) may define similar or complementary schemas. Agents mesh
them in two ways:

1. **Declarative bindings (`list_schemas` → `suggest_bindings` → `propose_binding`):**
   For 1-to-1 overlapping collections (e.g., an iOS app's `chores` and a web
   app's `tasks`), propose an `upsert_binding` mapping `app_collection` →
   `target_collection` with `field_map`, optional CEL `filter`, and `defaults`.
   The hub translates reads, writes, patches, filters, and `/v1/changes`
   automatically, while unmapped fields stay safe in `ext.<app>`.
2. **Reactive Bridges (`triggers` + `homestead.links`):**
   For cross-domain workflows (e.g., adding ingredients from `meal_plans` to
   `grocery_items`, or linking `receipts` to `transactions`), build a small
   Bridge app whose `triggers` handler creates/updates target records and tracks
   provenance with `homestead.links.{create,list,delete}`. Trigger events carry
   `event.actor`, apps never trigger on their own writes, and chained trigger
   depth is capped at `4` to prevent loops.

## The loop

1. `read_docs`, `describe_homestead`, `list_schemas`
2. To mesh overlapping collections, call `suggest_bindings` → `propose_binding` (or build a reactive Bridge app using `triggers` and `homestead.links`)
3. `create_sandbox`
4. Write the bundle (declaring any new `collections` in `manifest.json` and styling pages with `/_homestead/ui.css`), `sandbox_install`, `sandbox_run_handler`, `sandbox_call`, `sandbox_preview`; fix and reinstall with a higher version until it works
5. `validate_app` to see the permission list and steward notes an admin will review
6. `propose_app` (or `propose_binding`), then `get_proposal` to learn whether it was approved
