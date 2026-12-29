# Security Policy

Homestead handles authentication, granular permissions, AI agent authorization, and encrypted backups. We take security vulnerabilities seriously and appreciate responsible disclosure.

## Supported Versions

Security fixes are applied to the latest release on the `main` branch.

| Version | Supported |
| --- | --- |
| `0.2.x` / `main` | Yes |
| `< 0.2.0` | No |

## Reporting a Vulnerability

**Please do not report security vulnerabilities through public GitHub issues.**

Instead, use GitHub's private vulnerability reporting on this repository:

- Open **Security → Advisories → Report a vulnerability** at <https://github.com/myhomestead/homestead/security/advisories/new>.

Include as much detail as possible so we can reproduce and assess the issue quickly:

- Affected component (`homestead-core`, `homestead-server`, `homestead` CLI, Console UI, `@myhomestead/sdk`, or `desktop-macos`)
- Exact version or commit SHA
- Step-by-step reproduction or proof of concept
- Expected vs. actual authorization or security behavior

## Response Timeline

- **Acknowledgement:** Within 3 business days
- **Triage & fix plan:** Within 7 business days for confirmed issues
- **Coordinated disclosure:** We will coordinate release notes and credit with you once a fix is ready.

## Security Design Notes

- Always run Homestead behind a TLS-terminating reverse proxy or tunnel (Caddy, nginx, Tailscale, Cloudflare Tunnel) with `--origin https://your-domain` when exposing it beyond `localhost`.
- Keep setup codes, emergency recovery keys, worker tokens, and OAuth client secrets out of logs and source control.
- `actor.is_agent` is enforced server-side across MCP, REST, SSE, and field redaction; agents cannot self-approve proposals.
