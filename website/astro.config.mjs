import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';

export default defineConfig({
  site: 'https://myhomestead.dev',
  redirects: {
    '/docs/getting-started': '/docs/quickstart/',
    '/docs/blueprints-and-static-hosting': '/docs/blueprints/',
    '/docs/expense-approval-agent': '/docs/tutorial/',
    '/docs/architecture': '/docs/how-it-works/',
    '/docs/aep-client-sdk': '/docs/reference/sdk/',
    '/docs/auth-v2': '/docs/authentication/',
    '/docs/permissions-v2': '/docs/permissions/',
    '/docs/hooks-and-actions': '/docs/automation/',
    '/docs/library-api': '/docs/rust-library/',
    '/docs/access-and-proposals': '/docs/approvals/',
    '/docs/app-ai-service': '/docs/ai/',
  },
  integrations: [starlight({
    title: 'Homestead',
    description: 'Open-source, self-hosted Backend-as-a-Service built for apps and AI agents with SQLite, MCP, CEL permissions, and human-in-the-loop approvals.',
    head: [
      { tag: 'link', attrs: { rel: 'alternate', type: 'text/markdown', href: '/llms.txt', title: 'Homestead documentation for LLMs' } },
      { tag: 'meta', attrs: { property: 'og:image', content: 'https://myhomestead.dev/og-card.png' } },
      { tag: 'meta', attrs: { property: 'og:image:width', content: '1200' } },
      { tag: 'meta', attrs: { property: 'og:image:height', content: '630' } },
      { tag: 'meta', attrs: { name: 'twitter:card', content: 'summary_large_image' } },
      { tag: 'meta', attrs: { name: 'twitter:image', content: 'https://myhomestead.dev/og-card.png' } },
    ],
    components: {
      PageTitle: './src/components/starlight/PageTitle.astro',
    },
    customCss: ['./src/styles/docs.css'],
    social: [{ icon: 'github', label: 'GitHub', href: 'https://github.com/myhomestead/homestead' }],
    editLink: {
      baseUrl: 'https://github.com/myhomestead/homestead/edit/main/',
    },
    sidebar: [
      {
        label: 'Start Here',
        items: [
          { label: 'Welcome', slug: 'docs' },
          { label: 'Quickstart', slug: 'docs/quickstart' },
          { label: 'Tutorial: Expense Agent', slug: 'docs/tutorial' },
          { label: 'How Homestead works', slug: 'docs/how-it-works' },
        ],
      },
      {
        label: 'Data, Auth & Permissions',
        items: [
          { label: 'Collections, relations & files', slug: 'docs/collections' },
          { label: 'Querying, search & realtime', slug: 'docs/querying-and-realtime' },
          { label: 'Authentication & tokens', slug: 'docs/authentication' },
          { label: 'Permissions & multi-tenancy', slug: 'docs/permissions' },
        ],
      },
      {
        label: 'AI Agents & Approvals',
        items: [
          { label: 'AI agents & MCP', slug: 'docs/agents' },
          { label: 'Human-in-the-loop approvals', slug: 'docs/approvals' },
          { label: 'Guardrails, kill switch & undo', slug: 'docs/guardrails' },
        ],
      },
      {
        label: 'Automation & AI',
        items: [
          { label: 'Hooks, actions & schedules', slug: 'docs/automation' },
          { label: 'Pull Workers & webhooks', slug: 'docs/workers' },
          { label: 'Brokered AI & OpenAI proxy', slug: 'docs/ai' },
        ],
      },
      {
        label: 'Deploy & Extend',
        items: [
          { label: 'Blueprints & static hosting', slug: 'docs/blueprints' },
          { label: 'Going to production', slug: 'docs/production' },
          { label: 'Backups & recovery', slug: 'docs/backups' },
          { label: 'Embedding in Rust', slug: 'docs/rust-library' },
        ],
      },
      {
        label: 'Recipes & Reference',
        items: [
          { label: 'Recipes & cookbook', slug: 'docs/recipes' },
          { label: 'JS / TS SDK reference', slug: 'docs/reference/sdk' },
          { label: 'CLI & homestead.yaml', slug: 'docs/reference/cli-and-yaml' },
          { label: 'CEL, MCP & REST API', slug: 'docs/reference/api-cel-mcp' },
          { label: 'Troubleshooting & FAQ', slug: 'docs/troubleshooting' },
        ],
      },
    ],
  })],
});
