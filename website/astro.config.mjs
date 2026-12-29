import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';

export default defineConfig({
  site: 'https://myhomestead.dev',
  integrations: [starlight({
    title: 'Homestead',
    description: 'Open source, self-hosted Backend-as-a-Service built for apps and AI agents with SQLite, MCP, CEL permissions, and human-in-the-loop approvals.',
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
    sidebar: [
      {
        label: 'Start here',
        items: [
          { label: 'Getting started', slug: 'docs/getting-started' },
          { label: 'Blueprints & static hosting', slug: 'docs/blueprints-and-static-hosting' },
          { label: '60s Expense Agent walkthrough', slug: 'docs/expense-approval-agent' },
          { label: 'Architecture', slug: 'docs/architecture' },
        ],
      },
      {
        label: 'Core Backend (BaaS)',
        items: [
          { label: 'API & JavaScript SDK', slug: 'docs/aep-client-sdk' },
          { label: 'Authentication', slug: 'docs/auth-v2' },
          { label: 'Permissions', slug: 'docs/permissions-v2' },
          { label: 'Hooks, actions & schedules', slug: 'docs/hooks-and-actions' },
          { label: 'Rust library', slug: 'docs/library-api' },
        ],
      },
      {
        label: 'Agents & AI',
        items: [
          { label: 'AI agents & MCP', slug: 'docs/agents' },
          { label: 'Access, proposals & guardrails', slug: 'docs/access-and-proposals' },
          { label: 'Brokered AI & OpenAI proxy', slug: 'docs/app-ai-service' },
        ],
      },
      {
        label: 'Operate',
        items: [
          { label: 'Backups & recovery', slug: 'docs/backups' },
          { label: 'Troubleshooting', slug: 'docs/troubleshooting' },
        ],
      },
    ],
  })],
});
