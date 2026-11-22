# Building with agents

Homestead2 is built to have its apps written by AI agents. An agent
connects over MCP, builds in a sandbox, and proposes. A person approves.

## Connect an agent

**Claude Code:** install the plugin, which adds the MCP server and a
building skill:

```
/plugin install homestead --marketplace rambleraptor/homestead2
```

It asks for your Homestead's address and an agent token.

**Any MCP client:** the server is `{homestead}/mcp` (Streamable HTTP) with
`Authorization: Bearer <agent token>`. For example:

```sh
claude mcp add --transport http homestead http://localhost:8787/mcp \
  --header "Authorization: Bearer hsa_…"
```

**Agent tokens** come from an app with the builder scopes, made by an admin:

```sh
curl -X POST 'localhost:8787/v1/apps?id=claude' -H "authorization: Bearer $ADMIN" \
  -H 'content-type: application/json' \
  -d '{"display_name": "Claude", "scopes": ["schema:read", "sandboxes:write", "proposals:write"]}'
curl -X POST localhost:8787/v1/apps/claude:issueToken -H "authorization: Bearer $ADMIN"
```

Give an agent read scopes for real collections only if it needs real data;
building needs none, since sandboxes have sample data.

## How agents learn the workflow

- **When they connect,** the server's instructions give the loop in one
  paragraph and send them to `read_docs`.
- **`read_docs`** returns `docs/building.md`, a guide written for agents:
  how to work, the rules that get proposals approved, patterns, and a
  checklist. `topic: "reference"` returns `docs/apps.md`.
- **`get_example`** returns a complete working app to start from:
  `grocery-list`, `weekly-digest` or `receipt-tagger` (`examples/`). A test
  installs all three in a sandbox and runs them, and they pass the
  steward's review, so they stay good patterns.
- **Resources:** the guide, the reference and every example file, for
  clients that let people @-mention them.
- **Prompts:** `build_app {idea}` and `change_app {app, change}`. Claude Code
  shows them as `/mcp__homestead__build_app`.
- **In a folder,** `homestead new <id>` (or `--from <example>`) writes
  `AGENTS.md`, with the CLI loop, rules and patterns, and a `CLAUDE.md` that
  imports it. Neither file goes into the bundle.

## Tools

| Tool | Does |
| --- | --- |
| `read_docs` | The building guide (`docs/building.md`), or the reference (`docs/apps.md`) with `topic: "reference"` |
| `get_example` | A complete example app's files, or the list of examples |
| `describe_homestead` | Core types and fields, installed apps and their permissions |
| `list_records` | Real records the token may read |
| `validate_app` | Checks a bundle and returns the admin's permission list, changing nothing |
| `create_sandbox` | A throwaway Homestead with sample data |
| `sandbox_install` | Installs a bundle (text files, plus optional base64 binaries) in a sandbox |
| `sandbox_run_handler` | Runs a handler there and returns its result, logs or error |
| `sandbox_call` | Any API call inside the sandbox, as its admin |
| `sandbox_preview` | Fetches a page from the sandbox, plus a URL a person can open |
| `propose_app` | Proposes installing or upgrading the app for real |
| `propose_changes` | Proposes record changes for real |
| `get_proposal` | A proposal's state and any rejection reason |

The sandbox token never leaves the hub; tools act inside the sandbox for the
agent. An agent can only use sandboxes it made.

## The loop

1. `read_docs`, `describe_homestead`
2. `create_sandbox`
3. Write the bundle, `sandbox_install`, `sandbox_run_handler`,
   `sandbox_call`, `sandbox_preview`; fix and reinstall with a higher version
   until it works
4. `validate_app` to see the permission list an admin will review
5. `propose_app`, then `get_proposal` to learn whether it was approved
