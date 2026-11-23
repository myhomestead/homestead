// Minimal Homestead service worker: makes the launcher installable as a PWA
// and shows a friendly message when the home computer is asleep or unreachable.
// Never caches /v1/* API responses or tokens.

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

self.addEventListener("install", () => {
  self.skipWaiting();
});

self.addEventListener("activate", (event) => {
  event.waitUntil(self.clients.claim());
});

self.addEventListener("fetch", (event) => {
  if (event.request.mode !== "navigate") return;
  const url = new URL(event.request.url);
  if (url.pathname.startsWith("/v1/")) return;
  event.respondWith(
    fetch(event.request).catch(
      () =>
        new Response(OFFLINE_HTML, {
          status: 503,
          headers: { "content-type": "text/html; charset=utf-8", "cache-control": "no-store" },
        }),
    ),
  );
});
