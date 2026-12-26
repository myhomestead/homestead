# Starter Tasks Blueprint

A single-command full-stack Homestead Blueprint: declarative `homestead.yaml` schema + Permissions v2 CEL guardrails + a hosted static UI served directly by the Homestead binary.

## Run in 1 Command

```sh
homestead up examples/starter-tasks-blueprint --open
```

- **App UI:** `http://localhost:8787/`
- **Admin Console:** `http://localhost:8787/_/`
- **AEP REST API:** `http://localhost:8787/v1/tasks`
- **MCP Server:** `http://localhost:8787/mcp`

Or iterate locally with hot-reload on `homestead.yaml`:

```sh
cd examples/starter-tasks-blueprint
homestead dev --open
```
