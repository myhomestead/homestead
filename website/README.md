# Homestead website

The public site at [myhomestead.dev](https://myhomestead.dev) uses Astro and Starlight. The guides in `../docs/` are the source of truth; the site scripts generate Starlight pages from them before starting or building.

## Local development

```sh
npm install
npm run dev       # Astro dev server
npm run build     # syncs ../docs/ and builds static site into dist/
npm run preview   # preview the built site with Astro
npm run cf:preview # preview dist/ through the Cloudflare Workers runtime
```

Edit the source guides in `../docs/`, not the ignored generated copies. Restart the dev server after changing a guide to refresh its generated page.

## Deployment (Cloudflare Workers via GitHub Actions)

The site is hosted on Cloudflare as an **assets-only Worker** (`homestead` in [`wrangler.jsonc`](./wrangler.jsonc)) bound to the custom domain `myhomestead.dev`.

Pushes to `main` that modify `website/**`, `docs/**`, or `.github/workflows/website-deploy.yml` automatically build and deploy to `myhomestead.dev` via [`.github/workflows/website-deploy.yml`](../.github/workflows/website-deploy.yml) (also triggerable manually via `workflow_dispatch`).

### Required GitHub Actions secrets

Configure these under **Settings → Secrets and variables → Actions** in `myhomestead/homestead`:

- `CLOUDFLARE_API_TOKEN` — Cloudflare API token with:
  - **Account → Workers Scripts → Edit**
  - **Zone → Workers Routes → Edit** (scoped to the `myhomestead.dev` zone, required for the `custom_domain` route)
- `CLOUDFLARE_ACCOUNT_ID` — Your Cloudflare Account ID

### Cutover from `rambleraptor/homestead`

Previously `rambleraptor/homestead` deployed to the same `homestead` Worker via Cloudflare Workers Builds (Git integration). Disconnect the Workers Builds Git integration on the `homestead` Worker in the Cloudflare dashboard (**Workers & Pages → homestead → Settings → Build**) so pushes to `rambleraptor/homestead` do not overwrite deployments from this repository.

### Manual deploy

```sh
npm run cf:deploy
```
