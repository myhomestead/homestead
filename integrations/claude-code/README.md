# Homestead for Claude Code

Connects Claude Code to your Homestead backend over MCP so it can inspect schemas, query records, manage permissions, wire up hooks and custom actions, and propose safe changes with human-in-the-loop approval.

```
/plugin marketplace add myhomestead/homestead
/plugin install homestead@homestead
```

When prompted, enter your Homestead server address (for example `http://localhost:8787`), then run `/mcp`, select `homestead`, and authorize access with scoped permissions.

You can review, attenuate, or revoke agent permissions anytime under **AI & MCP** or **Tokens** in the Homestead Data UI.

It adds:
- the `homestead` MCP server (AEP collections, records, blobs, links, policies, proposals, hooks, actions, and live resource subscriptions);
- the `homestead-handlers-and-ai` skill covering Lifecycle Hooks, Custom Actions, Pull Workers, and brokered AI (`hs.ai`).

For terminal workflows, install the `homestead` CLI (`cargo install --path crates/homestead`): `homestead serve`, `homestead login`, `homestead collection`, `homestead query`, `homestead typegen`, `homestead worker`, `homestead hook`, `homestead action`, and `homestead backup`.
