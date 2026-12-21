# Homestead website

The public site uses Astro and Starlight. The guides in `../docs/` are the source of truth; the site scripts generate Starlight pages from them before starting or building.

```sh
npm install
npm run dev
npm run build
```

Edit the source guides in `../docs/`, not the ignored generated copies. Restart the dev server after changing a guide to refresh its generated page.
