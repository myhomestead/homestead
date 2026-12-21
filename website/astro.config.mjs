import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';

export default defineConfig({
  site: 'https://myhomestead.dev',
  integrations: [starlight({
    title: 'Homestead',
    customCss: ['./src/styles/docs.css'],
    social: [{ icon: 'github', label: 'GitHub', href: 'https://github.com/myhomestead/homestead' }],
    sidebar: [
      { label: 'Start here', items: [{ label: 'Getting started', slug: 'docs/getting-started' }, { label: 'Architecture', slug: 'docs/architecture' }] },
      { label: 'Build with Homestead', items: [{ label: 'API & JavaScript SDK', slug: 'docs/aep-client-sdk' }, { label: 'Authentication', slug: 'docs/auth-v2' }, { label: 'Permissions', slug: 'docs/permissions-v2' }, { label: 'Hooks & actions', slug: 'docs/hooks-and-actions' }, { label: 'Rust library', slug: 'docs/library-api' }] },
      { label: 'Agents & AI', items: [{ label: 'AI agents & MCP', slug: 'docs/agents' }, { label: 'Access & proposals', slug: 'docs/access-and-proposals' }, { label: 'AI service', slug: 'docs/app-ai-service' }] },
      { label: 'Operate', items: [{ label: 'Backups & recovery', slug: 'docs/backups' }, { label: 'Troubleshooting', slug: 'docs/troubleshooting' }] },
    ],
  })],
});
