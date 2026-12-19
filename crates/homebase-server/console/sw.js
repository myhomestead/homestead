// Homestead Console & Launcher Service Worker.
//
// Caches the console shell (HTML, JS, CSS, icons) using network-first with
// cache fallback so the launcher can still open offline, and shows a friendly
// fallback if never cached.
//
// Security invariant: NEVER caches /v1/* API responses, /i/* invites, /oauth/*,
// /mcp, redirects, or Authorization-bearing requests.

const CACHE_PREFIX = "homestead-console-shell-";
const CACHE_NAME = `${CACHE_PREFIX}v1`;

const SHELL_PATHS = new Set([
  "/",
  "/index.html",
  "/console/app.js",
  "/console/style.css",
  "/manifest.webmanifest",
  "/icon.svg",
  "/apple-touch-icon.png",
  "/console/art/home-hearth.jpg",
  "/console/art/studio-atelier.jpg",
  "/console/art/welcome-doorway.jpg",
]);

const PRECACHE_URLS = [
  "/",
  "/console/app.js",
  "/console/style.css",
  "/manifest.webmanifest",
  "/icon.svg",
  "/apple-touch-icon.png",
];

const OFFLINE_HTML = `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>Your Homestead is resting</title>
  <style>
    body { margin: 0; background: #F6F7F4; color: #1C2328; font: 16px/1.5 -apple-system, system-ui, sans-serif; }
    main { max-width: 28rem; margin: 16vh auto; padding: 0 1.5rem; text-align: center; }
    h1 { font-size: 1.5rem; margin: 0 0 0.6rem; }
    p { color: #5A6470; margin: 0 0 1.6rem; }
    button { font: inherit; font-weight: 600; color: #fff; background: #1F6F5C; border: 0; border-radius: 10px; padding: 0.8rem 1.8rem; min-height: 46px; cursor: pointer; }
  </style>
</head>
<body>
  <main>
    <h1>Can't reach your Homestead right now</h1>
    <p>Make sure the computer running your Homestead is awake and connected to Wi-Fi, then try again.</p>
    <button type="button" onclick="location.reload()">Try again</button>
  </main>
</body>
</html>`;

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

self.addEventListener("fetch", (event) => {
  const { request } = event;
  if (request.method !== "GET") return;
  if (request.headers.has("authorization")) return;

  const url = new URL(request.url);
  if (url.origin !== self.location.origin) return;
  if (
    url.pathname.startsWith("/v1/") ||
    url.pathname.startsWith("/i/") ||
    url.pathname.startsWith("/oauth/") ||
    url.pathname.startsWith("/apps/") ||
    url.pathname === "/mcp" ||
    url.pathname === "/sw.js"
  ) {
    return;
  }

  if (request.mode === "navigate") {
    const cacheKey = url.pathname === "/index.html" ? "/" : url.pathname;
    event.respondWith(
      fetch(request)
        .then((res) => {
          if (SHELL_PATHS.has(url.pathname) && isCacheableResponse(res)) {
            const copy = res.clone();
            caches.open(CACHE_NAME).then((cache) => cache.put(cacheKey, copy)).catch(() => {});
          }
          return res;
        })
        .catch(async () => {
          if (SHELL_PATHS.has(url.pathname)) {
            const cache = await caches.open(CACHE_NAME);
            const cached = (await cache.match(cacheKey)) || (await cache.match("/"));
            if (cached) return cached;
          }
          return new Response(OFFLINE_HTML, {
            status: 503,
            headers: { "content-type": "text/html; charset=utf-8", "cache-control": "no-store" },
          });
        }),
    );
    return;
  }

  if (!SHELL_PATHS.has(url.pathname)) return;
  event.respondWith(
    fetch(request)
      .then((res) => {
        if (isCacheableResponse(res)) {
          const copy = res.clone();
          caches.open(CACHE_NAME).then((cache) => cache.put(url.pathname, copy)).catch(() => {});
        }
        return res;
      })
      .catch(async () => {
        const cache = await caches.open(CACHE_NAME);
        const cached = await cache.match(url.pathname);
        if (cached) return cached;
        return new Response("Offline", {
          status: 503,
          headers: { "content-type": "text/plain; charset=utf-8", "cache-control": "no-store" },
        });
      }),
  );
});
