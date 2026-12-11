// Homestead App-Origin Service Worker.
//
// Caches the app's static shell (HTML, compiled TSX/JS, CSS, SDK, icons) using
// network-first with cache fallback so installed apps open and remain usable
// offline while always picking up live updates when connected.
//
// Security invariant: NEVER caches /v1/* API responses, /_homestead/enter,
// redirects, Authorization-bearing requests, or URLs containing tokens/tickets.

const CACHE_PREFIX = "homestead-app-shell-";
const CACHE_NAME = `${CACHE_PREFIX}v1`;

const PRECACHE_URLS = [
  "/_homestead/sdk.js",
  "/_homestead/ui.css",
  "/manifest.webmanifest",
  "/icon.svg",
];

const OFFLINE_HTML = `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>Offline — Your Homestead</title>
  <style>
    body { margin: 0; background: #F6F7F4; color: #1C2328; font: 16px/1.5 -apple-system, system-ui, sans-serif; }
    main { max-width: 28rem; margin: 16vh auto; padding: 0 1.5rem; text-align: center; }
    h1 { font-size: 1.45rem; margin: 0 0 0.6rem; }
    p { color: #5A6470; margin: 0 0 1.6rem; }
    button { font: inherit; font-weight: 600; color: #fff; background: #1F6F5C; border: 0; border-radius: 10px; padding: 0.8rem 1.8rem; min-height: 46px; cursor: pointer; }
  </style>
</head>
<body>
  <main>
    <h1>You're offline</h1>
    <p>This app hasn't been cached on this device yet. Open it once while connected to your Homestead, then it will work offline.</p>
    <button type="button" onclick="location.reload()">Try again</button>
  </main>
</body>
</html>`;

function isSensitiveUrl(url) {
  if (url.pathname.startsWith("/v1/")) return true;
  if (url.pathname === "/_homestead/enter") return true;
  if (url.pathname === "/sw.js" || url.pathname === "/_homestead/sw.js") return true;
  if (
    url.searchParams.has("access_token") ||
    url.searchParams.has("homestead_token") ||
    url.searchParams.has("ticket") ||
    url.searchParams.has("share")
  ) {
    return true;
  }
  return false;
}

function isCacheableResponse(res) {
  if (!res || !res.ok || res.status !== 200) return false;
  if (res.redirected) return false;
  if (res.type !== "basic") return false;
  const cc = (res.headers.get("cache-control") || "").toLowerCase();
  if (cc.includes("no-store")) return false;
  return true;
}

self.addEventListener("install", (event) => {
  event.waitUntil(
    caches
      .open(CACHE_NAME)
      .then((cache) =>
        Promise.allSettled(
          PRECACHE_URLS.map(async (u) => {
            const res = await fetch(u, { credentials: "same-origin" });
            if (isCacheableResponse(res)) {
              await cache.put(u, res);
            }
          }),
        ),
      )
      .catch(() => {})
      .then(() => self.skipWaiting()),
  );
});

self.addEventListener("activate", (event) => {
  event.waitUntil(
    caches
      .keys()
      .then((keys) =>
        Promise.all(
          keys
            .filter((k) => k.startsWith(CACHE_PREFIX) && k !== CACHE_NAME)
            .map((k) => caches.delete(k)),
        ),
      )
      .catch(() => {})
      .then(() => self.clients.claim()),
  );
});

self.addEventListener("message", (event) => {
  if (event.data && event.data.type === "HOMESTEAD_CLEAR_SHELL_CACHE") {
    event.waitUntil(caches.delete(CACHE_NAME).catch(() => {}));
  }
});

self.addEventListener("fetch", (event) => {
  const { request } = event;
  if (request.method !== "GET") return;
  if (request.headers.has("authorization")) return;

  const url = new URL(request.url);
  if (url.origin !== self.location.origin) return;
  if (isSensitiveUrl(url)) return;

  if (request.mode === "navigate") {
    const cacheKey = url.pathname || "/";
    event.respondWith(
      fetch(request)
        .then((res) => {
          if (isCacheableResponse(res)) {
            const copy = res.clone();
            caches.open(CACHE_NAME).then((cache) => cache.put(cacheKey, copy)).catch(() => {});
          }
          return res;
        })
        .catch(async () => {
          const cache = await caches.open(CACHE_NAME);
          const cached =
            (await cache.match(cacheKey)) ||
            (cacheKey !== "/" ? await cache.match("/") : null) ||
            (await cache.match("/index.html"));
          if (cached) return cached;
          return new Response(OFFLINE_HTML, {
            status: 503,
            headers: { "content-type": "text/html; charset=utf-8", "cache-control": "no-store" },
          });
        }),
    );
    return;
  }

  const assetKey = url.pathname + url.search;
  event.respondWith(
    fetch(request)
      .then((res) => {
        if (isCacheableResponse(res)) {
          const copy = res.clone();
          caches.open(CACHE_NAME).then((cache) => cache.put(assetKey, copy)).catch(() => {});
        }
        return res;
      })
      .catch(async () => {
        const cache = await caches.open(CACHE_NAME);
        const cached =
          (await cache.match(assetKey)) ||
          (url.search ? await cache.match(url.pathname) : null);
        if (cached) return cached;
        return new Response("Offline", {
          status: 503,
          headers: { "content-type": "text/plain; charset=utf-8", "cache-control": "no-store" },
        });
      }),
  );
});
