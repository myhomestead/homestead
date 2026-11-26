# AI Agents & MCP

Homestead exposes a Streamable HTTP **MCP server** (`/mcp`) protected by OAuth
2.1 (RFC 9728 / RFC 8414 / RFC 7591 / PKCE S256). Connected assistants operate
in **two complementary modes** on a single connection:

1. **Household Assistant:** Search, read, and act on your family's real
   structured data using persistent per-collection permissions (**Read**,
   **Direct Write** for low-stakes collections like `grocery_items`, or
   **Propose Only** for sensitive collections like `documents` and
   `hsa_receipts`), plus optional `read_blob` access.
2. **App Builder & Schema Mesher:** Inspect schemas, test new or remixed apps
   in isolated sandboxes with sample data, validate zero steward warnings, and
   submit atomic Proposals (including lazy bidirectional schema lenses and
   declarative bindings) for admin approval.

## Connect an Assistant

**Claude Code / CLI MCP clients:**

```sh
claude mcp add --transport http homestead http://localhost:8787/mcp
```

**Claude Desktop / Cursor / ChatGPT / Gemini:**
Add `{homestead}/mcp` as a Streamable HTTP MCP server. *(Cloud web assistants
like `claude.ai` and `chatgpt.com` need a public HTTPS address — enable the free
**Cloudflare Tunnel** front door under **Remote Access**.)*

When you authorize the connection, Homestead shows a per-collection permission
matrix where you choose **No access**, **Read only**, **Read & propose**, or
**Direct write** per collection, plus **Allow reading attached files
(`read_blob`)** and **App builder & schema tools**. Grants stay persistent until
disconnected (or can be time-limited) and can be updated inline anytime under
**AI & Agents** (`PATCH /v1/agent-connections/{id}`).

### Live Apps Folder & Agent Skills

- **In your live Homestead Apps folder** (`~/Homestead Apps` by default,
  configurable in Settings or `--apps-dir`), the hub automatically writes
  `AGENTS.md`, `CLAUDE.md`, and Agent Skills under `.agents/skills/` and
  `.claude/skills/`, plus `.homestead/homestead.d.ts` and `tsconfig.json`
  inside each installed app folder. Point any coding agent directly at the
  folder — code edits take effect immediately, while `manifest.json` changes
  wait for admin approval.

## MCP Tools

### Household Assistant Tools
| Tool | Does |
| --- | --- |
| `search_records` | Global SQLite FTS5 full-text search across all permitted collections (with snippets) |
| `list_records` | List records in a permitted collection with CEL `filter` and `order_by` |
| `get_record` | Fetch a single record by path along with its cross-collection `links` |
| `read_blob` | Read attached text/JSON/markdown files or bounded images (requires `blobs:read`) |
| `list_links` | Traverse typed cross-collection `links` touching a record path |
| `create_record` | Create a record directly in collections granted Direct Write (audited with 1-click Undo) |
| `update_record` | JSON Merge Patch update in collections granted Direct Write |
| `propose_changes` | Submit record changes for admin approval in Proposals (for Propose-Only collections) |

### App Builder & Schema Meshing Tools
| Tool | Does |
| --- | --- |
| `read_docs` | Returns `docs/building.md` (`topic: "guide"`) or `docs/apps.md` (`topic: "reference"`) |
| `get_example` | Returns a complete starter app (`documents`, `grocery-list`, `people`, `receipts`, `recipes`, `receipt-tagger`) |
| `describe_homestead` | Lists collections, active bindings, installed apps, and this token's effective permissions |
| `list_schemas` | Lists household collections, saved `app_schemas`, and active `bindings` |
| `suggest_bindings` | Suggests `field_map` bindings for overlapping collections |
| `propose_binding` | Proposes an `upsert_binding` mapping with dry-run preview |
| `validate_app` | Validates a bundle and returns plain-language permissions & steward notes |
| `create_sandbox` | Creates an isolated throwaway Homestead with sample data |
| `sandbox_install` / `sandbox_patch_files` | Installs or patches a bundle inside a sandbox |
| `sandbox_run_handler` / `sandbox_call` | Tests handlers and API calls inside a sandbox (as admin, member, or guest) |
| `sandbox_preview` / `sandbox_open_share` | Generates signed preview links for pages and guest shares |
| `sandbox_test_proposal` | Dry-runs a unified `ops`-based Proposal (including schema lenses & additive JS transforms) |
| `propose` / `propose_app` / `get_proposal` | Submits Proposals to the real Homestead and checks approval state |
| `list_agent_tasks` / `claim_agent_task` / `complete_agent_task` | Claims and completes queued household requests |

## Building on Homestead as Your Personal Backend

Open **AI & Agents → Personal Backend Kit** (`GET /v1/homestead/backend-prompt`)
to copy a live prompt describing your Homestead's current collections, bindings,
SDK (`/_homestead/sdk.js`, `/_homestead/homestead.d.ts`), and `homestead new
<id> --template react` workflow — ready to paste into Claude Code, Cursor,
Codex, or Lovable.
