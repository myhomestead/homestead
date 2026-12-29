import { readdir, readFile, mkdir, writeFile, rm } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { join } from 'node:path';

const SITE_URL = 'https://myhomestead.dev';
const REPO_BLOB_BASE = 'https://github.com/myhomestead/homestead/blob/HEAD';

const docsRoot = fileURLToPath(new URL('../../docs/', import.meta.url));
const exampleReadmePath = fileURLToPath(
  new URL('../../examples/expense-approval-agent/README.md', import.meta.url),
);
const starlightOutput = fileURLToPath(new URL('../src/content/docs/docs/', import.meta.url));
const publicRoot = fileURLToPath(new URL('../public/', import.meta.url));
const publicDocsOutput = join(publicRoot, 'docs');

await rm(starlightOutput, { recursive: true, force: true });
await rm(publicDocsOutput, { recursive: true, force: true });
await mkdir(starlightOutput, { recursive: true });
await mkdir(publicDocsOutput, { recursive: true });

// Canonical grouping and concise descriptions for llms.txt & llms-full.txt.
const DOC_GROUPS = [
  {
    heading: 'Start Here',
    items: [
      {
        slug: 'getting-started',
        summary: 'Install single-binary Homestead, run homestead up / dev / serve, connect the JS/TS SDK or MCP agent, and deploy.',
      },
      {
        slug: 'blueprints-and-static-hosting',
        summary: 'Declarative homestead.yaml Blueprints (homestead up, dev, apply, export), static frontend hosting (--public-dir), cookie isolation, and zero-config SDK.',
      },
      {
        slug: 'expense-approval-agent',
        summary: 'Runnable 60-second walkthrough: repeatable setup, MCP redaction, tri-state proposals, recheck_on_approval, and retry-safe Pull Workers.',
      },
      {
        slug: 'architecture',
        summary: 'Single-binary Rust architecture: SQLite store, AEP REST pipeline, SSE streams, MCP server, schedules, AI proxy, and workspace crates.',
      },
    ],
  },
  {
    heading: 'Core Backend (BaaS)',
    items: [
      {
        slug: 'aep-client-sdk',
        summary: 'AEP REST API, live OpenAPI 3.1, zero-config @myhomestead/sdk, OAuth 2.1 PKCE, CEL queries, :batchGet, ?expand=, and offline sync.',
      },
      {
        slug: 'auth-v2',
        summary: 'Isolated superusers & cookies (hs_admin vs hs_session), built-in users collection, Argon2id passwords, WebAuthn passkeys, OAuth2/OIDC, and RFC 8628 device flow.',
      },
      {
        slug: 'permissions-v2',
        summary: 'Nested groups & group managers, expiring grants, collection & field CEL policies (including policy.approve and opt-in public access), read redaction, token attenuation, and policies:explain.',
      },
      {
        slug: 'hooks-and-actions',
        summary: 'CRUD & proposal lifecycle hooks, typed Custom Actions, proactive cron schedules, zero-worker AI handlers, Pull Workers, signed HTTP webhooks, and transactional outbox.',
      },
      {
        slug: 'library-api',
        summary: 'Embed Homestead inside a Rust server via Homestead::builder, HomesteadHandle, local hooks, actions, and MCP extensions.',
      },
    ],
  },
  {
    heading: 'Agents & AI',
    items: [
      {
        slug: 'agents',
        summary: 'Streamable HTTP MCP server (/mcp), 36 built-in permission-filtered tools + dynamic action_* tools, Claude Code plugin, SSE proposal wakeups, revision loops, and subagent token attenuation.',
      },
      {
        slug: 'access-and-proposals',
        summary: 'Tri-state authorization (Allow / RequireProposal / Deny), AEP-151 Operations (202 Accepted), HITL revision loop, 1-click undo, multi-tenant policy.approve, and agent guardrails kill switch.',
      },
      {
        slug: 'app-ai-service',
        summary: 'Brokered local-first AI service (Ollama, LM Studio, or optional cloud) with logical tiers (fast, smart, vision), OpenAI-compatible proxy (/v1/ai/openai/v1/*), privacy locks, and quotas.',
      },
    ],
  },
  {
    heading: 'Operate',
    items: [
      {
        slug: 'backups',
        summary: 'Encrypted deduplicated snapshots (Argon2id + XChaCha20-Poly1305), verification, emergency recovery keys, and restore.',
      },
      {
        slug: 'troubleshooting',
        summary: 'Common fixes for ports, static hosting console at /_/, passkeys, guardrails, proposals, Pull Workers, and local AI setup.',
      },
    ],
  },
];

function rewriteForStarlight(content, { isExample = false } = {}) {
  let out = content;
  if (isExample) {
    out = out.replace(
      /\]\(([a-zA-Z0-9._-]+\.(?:mjs|js|ts|json|ya?ml))\)/g,
      (_, file) => `](${REPO_BLOB_BASE}/examples/expense-approval-agent/${file})`,
    );
  }
  out = out.replace(
    /\]\(\.\.\/examples\/expense-approval-agent\/(?:README\.md)?\)/g,
    '](/docs/expense-approval-agent/)',
  );
  out = out.replace(
    /\]\((?:\.\/)?([a-z0-9-]+)\.md(#[^)]*)?\)/g,
    (_, slug, anchor = '') => `](/docs/${slug}/${anchor})`,
  );
  out = out.replace(/\]\(\.\.\/([^)]*)\)/g, (_, path) => `](${REPO_BLOB_BASE}/${path})`);
  return out;
}

function rewriteForRawMarkdown(content, { isExample = false } = {}) {
  let out = content;
  if (isExample) {
    out = out.replace(
      /\]\(([a-zA-Z0-9._-]+\.(?:mjs|js|ts|json|ya?ml))\)/g,
      (_, file) => `](${REPO_BLOB_BASE}/examples/expense-approval-agent/${file})`,
    );
  }
  out = out.replace(
    /\]\(\.\.\/examples\/expense-approval-agent\/(?:README\.md)?\)/g,
    `](${SITE_URL}/docs/expense-approval-agent.md)`,
  );
  out = out.replace(
    /\]\((?:\.\/)?([a-z0-9-]+)\.md(#[^)]*)?\)/g,
    (_, slug, anchor = '') => `](${SITE_URL}/docs/${slug}.md${anchor})`,
  );
  out = out.replace(/\]\(\.\.\/([^)]*)\)/g, (_, path) => `](${REPO_BLOB_BASE}/${path})`);
  return out;
}

const docsBySlug = new Map();

for (const name of (await readdir(docsRoot)).sort()) {
  if (!name.endsWith('.md')) continue;
  const slug = name.replace(/\.md$/, '');
  const source = await readFile(join(docsRoot, name), 'utf8');
  const title = source.match(/^#\s+(.+)$/m)?.[1]?.trim() ?? slug;

  const starlightBody = rewriteForStarlight(source).replace(/^#\s+.+\n/, '');
  await writeFile(
    join(starlightOutput, name),
    `---\ntitle: ${JSON.stringify(title)}\n---\n\n${starlightBody}`,
  );

  const rawMarkdown = rewriteForRawMarkdown(source);
  await writeFile(join(publicDocsOutput, name), rawMarkdown);
  docsBySlug.set(slug, { slug, title, rawMarkdown });
}

// Also sync the flagship Expense Approval Agent walkthrough directly into Starlight & raw .md mirrors.
{
  const slug = 'expense-approval-agent';
  const source = await readFile(exampleReadmePath, 'utf8');
  const title = source.match(/^#\s+(.+)$/m)?.[1]?.trim() ?? 'Flagship Example: Expense Approval Agent';

  const starlightBody = rewriteForStarlight(source, { isExample: true }).replace(/^#\s+.+\n/, '');
  await writeFile(
    join(starlightOutput, `${slug}.md`),
    `---\ntitle: ${JSON.stringify(title)}\n---\n\n${starlightBody}`,
  );

  const rawMarkdown = rewriteForRawMarkdown(source, { isExample: true });
  await writeFile(join(publicDocsOutput, `${slug}.md`), rawMarkdown);
  docsBySlug.set(slug, { slug, title, rawMarkdown });
}

// Build llms.txt (concise, curated index following https://llmstxt.org).
const orderedSlugs = [];
const llmsSections = [];

for (const group of DOC_GROUPS) {
  const lines = [`## ${group.heading}`];
  for (const item of group.items) {
    const doc = docsBySlug.get(item.slug);
    if (!doc) continue;
    orderedSlugs.push(item.slug);
    lines.push(`- [${doc.title}](${SITE_URL}/docs/${item.slug}.md): ${item.summary}`);
  }
  llmsSections.push(lines.join('\n'));
}

// Include any extra docs not listed in DOC_GROUPS so nothing is silently omitted.
const uncategorized = [...docsBySlug.values()].filter((d) => !orderedSlugs.includes(d.slug));
if (uncategorized.length > 0) {
  const lines = ['## Additional Reference'];
  for (const doc of uncategorized) {
    orderedSlugs.push(doc.slug);
    lines.push(`- [${doc.title}](${SITE_URL}/docs/${doc.slug}.md)`);
  }
  llmsSections.push(lines.join('\n'));
}

const llmsTxt = `# Homestead

> Open-source, self-hosted Backend-as-a-Service (BaaS) in a single Rust binary backed by one SQLite database—built for both web/mobile apps and AI agents. Define collections, policies, hooks, schedules, and static frontends in \`homestead.yaml\` or via API to get an AEP REST API, live OpenAPI 3.1, zero-config JS/TS SDK, real-time SSE, Auth v2, tri-state CEL permissions with field redaction, human-in-the-loop proposals (with revision loops, 1-click undo, multi-tenant approvals, and runtime guardrails), Pull Workers & zero-worker AI hooks/schedules, an OpenAI-compatible AI proxy, and a native OAuth 2.1 Streamable HTTP MCP server.

## Quick Facts for Agents
- Default local endpoints: Console \`http://localhost:8787/\` (or \`/_/\` when hosting a frontend at \`/\`), AEP REST \`http://localhost:8787/v1/\`, Live OpenAPI 3.1 \`http://localhost:8787/v1/openapi.json\`, OpenAI proxy \`http://localhost:8787/v1/ai/openai/v1/\`, Streamable HTTP MCP \`http://localhost:8787/mcp\`.
- Declarative setup: run \`homestead dev --open --typegen src/homestead.d.ts\` or \`homestead up <dir|github:owner/repo>\` with \`homestead.yaml\`.
- Connect Claude Code via MCP: \`claude mcp add --transport http homestead http://localhost:8787/mcp\`
- Install Claude Code plugin (MCP + skill): \`/plugin marketplace add myhomestead/homestead\` then \`/plugin install homestead@homestead\`.
- Live project context & types: \`homestead context\`, \`homestead typegen --out src/homestead.d.ts\`, and \`homestead explain --verb update --resource <path>\`.
- Tri-state writes: mutating calls return \`200 OK\` (committed), \`202 Accepted\` (AEP-151 Operation + pending Proposal; check \`hs.isOperation(res)\` or pass \`{ wait: true }\`), or \`403 Forbidden\`. Reviewers can also \`requestChanges\` (moving proposals to \`needs_revision\` for \`revise_proposal\`), \`undo\`, or flip \`homestead guardrails set --mode active|propose_only|read_only|paused\`.
- Policy JSON shape: \`{ default_posture, read, create, update, delete, approve, fields }\` where \`fields.<name>\` and \`approve.{allow,deny}\` are top-level.
- Complete single-file documentation bundle: [llms-full.txt](${SITE_URL}/llms-full.txt)

${llmsSections.join('\n\n')}

## Comparisons & Repository
- [Homestead vs. PocketBase](${SITE_URL}/compare/pocketbase/): Single-binary SQLite BaaS comparison with native MCP, tri-state CEL, and Pull Workers.
- [Homestead vs. Supabase](${SITE_URL}/compare/supabase/): Self-hosted single-binary SQLite vs. managed Postgres stack.
- [Human-in-the-Loop MCP Server](${SITE_URL}/compare/human-in-the-loop-mcp/): Database-enforced agent approvals vs. DIY MCP wrappers.
- [GitHub Repository](https://github.com/myhomestead/homestead): Source code, runnable examples, CLI, SDK, and Claude Code plugin.
`;

await writeFile(join(publicRoot, 'llms.txt'), llmsTxt);

// Build llms-full.txt (complete concatenated Markdown documentation).
const fullChunks = [
  `# Homestead — Complete Documentation\n\n> Canonical index: ${SITE_URL}/llms.txt\n> Source repository: https://github.com/myhomestead/homestead\n`,
];

for (const slug of orderedSlugs) {
  const doc = docsBySlug.get(slug);
  if (!doc) continue;
  fullChunks.push(
    `---\n<!-- Source: ${SITE_URL}/docs/${slug}.md -->\n\n${doc.rawMarkdown.trim()}\n`,
  );
}

await writeFile(join(publicRoot, 'llms-full.txt'), fullChunks.join('\n'));
