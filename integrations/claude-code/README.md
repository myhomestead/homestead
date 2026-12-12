# Homestead for Claude Code

Connects Claude Code to your Homestead and teaches it how to build and remix
household apps — both directly on disk in your `~/homestead` workspace folder
and over MCP.

```
/plugin marketplace add myhomestead/homestead
/plugin install homestead@homestead
```

When it asks, give it your Homestead's address (or open `~/homestead`, which
includes a pre-generated `.mcp.json` automatically). Then run `/mcp`, choose
`homestead`, and sign in: your Homestead asks you to approve per-collection
permissions (with your passkey, or straight away at the computer it runs on).
After that, ask for what you want — for example "make us a chore chart where
the kids earn points".

You can review or update agent permissions anytime under **AI & MCP** in the
Web Console.

It adds:

- the `homestead` MCP server (household data tools, the building guide, example
  apps, and isolated preview sandboxes);
- three Homestead skills (also automatically provisioned into your `~/homestead`
  folder under `.agents/skills/` and `.claude/skills/`):
  - `homestead-build-app` — creating and remixing apps with the zero-build React + TSX + `@homestead/ui` runtime and offline-first SDK;
  - `homestead-edit-app` — editing live on-disk apps under `~/homestead/apps/`, syncing manifest updates, and discovering new local apps;
  - `homestead-handlers-and-ai` — QuickJS handlers, schedules, triggers, guest surfaces, and Homestead AI (`homestead.ai`).

For terminal workflows, install the `homestead` CLI too: `homestead up`,
`homestead pull <app-id>`, `homestead dev`, `homestead run <handler>`,
`homestead validate`, and `homestead deploy`.
