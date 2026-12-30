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
        label: 'Start here',
        items: [
          { label: 'Welcome', slug: 'docs' },
          { label: 'Quickstart', slug: 'docs/quickstart' },
          { label: 'Tutorial: Expense agent', slug: 'docs/tutorial' },
          { label: 'How Homestead works', slug: 'docs/how-it-works' },
        ],
      },
      {
        label: 'Data, auth, and permissions',
        items: [
          { label: 'Collections, relations, and files', slug: 'docs/collections' },
          { label: 'Querying, search, and realtime', slug: 'docs/querying-and-realtime' },
          { label: 'Authentication and tokens', slug: 'docs/authentication' },
          { label: 'Permissions and multi-tenancy', slug: 'docs/permissions' },
        ],
      },
      {
        label: 'AI agents and approvals',
        items: [
          { label: 'AI agents and MCP', slug: 'docs/agents' },
          { label: 'Human-in-the-loop approvals', slug: 'docs/approvals' },
          { label: 'Guardrails, kill switch, and undo', slug: 'docs/guardrails' },
        ],
      },
      {
        label: 'Automation and AI',
        items: [
          { label: 'Hooks, actions, and schedules', slug: 'docs/automation' },
          { label: 'Pull Workers and webhooks', slug: 'docs/workers' },
          { label: 'Brokered AI and OpenAI proxy', slug: 'docs/ai' },
        ],
      },
      {
        label: 'Deploy and extend',
        items: [
          { label: 'Blueprints and static hosting', slug: 'docs/blueprints' },
          { label: 'Going to production', slug: 'docs/production' },
          { label: 'Backups and recovery', slug: 'docs/backups' },
          { label: 'Embedding in Rust', slug: 'docs/rust-library' },
        ],
      },
      {
        label: 'Recipes and reference',
        items: [
          { label: 'Recipes and cookbook', slug: 'docs/recipes' },
          { label: 'JavaScript and TypeScript SDK', slug: 'docs/reference/sdk' },
          { label: 'CLI and homestead.yaml', slug: 'docs/reference/cli-and-yaml' },
          { label: 'CEL, MCP, and REST API', slug: 'docs/reference/api-cel-mcp' },
          { label: 'Troubleshooting and FAQ', slug: 'docs/troubleshooting' },
        ],
      },
    ],
  })],
});
