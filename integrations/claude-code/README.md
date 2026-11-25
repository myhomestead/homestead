# Homestead for Claude Code

Connects Claude Code to your Homestead and teaches it how to build, edit, and
mesh apps there — both directly on disk in your Homestead Apps folder and over
MCP.

```
/plugin marketplace add rambleraptor/homestead2
/plugin install homestead@homestead
```

When it asks, give it your Homestead's address. Then run `/mcp`, choose
`homestead`, and sign in: your Homestead asks you to approve the connection
(with your passkey, or straight away at the computer it runs on). After that,
ask for what you want, for example "make us a chore chart where the kids earn
points", or run `/mcp__homestead__build_app`.

Approving lets Claude build in practice copies and suggest installs; an admin
approves those under Proposals. You can disconnect it any time under Settings →
Agents.

It adds:

- the `homestead` MCP server (tools, the building guide, and example apps);
- four Homestead skills (also automatically provisioned into your Homestead
  Apps folder under `.agents/skills/` and `.claude/skills/`):
  - `homestead-build-app` — creating and remixing apps with the zero-build React + TSX + `@homestead/ui` runtime;
  - `homestead-edit-app` — editing live on-disk apps, type definitions, and syncing manifest updates;
  - `homestead-handlers-and-ai` — QuickJS handlers, schedules, triggers, guest surfaces, and Homestead AI;
  - `homestead-mesh-schemas` — connecting apps with declarative bindings and reactive bridges.

For terminal workflows, install the `homestead` CLI too: `homestead dev`,
`homestead run <handler>`, `homestead validate`, and `homestead deploy`.
