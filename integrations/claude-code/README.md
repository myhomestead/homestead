# Homestead for Claude Code

Connects Claude Code to your Homestead backend over MCP so it can inspect schemas, query records, manage permissions, wire up hooks, actions, and schedules, plan Blueprints, and propose safe changes with human-in-the-loop approval.

```text
/plugin marketplace add myhomestead/homestead
/plugin install homestead@homestead
```

When prompted, enter your Homestead server address (for example `http://localhost:8787`), then run `/mcp`, select `homestead`, and authorize access with scoped permissions.

You can review, attenuate, or revoke agent permissions anytime under **Integrations** (`#/integrations`) or **API Tokens** (`#/tokens`), and monitor live MCP sessions or flip the emergency kill switch under **Agent Activity** (`#/activity`) in the Homestead Console.

It adds:
- the `homestead` MCP server (36 built-in permission-filtered tools + dynamic `action_*` tools, custom prompts, and zero-polling SSE proposal wakeups);
- four companion coding-agent skills under `skills/`:
  - `homestead-blueprints` — authoring, validating, applying, and exporting declarative `homestead.yaml` Blueprints;
  - `homestead-permissions` — Permissions v2 nested groups, grants, CEL policies, field redaction, opt-in public access, and `homestead explain`;
  - `homestead-auth-and-invites` — Auth v2, delegated user invites with initial groups & metadata, `auth_*` lifecycle email hooks, `--cors-origins`, and R2/S3 blob storage;
  - `homestead-handlers-and-ai` — Lifecycle Hooks, Custom Actions, Proactive Schedules, Pull Workers, declarative `ai:` blocks, and brokered `hs.ai`.

For terminal workflows, install the `homestead` CLI (`brew install myhomestead/tap/homestead` or `curl -fsSL https://myhomestead.dev/install.sh | sh`): `homestead serve`, `homestead dev`, `homestead up`, `homestead apply`, `homestead login`, `homestead collection`, `homestead query`, `homestead typegen`, `homestead context`, `homestead explain`, `homestead proposal`, `homestead guardrails`, `homestead worker`, `homestead hook`, `homestead action`, `homestead schedule`, and `homestead backup`.
