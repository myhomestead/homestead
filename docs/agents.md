# Building with agents

Homestead2 is built to have its apps written by AI agents. An agent
connects over MCP, builds in a sandbox, and proposes. A person approves.

## Connect an agent

1. An admin makes an app for the agent with the builder scopes:

   ```sh
   curl -X POST 'localhost:8787/v1/apps?id=claude' -H "authorization: Bearer $ADMIN" \
     -H 'content-type: application/json' \
     -d '{"display_name": "Claude", "scopes": ["schema:read", "sandboxes:write", "proposals:write"]}'
   curl -X POST localhost:8787/v1/apps/claude:issueToken -H "authorization: Bearer $ADMIN"
   ```

2. Point the agent at the MCP server, `http://localhost:8787/mcp`
   (Streamable HTTP), with `Authorization: Bearer <that token>`. For
   Claude Code:

   ```sh
   claude mcp add --transport http homestead http://localhost:8787/mcp \
     --header "Authorization: Bearer hsa_…"
   ```

Give the agent read scopes for real collections only if it needs to see
real data to do its job. Most building needs none: sandboxes have sample
data.

## Tools

| Tool | Does |
| --- | --- |
| `read_docs` | The app-building guide (`docs/apps.md`) |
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
