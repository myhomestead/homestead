// Lightweight Cloudflare Worker wrapping static Astro/Starlight assets in ./dist.
// Adds Agent Experience (AX) HTTP standards:
// - Accept: text/markdown content negotiation on `/` and `/docs/**`
// - Explicit UTF-8 Content-Type on `.md` and `/llms*.txt`
// - RFC 8288 Link headers advertising Markdown twins and `/llms.txt`
// - Clean Markdown 404 responses when an agent requests `Accept: text/markdown` or `.md`

function wantsMarkdown(request) {
  const accept = (request.headers.get('accept') || '').toLowerCase();
  if (!accept.includes('text/markdown')) return false;
  // Honor explicit text/markdown unless text/html clearly has higher priority (browser default).
  const mdMatch = accept.match(/text\/markdown(?:;[^,]*q=([0-9.]+))?/);
  const htmlMatch = accept.match(/text\/html(?:;[^,]*q=([0-9.]+))?/);
  const mdQ = mdMatch && mdMatch[1] ? parseFloat(mdMatch[1]) : 1.0;
  const htmlQ = htmlMatch ? (htmlMatch[1] ? parseFloat(htmlMatch[1]) : 1.0) : 0;
  return mdQ >= htmlQ;
}

function markdownPathFor(pathname) {
  if (pathname === '/' || pathname === '/index.html') return '/index.md';
  if (pathname === '/docs' || pathname === '/docs/' || pathname === '/docs/index.html') {
    return '/docs/index.md';
  }
  if (pathname.startsWith('/docs/') && !pathname.endsWith('.md')) {
    const clean = pathname.replace(/\/index\.html$/, '').replace(/\/+$/, '');
    return `${clean}.md`;
  }
  return null;
}

function withHeaders(response, extra) {
  const headers = new Headers(response.headers);
  for (const [k, v] of Object.entries(extra)) {
    headers.set(k, v);
  }
  return new Response(response.body, {
    status: response.status,
    statusText: response.statusText,
    headers,
  });
}

export default {
  async fetch(request, env) {
    const url = new URL(request.url);
    const { pathname } = url;
    const isGetOrHead = request.method === 'GET' || request.method === 'HEAD';

    // 1. Content negotiation: serve Markdown twin when caller requests `Accept: text/markdown`.
    if (isGetOrHead && wantsMarkdown(request)) {
      const mdPath = markdownPathFor(pathname);
      if (mdPath) {
        const mdUrl = new URL(mdPath, url);
        const mdRes = await env.ASSETS.fetch(new Request(mdUrl, request));
        if (mdRes.ok) {
          return withHeaders(mdRes, {
            'Content-Type': 'text/markdown; charset=utf-8',
            Vary: 'Accept',
            Link: `<${url.origin}${pathname}>; rel="canonical", <${url.origin}/llms.txt>; rel="describedby"; type="text/markdown"`,
          });
        }
      }
    }

    // 2. Fetch static asset (handles HTML, redirects, .md, llms.txt, assets).
    const res = await env.ASSETS.fetch(request);

    // 3. Markdown 404 for agents requesting Markdown on unknown URLs.
    if (res.status === 404 && isGetOrHead && (wantsMarkdown(request) || pathname.endsWith('.md'))) {
      const body = `# 404 Not Found\n\nNo documentation page exists at \`${pathname}\`.\n\n- Documentation index for agents: ${url.origin}/llms.txt\n- Complete single-file docs: ${url.origin}/llms-full.txt\n- Docs home: ${url.origin}/docs/index.md\n`;
      return new Response(request.method === 'HEAD' ? null : body, {
        status: 404,
        headers: {
          'Content-Type': 'text/markdown; charset=utf-8',
          Vary: 'Accept',
        },
      });
    }

    // 4. Ensure UTF-8 charset on raw Markdown / llms*.txt files.
    if (res.ok && pathname.endsWith('.md')) {
      return withHeaders(res, {
        'Content-Type': 'text/markdown; charset=utf-8',
        Vary: 'Accept',
      });
    }
    if (res.ok && (pathname === '/llms.txt' || pathname === '/llms-full.txt')) {
      return withHeaders(res, {
        'Content-Type': 'text/plain; charset=utf-8',
      });
    }

    // 5. Advertise Markdown twins via RFC 8288 Link header on HTML pages.
    const mdTwin = markdownPathFor(pathname);
    if (res.ok && mdTwin && (res.headers.get('content-type') || '').includes('text/html')) {
      return withHeaders(res, {
        Vary: 'Accept',
        Link: `<${url.origin}${mdTwin}>; rel="alternate"; type="text/markdown", <${url.origin}/llms.txt>; rel="describedby"; type="text/markdown"`,
      });
    }

    return res;
  },
};
