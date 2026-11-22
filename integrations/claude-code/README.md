# Homestead for Claude Code

Connects Claude Code to your Homestead and teaches it how to build apps
there: in a sandbox with sample data, tried by you in a preview, and
proposed for an admin to approve.

```
/plugin install homestead --marketplace rambleraptor/homestead2
```

When it asks, give it your Homestead's address and an agent token (in the
console: Settings → Connect an agent). Then ask for what you want, for
example "make us a chore chart where the kids earn points", or run
`/mcp__homestead__build_app`.

It adds:

- the `homestead` MCP server (tools, the building guide, and example apps);
- the `build-app` skill, which Claude uses whenever you ask for a Homestead
  app.

For work in a folder, install the `homestead` CLI too: `homestead new <id>
--from grocery-list` writes an `AGENTS.md` that Claude Code (and other
agents) read.
