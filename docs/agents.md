# AI Agents & MCP

Homestead exposes a Streamable HTTP **MCP server** (`/mcp`) protected by OAuth
2.1 (RFC 9728 / RFC 8414 / RFC 7591 / PKCE S256). Connected assistants operate
in **two complementary modes** on a single connection:

1. **Household Assistant:** Search, read, and update your family's real
   structured data using persistent per-collection permissions (**Read** or
   **Write**), plus optional `blobs:read` file access.
2. **Sandboxed App Builder:** Inspect schemas and existing apps, browse or
   remix registry apps, test new apps in isolated sandboxes with sample data,
   preview pages and guest shares, and validate zero static security warnings
   before deployment.

## Connect an Assistant

**Claude Code / CLI MCP clients:**

```sh
claude mcp add --transport http homestead http://localhost:8787/mcp
```

**Claude Desktop / Cursor / ChatGPT / Gemini:**
Add `{homestead}/mcp` as a Streamable HTTP MCP server. *(Cloud web assistants
like `claude.ai` and `chatgpt.com` need a public HTTPS address — enable a
**Cloudflare Tunnel** or **E2E Encrypted Relay** front door under **Remote
Access**.)*

When you authorize the connection, Homestead shows a per-collection permission
matrix where you choose **No access**, **Read**, or **Write** per collection,
plus **Allow reading attached files (`blobs:read`)** and **App builder tools**.
Grants stay persistent until disconnected (or can be time-limited) and can be
updated inline anytime under **AI & MCP** (`PATCH /v1/agent-connections/{id}`).

### Homestead Workspace Folder (`~/homestead`) & Agent Skills

Your Homestead workspace (`~/homestead` by default, configurable via `--dir`,
`HOMESTEAD_DIR`, or **Settings**) is provisioned automatically as an
agent-ready project:

- `apps/<id>/` — live source files for every installed app (plus any new app
  folders you create, which appear in **Apps & Registry → Found in your
  Homestead folder** for 1-click Preview & Install)
- `data/` — private SQLite database, uploaded files, and local keys (gitignored
  by default)
- `.mcp.json` & `.cursor/mcp.json` — pre-configured MCP server entry pointing at
  your live `/mcp` endpoint (merges the `homestead` server key without
  clobbering other servers)
- `.homestead/schema.json`, `.homestead/homestead.d.ts` & `.homestead/AGENTS.md`
  — live schema, typed SDK definitions, and managed Homestead instructions kept
  in sync automatically
- `README.md`, `AGENTS.md` (user-editable household notes, never overwritten),
  `CLAUDE.md`, `.gitignore`, and Agent Skills under `.agents/skills/` and
  `.claude/skills/`

Point Claude Code, Cursor, or Codex directly at `~/homestead` — code edits
inside `apps/<id>/` take effect immediately, while `manifest.json` changes wait
for admin review via `:syncFromDisk`.

## MCP Tools (22 Focused Tools)

### Household Assistant Tools (7)
| Tool | Does |
| --- | --- |
| `search_records` | Global SQLite FTS5 full-text search across all permitted collections (with snippets) |
| `list_records` | List records in a permitted collection with CEL `filter` and `order_by` |
| `get_record` | Fetch a single record by path along with its cross-collection `links` |
| `read_blob` | Read attached text/JSON/markdown files or bounded images (requires `blobs:read`) |
| `list_links` | Traverse typed cross-collection `links` touching a record path |
| `create_record` | Create a record in a collection granted Write (audited in `changes`) |
| `update_record` | JSON Merge Patch update in a collection granted Write |

### App Builder & Sandbox Tools (15)
| Tool | Does |
| --- | --- |
| `read_docs` | Returns `docs/building.md` (`topic: "guide"`) or `docs/apps.md` (`topic: "reference"`) |
| `get_example` | Returns a complete starter app (`documents`, `grocery-list`, `people`, `receipts`, `recipes`) |
| `describe_homestead` | Lists collections, installed apps, and this token's effective permissions |
| `list_schemas` | Lists household collections and their field definitions |
| `get_app_files` | Reads the source files of an installed app so you can inspect or remix it |
| `list_registry_apps` | Lists apps in the configured App Registry |
| `get_registry_app_files` | Downloads a registry app's pinned bundle files for inspection or remixing |
| `validate_app` | Validates a bundle and returns plain-language permissions and static security notes |
| `create_sandbox` | Creates an isolated throwaway Homestead with sample data |
| `sandbox_install` | Installs a bundle inside a sandbox and returns a signed `preview_url` |
| `sandbox_patch_files` | Patches files on an installed sandbox app (auto-bumping patch version) |
| `sandbox_run_handler` | Runs a handler inside a sandbox and returns its logs and result |
| `sandbox_call` | Calls any HTTP API route inside a sandbox (as admin, member, or guest) |
| `sandbox_preview` | Generates a signed preview URL for a sandbox app page |
| `sandbox_open_share` | Opens a published guest share surface inside a sandbox as a guest |

## Building on Homestead as Your Personal Backend

Open **AI & MCP → Personal Backend Kit** (`GET /v1/homestead/backend-prompt`)
to copy a live prompt describing your Homestead's current collections, offline
Web SDK (`/_homestead/sdk.js`, `/_homestead/homestead.d.ts`), and
`homestead new <id> --template react` workflow — ready to paste into Claude
Code, Cursor, Codex, or Lovable.
