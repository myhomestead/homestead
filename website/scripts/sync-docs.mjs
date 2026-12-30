import { readdir, readFile, mkdir, writeFile, rm } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { dirname, join, posix } from 'node:path';

const SITE_URL = 'https://myhomestead.dev';
const REPO_BLOB_BASE = 'https://github.com/myhomestead/homestead/blob/HEAD';

const docsRoot = fileURLToPath(new URL('../../docs/', import.meta.url));
const starlightOutput = fileURLToPath(new URL('../src/content/docs/docs/', import.meta.url));
const publicRoot = fileURLToPath(new URL('../public/', import.meta.url));
const publicDocsOutput = join(publicRoot, 'docs');

await rm(starlightOutput, { recursive: true, force: true });
await rm(publicDocsOutput, { recursive: true, force: true });
await mkdir(starlightOutput, { recursive: true });
await mkdir(publicDocsOutput, { recursive: true });

// Canonical grouping and concise descriptions for Starlight metadata, llms.txt, and llms-full.txt.
const DOC_GROUPS = [
  {
    heading: 'Start here',
    items: [
      {
        slug: 'index',
        summary: 'What Homestead is, how to start with your coding agent or CLI, and where to go next.',
      },
      {
        slug: 'quickstart',
        summary: 'Install single-binary Homestead, start a server, create your first collection, and connect an app or AI agent in 5 minutes.',
      },
      {
        slug: 'tutorial',
        summary: 'Guided 10-minute walkthrough of the Expense Approval Agent: collections, CEL field redaction, 202 proposals, recheck_on_approval, and Pull Workers.',
      },
      {
        slug: 'how-it-works',
        summary: 'Mental model of the single-binary SQLite pipeline, request lifecycle, and guidance on when and how to use Homestead.',
      },
    ],
  },
  {
    heading: 'Data, auth, and permissions',
    items: [
      {
        slug: 'collections',
        summary: 'Dynamic collections, 10 field kinds and constraints, defaults, immutability, nested subcollections, cross-record links, and content-addressed blobs.',
      },
      {
        slug: 'querying-and-realtime',
        summary: 'AEP-160 CEL filtering, cursor pagination, side-loaded ?expand=, :batchGet, hybrid FTS5 and semantic search, real-time SSE watch(), and offline IndexedDB sync.',
      },
      {
        slug: 'authentication',
        summary: 'Isolated superusers and app users, hs_admin and hs_session cookies, Argon2id passwords, WebAuthn passkeys, OAuth2, OIDC, PKCE, device flow, and token attenuation.',
      },
      {
        slug: 'permissions',
        summary: 'Permissions v2: nested groups and managers, expiring resource grants, default postures, collection and field CEL rules, read redaction, opt-in public access, and homestead explain.',
      },
    ],
  },
  {
    heading: 'AI agents and approvals',
    items: [
      {
        slug: 'agents',
        summary: 'Built-in OAuth 2.1 Streamable HTTP MCP server (/mcp), 36 permission-filtered tools, Claude Code plugin, SSE wakeups, custom MCP prompts, and subagent token attenuation.',
      },
      {
        slug: 'approvals',
        summary: 'Tri-state authorization (200 Allow, 202 RequireProposal, 403 Deny), AEP-151 Operations, revision loops (needs_revision), multi-tenant policy.approve, and review queues.',
      },
      {
        slug: 'guardrails',
        summary: 'Runtime agent circuit breakers: global kill switch (active, propose_only, read_only, paused), per-agent velocity limits, Agent Activity feed, and one-click undo.',
      },
    ],
  },
  {
    heading: 'Automation and AI',
    items: [
      {
        slug: 'automation',
        summary: 'Synchronous before_* hooks, durable transactional outbox after_* and proposal hooks, typed Custom Actions, cron schedules, and zero-worker AI handlers.',
      },
      {
        slug: 'workers',
        summary: 'Language-agnostic Pull Workers (hbw_ outbound long-poll, no public port), HMAC-SHA256 signed HTTP webhooks, invocation_id deduplication, retries, and dead-letter replay.',
      },
      {
        slug: 'ai',
        summary: 'Brokered local-first AI service (Ollama, LM Studio, or cloud) with fast, smart, and vision tiers, OpenAI-compatible proxy (/v1/ai/openai/v1/), local_only privacy locks, and quotas.',
      },
    ],
  },
  {
    heading: 'Deploy and extend',
    items: [
      {
        slug: 'blueprints',
        summary: 'Declarative homestead.yaml Blueprints (homestead up, dev, apply, export), drift and security guards, static frontend hosting (--public-dir), and origin isolation.',
      },
      {
        slug: 'production',
        summary: 'Deploying Homestead to production behind Caddy, nginx, Cloudflare Tunnel, or Tailscale, plus Docker Compose, systemd, SQLite sizing, and a security checklist.',
      },
      {
        slug: 'backups',
        summary: 'Encrypted deduplicated snapshots (Argon2id and XChaCha20-Poly1305), emergency recovery keys, integrity verification, restore, and audit logs.',
      },
      {
        slug: 'rust-library',
        summary: 'Embed Homestead inside a Rust application via Homestead::builder, HomesteadHandle, in-process hooks and actions, and custom MCP extensions.',
      },
    ],
  },
  {
    heading: 'Recipes and reference',
    items: [
      {
        slug: 'recipes',
        summary: 'Ready-to-run patterns: multi-tenant SaaS workspace, agent approval queue in React, receipt OCR pipeline, public blog with private drafts, and nightly AI digest.',
      },
      {
        slug: 'reference/sdk',
        summary: 'Complete @myhomestead/sdk reference: createClient(), collections, CEL query builder, auth, proposals, operations, groups, grants, workers, blobs, and AI.',
      },
      {
        slug: 'reference/cli-and-yaml',
        summary: 'Complete CLI command reference (serve, dev, up, apply, query, explain, guardrails, backup) and full homestead.yaml v1 schema.',
      },
      {
        slug: 'reference/api-cel-mcp',
        summary: 'Complete reference for AEP REST endpoints, CEL variables and helper functions, and all 36 built-in MCP tools.',
      },
      {
        slug: 'troubleshooting',
        summary: 'Fixes for common setup, port, static hosting (/_/), HTTPS and passkey, agent 202, 403, and 503, Pull Worker, and local AI problems.',
      },
    ],
  },
];

const summaryBySlug = new Map();
for (const group of DOC_GROUPS) {
  for (const item of group.items) {
    summaryBySlug.set(item.slug, item.summary);
  }
}

async function collectMarkdownFiles(dir, relPrefix = '') {
  const entries = (await readdir(dir, { withFileTypes: true })).sort((a, b) =>
    a.name.localeCompare(b.name),
  );
  const files = [];
  for (const entry of entries) {
    const rel = relPrefix ? posix.join(relPrefix, entry.name) : entry.name;
    const abs = join(dir, entry.name);
    if (entry.isDirectory()) {
      files.push(...(await collectMarkdownFiles(abs, rel)));
    } else if (entry.isFile() && entry.name.endsWith('.md')) {
      files.push({ rel, abs });
    }
  }
  return files;
}

function resolveDocLink(currentSlug, href) {
  const [targetPath, anchor = ''] = href.split('#');
  const hash = anchor ? `#${anchor}` : '';
  const currentDir = currentSlug.includes('/') ? posix.dirname(currentSlug) : '.';
  const joined = posix.normalize(posix.join(currentDir, targetPath));

  // Links escaping docs/ point into the GitHub repository.
  if (joined.startsWith('../')) {
    const repoPath = joined.replace(/^(\.\.\/)+/, '');
    return { kind: 'repo', url: `${REPO_BLOB_BASE}/${repoPath}${hash}` };
  }

  if (joined.endsWith('.md')) {
    const slug = joined.replace(/\.md$/, '');
    return {
      kind: 'doc',
      starlightUrl: slug === 'index' ? `/docs/${hash}` : `/docs/${slug}/${hash}`,
      rawUrl: `${SITE_URL}/docs/${slug}.md${hash}`,
    };
  }

  return null;
}

function rewriteLinks(content, currentSlug, mode) {
  // Replace Markdown links outside fenced code blocks.
  const segments = content.split(/(```[\s\S]*?```)/g);
  return segments
    .map((seg, idx) => {
      if (idx % 2 === 1) return seg;
      return seg.replace(/\]\(([^)\s]+)\)/g, (match, href) => {
        if (/^(https?:\/\/|mailto:|#|\/)/.test(href)) return match;
        const resolved = resolveDocLink(currentSlug, href);
        if (!resolved) return match;
        if (resolved.kind === 'repo') return `](${resolved.url})`;
        return `](${mode === 'starlight' ? resolved.starlightUrl : resolved.rawUrl})`;
      });
    })
    .join('');
}

function convertGithubAlertsToAsides(content) {
  const lines = content.split('\n');
  const out = [];
  let inFence = false;

  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    if (/^```/.test(line.trim())) {
      inFence = !inFence;
      out.push(line);
      continue;
    }
    if (!inFence) {
      const alertMatch = line.match(/^>\s*\[!(NOTE|TIP|IMPORTANT|WARNING|CAUTION)\]\s*$/i);
      if (alertMatch) {
        const rawType = alertMatch[1].toUpperCase();
        const asideHeader =
          rawType === 'NOTE'
            ? ':::note'
            : rawType === 'TIP'
              ? ':::tip'
              : rawType === 'IMPORTANT'
                ? ':::note[Important]'
                : rawType === 'WARNING'
                  ? ':::caution'
                  : ':::danger';
        const body = [];
        let j = i + 1;
        while (j < lines.length && /^>\s?/.test(lines[j])) {
          body.push(lines[j].replace(/^>\s?/, ''));
          j++;
        }
        out.push(asideHeader, ...body, ':::');
        i = j - 1;
        continue;
      }
    }
    out.push(line);
  }
  return out.join('\n');
}

function escapeAttr(value) {
  return value.replace(/&/g, '&amp;').replace(/"/g, '&quot;');
}

function transformComponentsForStarlight(content) {
  const used = new Set();
  let out = content;

  // 1. <!-- tabs:start --> ... <!-- tabs:end --> (preserving list indentation when nested inside Steps)
  out = out.replace(
    /^([ \t]*)<!--\s*tabs:start(?:\s+syncKey="([^"]+)")?\s*-->\r?\n([\s\S]*?)^[ \t]*<!--\s*tabs:end\s*-->/gm,
    (_, indent, syncKey, inner) => {
      used.add('Tabs');
      used.add('TabItem');
      const dedented = indent
        ? inner
            .split('\n')
            .map((line) => (line.startsWith(indent) ? line.slice(indent.length) : line))
            .join('\n')
        : inner;
      const parts = dedented.trim().split(/^####\s+/m).filter((p) => p.trim().length > 0);
      const tabItems = parts.map((part) => {
        const nl = part.indexOf('\n');
        const label = (nl === -1 ? part : part.slice(0, nl)).trim().replace(/`/g, '');
        const body = (nl === -1 ? '' : part.slice(nl + 1)).trim();
        return `<TabItem label="${escapeAttr(label)}">\n\n${body}\n\n</TabItem>`;
      });
      const syncAttr = syncKey ? ` syncKey="${escapeAttr(syncKey)}"` : '';
      const rendered = `<Tabs${syncAttr}>\n${tabItems.join('\n')}\n</Tabs>`;
      if (!indent) return rendered;
      return rendered
        .split('\n')
        .map((line) => (line.length > 0 ? `${indent}${line}` : line))
        .join('\n');
    },
  );

  // 2. <!-- steps:start --> ... <!-- steps:end -->
  out = out.replace(
    /<!--\s*steps:start\s*-->([\s\S]*?)<!--\s*steps:end\s*-->/g,
    (_, inner) => {
      used.add('Steps');
      return `<Steps>\n\n${inner.trim()}\n\n</Steps>`;
    },
  );

  // 3. <!-- cards:start --> ... <!-- cards:end -->
  out = out.replace(
    /<!--\s*cards:start\s*-->([\s\S]*?)<!--\s*cards:end\s*-->/g,
    (_, inner) => {
      used.add('CardGrid');
      used.add('LinkCard');
      const cards = [];
      for (const rawLine of inner.trim().split('\n')) {
        const line = rawLine.trim();
        if (!line) continue;
        const m = line.match(/^-\s+\[([^\]]+)\]\(([^)]+)\)(?:(?::\s+|\s+[—–-]\s+)(.+))?$/);
        if (!m) continue;
        const [, title, href, desc = ''] = m;
        const cleanTitle = title.replace(/`/g, '').trim();
        const cleanDesc = desc.replace(/`/g, '').trim();
        const descAttr = cleanDesc ? ` description="${escapeAttr(cleanDesc)}"` : '';
        cards.push(`  <LinkCard title="${escapeAttr(cleanTitle)}"${descAttr} href="${escapeAttr(href)}" />`);
      }
      return `<CardGrid>\n${cards.join('\n')}\n</CardGrid>`;
    },
  );

  return { content: out, usedComponents: [...used] };
}

function stripDirectiveComments(content) {
  return content
    .replace(/^[ \t]*<!--\s*(?:tabs|steps|cards):(?:start(?:\s+syncKey="[^"]+")?|end)\s*-->\r?\n?/gm, '')
    .replace(/\n{3,}/g, '\n\n');
}

const docsBySlug = new Map();
const mdFiles = await collectMarkdownFiles(docsRoot);

for (const { rel, abs } of mdFiles) {
  const slug = rel.replace(/\.md$/, '');
  const source = await readFile(abs, 'utf8');
  const title = source.match(/^#\s+(.+)$/m)?.[1]?.trim() ?? slug;
  const description = summaryBySlug.get(slug);

  // Starlight MDX output
  const linkedForStarlight = rewriteLinks(source, slug, 'starlight').replace(/^#\s+.+\n+/, '');
  const withAsides = convertGithubAlertsToAsides(linkedForStarlight);
  const { content: starlightBody, usedComponents } = transformComponentsForStarlight(withAsides);

  const canonicalDocUrl = slug === 'index' ? `${SITE_URL}/docs/` : `${SITE_URL}/docs/${slug}/`;
  const rawMdHref = `/docs/${slug}.md`;
  const jsonLd = JSON.stringify({
    '@context': 'https://schema.org',
    '@type': 'TechArticle',
    headline: title,
    description: description ?? title,
    url: canonicalDocUrl,
    isPartOf: {
      '@type': 'WebSite',
      name: 'Homestead',
      url: SITE_URL,
    },
  });

  const frontmatterLines = [
    '---',
    `title: ${JSON.stringify(title)}`,
  ];
  if (description) {
    frontmatterLines.push(`description: ${JSON.stringify(description)}`);
  }
  frontmatterLines.push(`editUrl: ${JSON.stringify(`https://github.com/myhomestead/homestead/edit/main/docs/${rel}`)}`);
  frontmatterLines.push('head:');
  frontmatterLines.push('  - tag: link');
  frontmatterLines.push('    attrs:');
  frontmatterLines.push('      rel: alternate');
  frontmatterLines.push('      type: text/markdown');
  frontmatterLines.push(`      href: ${JSON.stringify(rawMdHref)}`);
  frontmatterLines.push(`      title: ${JSON.stringify(`${title} (Markdown)`)}`);
  frontmatterLines.push('  - tag: script');
  frontmatterLines.push('    attrs:');
  frontmatterLines.push('      type: application/ld+json');
  frontmatterLines.push(`    content: ${JSON.stringify(jsonLd)}`);
  frontmatterLines.push('---');

  const imports =
    usedComponents.length > 0
      ? `\nimport { ${usedComponents.join(', ')} } from '@astrojs/starlight/components';\n`
      : '';

  const starlightDest = join(starlightOutput, `${slug}.mdx`);
  await mkdir(dirname(starlightDest), { recursive: true });
  await writeFile(starlightDest, `${frontmatterLines.join('\n')}\n${imports}\n${starlightBody.trim()}\n`);

  // Raw Markdown output (clean, zero JSX, for Copy as Markdown & LLMs)
  const rawMarkdown = stripDirectiveComments(rewriteLinks(source, slug, 'raw')).trim() + '\n';
  const rawDest = join(publicDocsOutput, `${slug}.md`);
  await mkdir(dirname(rawDest), { recursive: true });
  await writeFile(rawDest, rawMarkdown);

  docsBySlug.set(slug, { slug, title, rawMarkdown });
}

// Write root agent homepage at /index.md
const rootIndexMd = `# Homestead

> Open-source, self-hosted Backend-as-a-Service (BaaS) in a single Rust binary backed by one SQLite database, built for web apps, mobile apps, and AI agents.

## Start here
- [LLM documentation index](${SITE_URL}/llms.txt)
- [Complete single-file documentation](${SITE_URL}/llms-full.txt)
- [Welcome](${SITE_URL}/docs/index.md) and [Quickstart](${SITE_URL}/docs/quickstart.md)
- [Expense approval agent tutorial](${SITE_URL}/docs/tutorial.md)
- [JavaScript and TypeScript SDK](${SITE_URL}/docs/reference/sdk.md), [CLI and homestead.yaml](${SITE_URL}/docs/reference/cli-and-yaml.md), and [CEL, MCP, and REST API](${SITE_URL}/docs/reference/api-cel-mcp.md)
- [GitHub repository](https://github.com/myhomestead/homestead)
`;
await writeFile(join(publicRoot, 'index.md'), rootIndexMd);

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
  if (lines.length > 1) {
    llmsSections.push(lines.join('\n'));
  }
}

const uncategorized = [...docsBySlug.values()].filter((d) => !orderedSlugs.includes(d.slug));
if (uncategorized.length > 0) {
  const lines = ['## Additional reference'];
  for (const doc of uncategorized) {
    orderedSlugs.push(doc.slug);
    lines.push(`- [${doc.title}](${SITE_URL}/docs/${doc.slug}.md)`);
  }
  llmsSections.push(lines.join('\n'));
}

const llmsTxt = `# Homestead

> Open-source, self-hosted Backend-as-a-Service (BaaS) in a single Rust binary backed by one SQLite database, built for web apps, mobile apps, and AI agents. Define collections, policies, hooks, schedules, and static frontends in \`homestead.yaml\` or over HTTP to get an AEP REST API, live OpenAPI 3.1, a JavaScript and TypeScript SDK, real-time SSE, Auth v2, tri-state CEL permissions with field redaction, human-in-the-loop proposals (with revision loops, one-click undo, multi-tenant approvals, and runtime guardrails), Pull Workers, zero-worker AI hooks and schedules, an OpenAI-compatible AI proxy, and a native OAuth 2.1 Streamable HTTP MCP server.

## Quick facts for agents
- Default local endpoints: Admin Console \`http://localhost:8787/\` (or \`/_/\` when hosting a frontend at \`/\`), AEP REST \`http://localhost:8787/v1/\`, OpenAPI 3.1 \`http://localhost:8787/v1/openapi.json\`, OpenAI proxy \`http://localhost:8787/v1/ai/openai/v1/\`, and Streamable HTTP MCP \`http://localhost:8787/mcp\`.
- Declarative setup: run \`homestead dev --open --typegen src/homestead.d.ts\` or \`homestead up <dir|github:owner/repo>\` with \`homestead.yaml\`.
- Connect Claude Code over MCP: \`claude mcp add --transport http homestead http://localhost:8787/mcp\`
- Install the Claude Code plugin (MCP and skill): \`/plugin marketplace add myhomestead/homestead\` then \`/plugin install homestead@homestead\`.
- Live project context and types: \`homestead context\`, \`homestead typegen --out src/homestead.d.ts\`, and \`homestead explain --verb update --resource <path>\`.
- Tri-state writes: mutating calls return \`200 OK\` (committed), \`202 Accepted\` (AEP-151 Operation and pending Proposal, checked with \`hs.isOperation(res)\` or \`{ wait: true }\`), or \`403 Forbidden\`. Reviewers can also call \`requestChanges\` (moving proposals to \`needs_revision\` for \`revise_proposal\`), call \`undo\`, or run \`homestead guardrails set --mode active|propose_only|read_only|paused\`.
- Policy JSON shape: \`{ default_posture, read, create, update, delete, approve, fields }\` where \`fields.<name>\` and \`approve.{allow,deny}\` are top-level keys.
- Complete single-file documentation bundle: [llms-full.txt](${SITE_URL}/llms-full.txt)

${llmsSections.join('\n\n')}

## Comparisons and repository
- [Homestead vs. PocketBase](${SITE_URL}/compare/pocketbase/): Single-binary SQLite BaaS comparison covering native MCP, tri-state CEL, and Pull Workers.
- [Homestead vs. Supabase](${SITE_URL}/compare/supabase/): Self-hosted single-binary SQLite compared with a managed Postgres stack.
- [Human-in-the-loop MCP server](${SITE_URL}/compare/human-in-the-loop-mcp/): Database-enforced agent approvals compared with DIY MCP wrappers.
- [GitHub repository](https://github.com/myhomestead/homestead): Source code, runnable examples, CLI, SDK, and Claude Code plugin.
`;

await writeFile(join(publicRoot, 'llms.txt'), llmsTxt);

// Build llms-full.txt (complete concatenated Markdown documentation).
const fullChunks = [
  `# Homestead complete documentation\n\n> Canonical index: ${SITE_URL}/llms.txt\n> Source repository: https://github.com/myhomestead/homestead\n`,
];

for (const slug of orderedSlugs) {
  const doc = docsBySlug.get(slug);
  if (!doc) continue;
  fullChunks.push(
    `---\n<!-- Source: ${SITE_URL}/docs/${slug}.md -->\n\n${doc.rawMarkdown.trim()}\n`,
  );
}

await writeFile(join(publicRoot, 'llms-full.txt'), fullChunks.join('\n'));
console.log(`Synced ${docsBySlug.size} docs pages to Starlight MDX, public/docs/*.md, llms.txt, and llms-full.txt.`);
