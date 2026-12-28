import { test } from "node:test";
import assert from "node:assert/strict";
import {
  createClient,
  createMemoryOfflineStore,
  cel,
  evaluateCel,
  HomesteadError,
} from "../homestead.js";

function memoryStorage() {
  const m = new Map();
  return {
    getItem: (k) => (m.has(k) ? m.get(k) : null),
    setItem: (k, v) => m.set(k, String(v)),
    removeItem: (k) => m.delete(k),
  };
}

function fakeFetch(handler) {
  const calls = [];
  const fn = async (url, init = {}) => {
    calls.push({ url, ...init });
    const [status, body] =
      typeof handler === "function"
        ? await handler(url, init, calls.length - 1)
        : (handler.shift() ?? [200, {}]);
    return {
      status,
      ok: status >= 200 && status < 300,
      text: async () => (typeof body === "string" ? body : JSON.stringify(body)),
    };
  };
  fn.calls = calls;
  return fn;
}

test("createClient requires url and prefixes all requests & blob URLs", async () => {
  assert.throws(() => createClient({}), TypeError);

  const fetch = fakeFetch([
    [200, { results: [{ path: "recipes/rp1", title: "Pasta" }] }],
    [200, { results: [{ path: "documents/do1", collection: "documents", title: "Tax 2025" }] }],
    [200, { openapi: "3.1.0", paths: {} }],
  ]);
  const hs = createClient({
    url: "http://localhost:8787/",
    token: "hst_secret",
    fetch,
  });

  assert.equal(hs.hub, "http://localhost:8787");
  assert.equal(hs.token(), "hst_secret");
  assert.equal(
    hs.blobs.url("blobs/bl1"),
    "http://localhost:8787/v1/blobs/bl1:download?access_token=hst_secret",
  );

  const page = await hs.collection("recipes").list({
    where: (r) => r.meal_type.eq("dinner").and(r.servings.gte(4)),
    orderBy: "-create_time",
    pageSize: 25,
  });
  assert.equal(page.results.length, 1);
  assert.equal(
    fetch.calls[0].url,
    "http://localhost:8787/v1/recipes?filter=%28meal_type+%3D%3D+%22dinner%22%29+%26%26+%28servings+%3E%3D+4%29&order_by=-create_time&max_page_size=25",
  );
  assert.equal(fetch.calls[0].headers.authorization, "Bearer hst_secret");

  const hits = await hs.search("tax 2025", { collections: ["documents", "receipts"], limit: 5 });
  assert.equal(hits.length, 1);
  assert.equal(
    fetch.calls[1].url,
    "http://localhost:8787/v1/search?q=tax+2025&collection=documents%2Creceipts&max_page_size=5",
  );

  const spec = await hs.openapi();
  assert.equal(spec.openapi, "3.1.0");
  assert.equal(fetch.calls[2].url, "http://localhost:8787/v1/openapi.json");
});

test("createClient defaults url from browser location and supports cookie-mode writes", async () => {
  // Same-origin hosted app (`--public-dir` at `/`)
  const fetch = fakeFetch([
    [200, { results: [{ path: "posts/p1", title: "Hello" }] }],
    [200, { path: "waitlist/w1", email: "fan@example.com" }],
  ]);
  const sameOrigin = createClient({
    location: { protocol: "http:", host: "localhost:8787", origin: "http://localhost:8787" },
    fetch,
  });
  assert.equal(sameOrigin.hub, "http://localhost:8787");

  const page = await sameOrigin.collection("posts").list();
  assert.equal(page.results.length, 1);
  assert.equal(fetch.calls[0].url, "http://localhost:8787/v1/posts");
  assert.equal(fetch.calls[0].headers.authorization, undefined);

  await sameOrigin.collection("waitlist").create({ email: "fan@example.com" });
  assert.equal(fetch.calls[1].url, "http://localhost:8787/v1/waitlist");
  assert.equal(fetch.calls[1].headers["x-homestead-request"], "1");

  // Subdomain-isolated Blueprint app (`{slug}.apps.localhost` & `{slug}--domain`)
  const bpLocal = createClient({
    location: {
      protocol: "http:",
      host: "tasks.apps.localhost:8787",
      origin: "http://tasks.apps.localhost:8787",
    },
    fetch,
  });
  assert.equal(bpLocal.hub, "http://localhost:8787");

  const bpProd = createClient({
    location: {
      protocol: "https:",
      host: "tasks--myhomestead.example.com",
      origin: "https://tasks--myhomestead.example.com",
    },
    fetch,
  });
  assert.equal(bpProd.hub, "https://myhomestead.example.com");

  // Opaque / non-HTTP origin still throws TypeError
  assert.throws(() => createClient({ location: { origin: "null" }, fetch }), TypeError);
});

test("collection.iterate streams across AEP-158 page_token pages and honors limit", async () => {
  const fetch = fakeFetch([
    [200, { results: [{ path: "recipes/rp1" }, { path: "recipes/rp2" }], next_page_token: "p2" }],
    [200, { results: [{ path: "recipes/rp3" }, { path: "recipes/rp4" }] }],
  ]);
  const hs = createClient({ url: "http://localhost:8787", token: "t", fetch });

  const seen = [];
  for await (const rec of hs.collection("recipes").iterate({ pageSize: 2, limit: 3 })) {
    seen.push(rec.path);
  }
  assert.deepEqual(seen, ["recipes/rp1", "recipes/rp2", "recipes/rp3"]);
  assert.equal(fetch.calls.length, 2);
  assert.match(fetch.calls[1].url, /page_token=p2/);
});

test("collection.batchGet calls AEP-231 :batchGet and normalizes bare IDs", async () => {
  const fetch = fakeFetch([
    [200, { results: [{ path: "recipes/rp1" }, { path: "recipes/rp2" }] }],
  ]);
  const hs = createClient({ url: "http://localhost:8787", token: "t", fetch });

  const items = await hs.collection("recipes").batchGet(["recipes/rp1", "rp2"]);
  assert.equal(items.length, 2);
  assert.equal(fetch.calls[0].method, "POST");
  assert.equal(fetch.calls[0].url, "http://localhost:8787/v1/recipes:batchGet");
  assert.deepEqual(JSON.parse(fetch.calls[0].body), {
    paths: ["recipes/rp1", "recipes/rp2"],
  });
});

test("mutate performs AEP-134/154 ETag CAS loop and retries on 412", async () => {
  const fetch = fakeFetch([
    [200, { path: "recipes/rp1", servings: 2, etag: '"r1"' }],
    [412, { title: "Precondition failed", detail: "stale etag" }],
    [200, { path: "recipes/rp1", servings: 3, etag: '"r2"' }],
    [200, { path: "recipes/rp1", servings: 5, etag: '"r3"' }],
  ]);
  const hs = createClient({ url: "http://localhost:8787", token: "t", fetch });

  const updated = await hs.collection("recipes").mutate("rp1", (r) => ({
    servings: r.servings + 2,
    notes: null,
  }));
  assert.equal(updated.servings, 5);
  assert.equal(updated.etag, '"r3"');
  assert.equal(fetch.calls.length, 4);
  assert.equal(fetch.calls[1].headers["if-match"], '"r1"');
  assert.equal(fetch.calls[3].headers["if-match"], '"r2"');
  assert.deepEqual(JSON.parse(fetch.calls[3].body), { servings: 5, notes: null });
});

test("polymorphic AEP-122 path helpers route directly without repeating collection", async () => {
  const fetch = fakeFetch([
    [200, { path: "documents/do1", title: "W-2", etag: '"r1"' }],
    [200, { path: "documents/do1", title: "W-2 2025", etag: '"r2"' }],
    [200, { path: "documents/do1", delete_time: "2026-01-01T00:00:00Z" }],
    [200, { path: "documents/do1" }],
    [200, { results: [{ revision: 1 }, { revision: 2 }] }],
  ]);
  const hs = createClient({ url: "http://localhost:8787", token: "t", fetch });

  const doc = await hs.get("documents/do1");
  assert.equal(doc.title, "W-2");
  await hs.update("documents/do1", { title: "W-2 2025" }, { etag: '"r1"' });
  await hs.delete("documents/do1", { etag: '"r2"' });
  await hs.undelete("documents/do1");
  const revs = await hs.revisions("documents/do1");
  assert.equal(revs.results.length, 2);
  assert.equal(fetch.calls[2].headers["if-match"], '"r2"');
  assert.equal(fetch.calls[3].url, "http://localhost:8787/v1/documents/do1:undelete");
  assert.equal(fetch.calls[4].url, "http://localhost:8787/v1/documents/do1/revisions");
});

test("CEL builder compiles valid AEP-160 filters and evaluateCel runs offline", async () => {
  const expr = cel.and(
    cel.field("merchant").eq('Bob\'s "Best"'),
    cel.or(cel.field("total.amount").gt(100), cel.field("flagged").eq(true)),
    cel.field("purchase_time").gte(cel.timestamp("2026-01-01T00:00:00Z")),
    cel.field("archived_time").isNull(),
  );
  assert.equal(
    expr.toString(),
    '(merchant == "Bob\'s \\"Best\\"") && ((total.amount > 100) || (flagged == true)) && (purchase_time >= timestamp("2026-01-01T00:00:00Z")) && (archived_time == null)',
  );

  const matching = {
    merchant: 'Bob\'s "Best"',
    total: { amount: 150 },
    flagged: false,
    purchase_time: "2026-06-15T12:00:00Z",
  };
  const tooOld = { ...matching, purchase_time: "2025-12-31T23:59:59Z" };
  const tooCheap = { ...matching, total: { amount: 50 } };
  const flaggedCheap = { ...tooCheap, flagged: true };

  assert.equal(evaluateCel(expr, matching), true);
  assert.equal(evaluateCel(expr, tooOld), false);
  assert.equal(evaluateCel(expr, tooCheap), false);
  assert.equal(evaluateCel(expr, flaggedCheap), true);
  assert.equal(evaluateCel(cel.not(cel.field("flagged").eq(true)), matching), true);

  // Verify offline cache filtering uses full CEL evaluator!
  const store = createMemoryOfflineStore();
  let online = true;
  const fetch = fakeFetch(async () => {
    if (!online) throw new TypeError("Failed to fetch");
    return [
      200,
      {
        results: [
          { path: "receipts/rc1", merchant: "Costco", total: { amount: 240 }, purchase_time: "2026-05-01T00:00:00Z" },
          { path: "receipts/rc2", merchant: "Trader Joes", total: { amount: 45 }, purchase_time: "2026-05-02T00:00:00Z" },
          { path: "receipts/rc3", merchant: "Costco", total: { amount: 80 }, purchase_time: "2025-05-01T00:00:00Z" },
        ],
      },
    ];
  });
  const hs = createClient({
    url: "http://localhost:8787",
    token: "t",
    fetch,
    offline: true,
    offlineStore: store,
  });
  // Prime offline cache while online
  await hs.collection("receipts").list();
  online = false;
  // Query offline with rich CEL comparisons (>, timestamp, &&)
  const offlineFiltered = await hs.collection("receipts").list({
    where: (r) =>
      r.merchant
        .eq("Costco")
        .and(r.total.amount.gt(100))
        .and(r.purchase_time.gte(cel.timestamp("2026-01-01T00:00:00Z"))),
  });
  assert.deepEqual(
    offlineFiltered.results.map((r) => r.path),
    ["receipts/rc1"],
  );

  // Richer CEL operators: contains, startsWith, endsWith, in, has()
  const richExpr = cel.and(
    cel.field("merchant").startsWith("Cost"),
    cel.field("merchant").endsWith("co"),
    cel.field("merchant").contains("stc"),
    cel.field("status").in(["open", "pending"]),
    cel.in("bulk", cel.field("tags")),
    cel.field("tags").contains("groceries"),
    cel.has("total.amount"),
    cel.not(cel.has("archived_time")),
  );
  assert.equal(
    richExpr.toString(),
    '(merchant.startsWith("Cost")) && (merchant.endsWith("co")) && (merchant.contains("stc")) && (status in ["open", "pending"]) && ("bulk" in tags) && (tags.contains("groceries")) && (has(total.amount)) && (!(has(archived_time)))',
  );
  const richDoc = {
    merchant: "Costco",
    status: "open",
    tags: ["groceries", "bulk"],
    total: { amount: 240 },
    meta: { store_id: "42" },
  };
  assert.equal(evaluateCel(richExpr, richDoc), true);
  assert.equal(evaluateCel(cel.in("store_id", "meta"), richDoc), true);
  assert.equal(evaluateCel(cel.in("missing", "meta"), richDoc), false);
  assert.equal(evaluateCel('tags.contains("groc")', richDoc), false);
  assert.equal(evaluateCel('!(status in ["open", "pending"])', { merchant: "NoStatus" }), false);
  assert.equal(evaluateCel('!(status in ["open", "pending"])', { status: "closed" }), true);
  assert.equal(evaluateCel('merchant.startsWith(\'Cost\')', richDoc), true);
});

test("OAuth 2.1 PKCE registers client, exchanges code, and single-flight refreshes on 401", async () => {
  const storage = memoryStorage();
  let refreshCount = 0;
  let assignedUrl = null;
  const fetch = fakeFetch(async (url, init) => {
    if (url.endsWith("/oauth/register")) {
      return [201, { client_id: "hoc_123" }];
    }
    if (url.endsWith("/oauth/token")) {
      const form = new URLSearchParams(init.body);
      if (form.get("grant_type") === "authorization_code") {
        assert.equal(form.get("client_id"), "hoc_123");
        assert.ok(form.get("code_verifier"));
        return [200, { access_token: "acc_1", refresh_token: "ref_1", expires_in: 3600 }];
      }
      if (form.get("grant_type") === "refresh_token") {
        refreshCount += 1;
        assert.equal(form.get("refresh_token"), "ref_1");
        return [200, { access_token: "acc_2", refresh_token: "ref_2", expires_in: 3600 }];
      }
    }
    if (url.endsWith("/oauth/revoke")) {
      return [200, {}];
    }
    if (url.endsWith("/v1/recipes")) {
      if (init.headers.authorization === "Bearer acc_1") {
        return [401, { title: "Unauthenticated", detail: "expired" }];
      }
      if (init.headers.authorization === "Bearer acc_2") {
        return [200, { results: [{ path: "recipes/rp1" }] }];
      }
    }
    return [404, {}];
  });

  const hs = createClient({
    url: "https://ellis.example.com",
    fetch,
    auth: {
      mode: "oauth",
      clientName: "Kitchen SPA",
      redirectUri: "http://localhost:5173/callback",
      storage,
      location: { assign: (u) => { assignedUrl = u; } },
    },
  });

  assert.equal(hs.auth.isSignedIn(), false);
  const { url, state } = await hs.auth.signIn();
  assert.equal(assignedUrl, url);
  assert.match(url, /code_challenge_method=S256/);
  assert.match(url, /client_id=hoc_123/);

  await hs.auth.handleCallback(`http://localhost:5173/callback?code=authcode_99&state=${encodeURIComponent(state)}`);
  assert.equal(hs.auth.isSignedIn(), true);
  assert.equal(hs.token(), "acc_1");

  // Two concurrent requests hit 401 -> single-flight refresh runs ONLY ONCE -> both succeed!
  const [a, b] = await Promise.all([
    hs.collection("recipes").list(),
    hs.collection("recipes").list(),
  ]);
  assert.equal(refreshCount, 1);
  assert.equal(hs.token(), "acc_2");
  assert.equal(a.results[0].path, "recipes/rp1");
  assert.equal(b.results[0].path, "recipes/rp1");

  await hs.auth.signOut();
  assert.equal(hs.auth.isSignedIn(), false);
});

test("hs.schemas manages dynamic collections via /v1/types/{name}", async () => {
  const fetch = fakeFetch([
    [200, { name: "notes", type_name: "note", id_prefix: "no", fields: [{ name: "title", kind: "string" }] }],
    [200, { name: "notes", type_name: "note", id_prefix: "no", description: "Updated", fields: [{ name: "title", kind: "string" }] }],
    [200, { deleted: true, name: "notes" }],
  ]);
  const hs = createClient({ url: "http://localhost:8787", token: "t", fetch });

  const got = await hs.schemas.get("notes");
  assert.equal(got.name, "notes");
  const updated = await hs.schemas.update("notes", { description: "Updated" });
  assert.equal(updated.description, "Updated");
  const del = await hs.schemas.delete("notes", { force: true });
  assert.equal(del.deleted, true);

  assert.equal(fetch.calls[0].url, "http://localhost:8787/v1/types/notes");
  assert.equal(fetch.calls[1].method, "PATCH");
  assert.equal(fetch.calls[1].url, "http://localhost:8787/v1/types/notes");
  assert.equal(fetch.calls[2].method, "DELETE");
  assert.equal(fetch.calls[2].url, "http://localhost:8787/v1/types/notes?force=true");
});

test("expand works online, warms offline cache, and hydrates included records offline", async () => {
  let online = true;
  const fetch = fakeFetch(async (url, init) => {
    if (!online) throw new TypeError("Failed to fetch");
    if (url.includes("/v1/notes?expand=")) {
      return [
        200,
        {
          results: [
            { path: "notes/nt-1", id: "nt-1", title: "Deck", author: "people/alex", receipt: "receipts/rc-1" },
          ],
          included: {
            "people/alex": { path: "people/alex", id: "alex", display_name: "Alex" },
            "receipts/rc-1": { path: "receipts/rc-1", id: "rc-1", merchant: "Acme", document: "documents/doc-1" },
            "documents/doc-1": { path: "documents/doc-1", id: "doc-1", title: "Invoice" },
          },
          links: {
            "notes/nt-1": [{ from_path: "notes/nt-1", relation: "from_document", to_path: "documents/doc-1" }],
          },
        },
      ];
    }
    if (url.endsWith("/v1/notes:batchGet")) {
      const body = JSON.parse(init.body);
      assert.deepEqual(body.paths, ["notes/nt-1"]);
      assert.equal(body.expand, "author,links:from_document");
      return [
        200,
        {
          results: [{ path: "notes/nt-1", id: "nt-1", title: "Deck", author: "people/alex", receipt: "receipts/rc-1" }],
          included: {
            "people/alex": { path: "people/alex", id: "alex", display_name: "Alex" },
          },
          links: {
            "notes/nt-1": [{ from_path: "notes/nt-1", relation: "from_document", to_path: "documents/doc-1" }],
          },
        },
      ];
    }
    return [404, {}];
  });

  const store = createMemoryOfflineStore();
  const hs = createClient({
    url: "http://localhost:8787",
    token: "t",
    fetch,
    offline: true,
    offlineStore: store,
  });

  // Online list with expand
  const page = await hs.collection("notes").list({ expand: ["author", "receipt.document", "links:from_document"] });
  assert.equal(page.results[0].author, "people/alex");
  assert.equal(page.included["people/alex"].display_name, "Alex");
  assert.equal(page.included["documents/doc-1"].title, "Invoice");
  assert.equal(page.links["notes/nt-1"][0].relation, "from_document");

  // Online get with expand routes through :batchGet
  const single = await hs.get("notes/nt-1", { expand: ["author", "links:from_document"] });
  assert.equal(single.record.path, "notes/nt-1");
  assert.equal(single.included["people/alex"].display_name, "Alex");
  assert.equal(single.links["notes/nt-1"].length, 1);

  // Drop offline: included records were auto-cached under their respective collections!
  online = false;
  const offlinePage = await hs.collection("notes").list({ expand: ["author", "receipt.document"] });
  assert.equal(offlinePage.results.length, 1);
  assert.equal(offlinePage.included["people/alex"].display_name, "Alex");
  assert.equal(offlinePage.included["receipts/rc-1"].merchant, "Acme");
  assert.equal(offlinePage.included["documents/doc-1"].title, "Invoice");

  const offlineSingle = await hs.collection("notes").get("nt-1", { expand: ["author"] });
  assert.equal(offlineSingle.record.path, "notes/nt-1");
  assert.equal(offlineSingle.included["people/alex"].display_name, "Alex");

  const offlineBatch = await hs.collection("notes").batchGet(["nt-1"], { expand: ["receipt.document"] });
  assert.equal(offlineBatch.results.length, 1);
  assert.equal(offlineBatch.included["documents/doc-1"].title, "Invoice");
});

test("hs.links CRUD and hs.blobs.url variant/format options", async () => {
  const fetch = fakeFetch([
    [200, { from_path: "notes/nt-1", relation: "from_document", to_path: "documents/doc-1" }],
    [200, { results: [{ from_path: "notes/nt-1", relation: "from_document", to_path: "documents/doc-1" }] }],
    [200, { deleted: true, from_path: "notes/nt-1", relation: "from_document", to_path: "documents/doc-1" }],
  ]);
  const hs = createClient({ url: "http://localhost:8787", token: "tok_123", fetch });

  const created = await hs.links.create("notes/nt-1", "from_document", "documents/doc-1");
  assert.equal(created.relation, "from_document");
  const list = await hs.links.list("notes/nt-1", { relation: "from_document", direction: "from" });
  assert.equal(list.length, 1);
  const removed = await hs.links.delete("notes/nt-1", "from_document", "documents/doc-1");
  assert.equal(removed.deleted, true);

  assert.equal(fetch.calls[0].method, "POST");
  assert.equal(fetch.calls[0].url, "http://localhost:8787/v1/links");
  assert.equal(fetch.calls[1].method, "GET");
  assert.match(fetch.calls[1].url, /\/v1\/links\?path=notes%2Fnt-1&relation=from_document&direction=from/);
  assert.equal(fetch.calls[2].method, "DELETE");
  assert.match(fetch.calls[2].url, /\/v1\/links\?from_path=notes%2Fnt-1&relation=from_document&to_path=documents%2Fdoc-1/);

  // Blob thumbnail / variant URL options
  assert.equal(
    hs.blobs.url("blobs/bl-1"),
    "http://localhost:8787/v1/blobs/bl-1:download?access_token=tok_123",
  );
  assert.equal(
    hs.blobs.url("bl-1", { variant: "thumb", format: "webp" }),
    "http://localhost:8787/v1/blobs/bl-1:download?access_token=tok_123&variant=thumb&format=webp",
  );
});

test("AEP-151 operations, proposals, Option B 202 return, isOperation, and { wait: true }", async () => {
  let pollCount = 0;
  let rejectPollCount = 0;
  const seen = [];

  const mockFetch = async (url, init = {}) => {
    const u = new URL(url);
    const method = (init.method || "GET").toUpperCase();
    const body = init.body ? JSON.parse(init.body) : null;
    seen.push({ method, path: u.pathname + u.search, body });

    if (method === "POST" && u.pathname === "/v1/tasks") {
      return new Response(
        JSON.stringify({
          path: "operations/op-1",
          id: "op-1",
          done: false,
          metadata: { kind: "proposal_approval", proposal: "proposals/pr-1" },
        }),
        { status: 202, headers: { "content-type": "application/json", location: "/v1/operations/op-1" } },
      );
    }
    if (method === "GET" && u.pathname === "/v1/operations/op-1") {
      pollCount += 1;
      const done = pollCount >= 2;
      return new Response(
        JSON.stringify({
          path: "operations/op-1",
          id: "op-1",
          done,
          metadata: { kind: "proposal_approval", proposal: "proposals/pr-1" },
          ...(done ? { response: { path: "tasks/tk-1", id: "tk-1", title: "Approved Task" } } : {}),
        }),
        { status: 200, headers: { "content-type": "application/json" } },
      );
    }
    if (method === "DELETE" && u.pathname === "/v1/tasks/tk-1") {
      return new Response(
        JSON.stringify({
          path: "operations/op-rej",
          id: "op-rej",
          done: false,
          metadata: { kind: "proposal_approval", proposal: "proposals/pr-rej" },
        }),
        { status: 202, headers: { "content-type": "application/json" } },
      );
    }
    if (method === "GET" && u.pathname === "/v1/operations/op-rej") {
      rejectPollCount += 1;
      return new Response(
        JSON.stringify({
          path: "operations/op-rej",
          id: "op-rej",
          done: true,
          metadata: { kind: "proposal_approval", proposal: "proposals/pr-rej" },
          error: { status: 403, title: "Proposal rejected", detail: "Keep this task" },
        }),
        { status: 200, headers: { "content-type": "application/json" } },
      );
    }
    if (method === "GET" && u.pathname === "/v1/operations") {
      return new Response(
        JSON.stringify({ results: [{ path: "operations/op-1", id: "op-1", done: false, metadata: {} }] }),
        { status: 200, headers: { "content-type": "application/json" } },
      );
    }
    if (method === "POST" && u.pathname === "/v1/operations/op-1:cancel") {
      return new Response(
        JSON.stringify({ path: "operations/op-1", id: "op-1", done: true, metadata: {}, error: { status: 499, title: "Cancelled" } }),
        { status: 200, headers: { "content-type": "application/json" } },
      );
    }
    if (method === "POST" && u.pathname === "/v1/proposals") {
      return new Response(
        JSON.stringify({ path: "operations/op-batch", id: "op-batch", done: false, metadata: { proposal: "proposals/pr-batch" } }),
        { status: 202, headers: { "content-type": "application/json" } },
      );
    }
    if (method === "GET" && u.pathname === "/v1/proposals") {
      if (u.searchParams.get("can_decide") === "true") {
        return new Response(
          JSON.stringify({ results: [{ path: "proposals/pr-batch", id: "pr-batch", status: "pending", approvers: ["users/bob"] }] }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      return new Response(
        JSON.stringify({ results: [{ path: "proposals/pr-batch", id: "pr-batch", status: "pending" }] }),
        { status: 200, headers: { "content-type": "application/json" } },
      );
    }
    if (method === "POST" && u.pathname === "/v1/proposals/pr-batch:approve") {
      return new Response(
        JSON.stringify({ proposal: { path: "proposals/pr-batch", status: "approved" }, operation: { path: "operations/op-batch", done: true } }),
        { status: 200, headers: { "content-type": "application/json" } },
      );
    }
    if (method === "POST" && u.pathname === "/v1/proposals/pr-batch:reject") {
      return new Response(
        JSON.stringify({ proposal: { path: "proposals/pr-batch", status: "rejected" }, operation: { path: "operations/op-batch", done: true } }),
        { status: 200, headers: { "content-type": "application/json" } },
      );
    }
    if (method === "POST" && u.pathname === "/v1/proposals/pr-batch:requestChanges") {
      const body = JSON.parse(init.body || "{}");
      return new Response(
        JSON.stringify({ proposal: { path: "proposals/pr-batch", status: "needs_revision", decision_note: body.note }, operation: { path: "operations/op-batch", done: false } }),
        { status: 200, headers: { "content-type": "application/json" } },
      );
    }
    if (method === "POST" && u.pathname === "/v1/proposals/pr-batch:revise") {
      return new Response(
        JSON.stringify({ proposal: { path: "proposals/pr-batch", status: "pending" }, operation: { path: "operations/op-batch", done: false } }),
        { status: 200, headers: { "content-type": "application/json" } },
      );
    }
    if (method === "POST" && u.pathname === "/v1/proposals/pr-batch:undo") {
      return new Response(
        JSON.stringify({ proposal: { path: "proposals/pr-batch", status: "approved", undone_by: "users/bob" }, undo: { deleted: 1, restored: 0 } }),
        { status: 200, headers: { "content-type": "application/json" } },
      );
    }
    return new Response(JSON.stringify({ title: "Not found", status: 404 }), { status: 404 });
  };

  const hs = createClient({ url: "http://localhost:8787", token: "tok_123", fetch: mockFetch });

  // Option B: 202 Accepted returns the Operation directly (no error thrown)
  const pending = await hs.collection("tasks").create({ title: "Needs approval" });
  assert.equal(hs.isOperation(pending), true);
  assert.equal(pending.path, "operations/op-1");
  assert.equal(pending.done, false);

  // { wait: true } polls until done and unwraps response
  pollCount = 0;
  const approvedTask = await hs.collection("tasks").create(
    { title: "Needs approval" },
    { wait: true, pollIntervalMs: 10 },
  );
  assert.equal(hs.isOperation(approvedTask), false);
  assert.equal(approvedTask.title, "Approved Task");
  assert.equal(pollCount, 2);

  // { wait: true } throws HomesteadError when proposal is rejected
  await assert.rejects(
    () => hs.collection("tasks").delete("tk-1", { wait: true, pollIntervalMs: 10 }),
    (err) => err instanceof HomesteadError && err.status === 403 && err.message.includes("Keep this task"),
  );
  assert.equal(rejectPollCount, 1);

  // hs.operations.* & hs.proposals.*
  const ops = await hs.operations.list({ done: false });
  assert.equal(ops.length, 1);
  const cancelled = await hs.operations.cancel("operations/op-1");
  assert.equal(cancelled.done, true);

  const batchOp = await hs.proposals.create({
    title: "Batch",
    approvers: ["users/bob"],
    changes: [{ op: "record_create", collection: "tasks", body: { title: "One" } }],
  });
  assert.equal(hs.isOperation(batchOp), true);
  const props = await hs.proposals.list({ status: "pending" });
  assert.equal(props.length, 1);
  const actionable = await hs.proposals.list({ status: "pending", canDecide: true });
  assert.deepEqual(actionable[0].approvers, ["users/bob"]);
  const reqChanges = await hs.proposals.requestChanges("pr-batch", "Split line items");
  assert.equal(reqChanges.proposal.status, "needs_revision");
  assert.equal(reqChanges.proposal.decision_note, "Split line items");
  const revised = await hs.proposals.revise("pr-batch", {
    changes: [{ op: "record_create", collection: "tasks", body: { title: "Revised" } }],
    note: "Updated",
  });
  assert.equal(revised.proposal.status, "pending");
  const approved = await hs.proposals.approve("proposals/pr-batch", { note: "LGTM" });
  assert.equal(approved.proposal.status, "approved");
  const undone = await hs.proposals.undo("pr-batch");
  assert.equal(undone.undo.deleted, 1);
  const rejected = await hs.proposals.reject("pr-batch", { reason: "No" });
  assert.equal(rejected.proposal.status, "rejected");
});

test("groups, grants, tokens.attenuate, and policies.explain SDK helpers", async () => {
  const seen = [];
  const mockFetch = async (url, init = {}) => {
    const u = new URL(String(url));
    const method = (init.method || "GET").toUpperCase();
    seen.push({ method, path: u.pathname + u.search, body: init.body ? JSON.parse(init.body) : null });
    if (method === "GET" && u.pathname === "/v1/groups") {
      return new Response(JSON.stringify({ results: [{ path: "groups/admins", id: "admins", display_name: "Admins" }] }), { status: 200 });
    }
    if (method === "POST" && u.pathname === "/v1/groups") {
      return new Response(JSON.stringify({ path: "groups/kids", id: "kids", display_name: "Kids" }), { status: 200 });
    }
    if (method === "POST" && u.pathname === "/v1/groups/kids/members") {
      return new Response(JSON.stringify({ group: "groups/kids", member: "people/leo", role: "member" }), { status: 200 });
    }
    if (method === "DELETE" && u.pathname === "/v1/groups/kids/members/people/leo") {
      return new Response(JSON.stringify({}), { status: 200 });
    }
    if (method === "POST" && u.pathname === "/v1/grants") {
      return new Response(JSON.stringify({ path: "grants/gr-1", id: "gr-1", subject: "*", resource: "notes/n1", verbs: ["*"], effect: "deny" }), { status: 200 });
    }
    if (method === "GET" && u.pathname === "/v1/notes/n1/grants") {
      return new Response(JSON.stringify({ results: [{ path: "grants/gr-1", id: "gr-1", effect: "deny" }] }), { status: 200 });
    }
    if (method === "DELETE" && u.pathname === "/v1/grants/gr-1") {
      return new Response(JSON.stringify({}), { status: 200 });
    }
    if (method === "POST" && u.pathname === "/v1/tokens:attenuate") {
      return new Response(JSON.stringify({ token: "hst_narrow", principal: "people/alex", scopes: ["notes:read"] }), { status: 200 });
    }
    if (method === "POST" && u.pathname === "/v1/policies:explain") {
      return new Response(JSON.stringify({ decision: "allow", sql_pushdown: true, redacted_fields: ["email"], trace: [] }), { status: 200 });
    }
    return new Response(JSON.stringify({ status: 404, title: "Not found" }), { status: 404 });
  };

  const hs = createClient({ url: "http://localhost:8787", token: "tok_admin", fetch: mockFetch });
  const groups = await hs.groups.list();
  assert.equal(groups.length, 1);
  const createdGroup = await hs.groups.create({ id: "kids", display_name: "Kids" });
  assert.equal(createdGroup.path, "groups/kids");
  await hs.groups.addMember("groups/kids", { member: "people/leo" });
  await hs.groups.removeMember("kids", "people/leo");

  const grant = await hs.grants.create({ subject: "*", resource: "notes/n1", verbs: ["*"], effect: "deny", condition: "actor.is_agent" });
  assert.equal(grant.id, "gr-1");
  const recGrants = await hs.grants.forRecord("notes/n1");
  assert.equal(recGrants.length, 1);
  await hs.grants.delete("grants/gr-1");

  const att = await hs.tokens.attenuate({ scopes: ["notes:read"], ttl_seconds: 300 });
  assert.equal(att.token, "hst_narrow");

  const exp = await hs.policies.explain({ actor: "people/sam", verb: "read", resource: "people/alex" });
  assert.equal(exp.decision, "allow");
  assert.deepEqual(exp.redacted_fields, ["email"]);
  assert.equal(seen.length, 9);
});

test("watch() streams SSE changes:stream, parses split frames, resumes with Last-Event-ID, and falls back to poll", async () => {
  const requests = [];
  let attempt = 0;
  const enc = new TextEncoder();

  const sseResponse = (chunks) =>
    new Response(
      new ReadableStream({
        start(controller) {
          for (const ch of chunks) controller.enqueue(enc.encode(ch));
          controller.close();
        },
      }),
      { status: 200, headers: { "content-type": "text/event-stream" } },
    );

  const mockFetch = async (url, init = {}) => {
    const u = new URL(String(url));
    const headers = init.headers || {};
    const lastId = headers["last-event-id"] || headers["Last-Event-ID"] || null;
    requests.push({ path: u.pathname + u.search, lastId });
    attempt += 1;
    if (attempt === 1) {
      // First connection: ready + chunk-split upsert frame + clean EOF to test reconnect resume!
      return sseResponse([
        'id: 10\nevent: ready\ndata: {"cursor":"10"}\n\n',
        ': keepalive\n\nid: 11\nevent: up',
        'sert\ndata: {"op":"upsert","path":"tasks/t1","collection":"tasks","id":"t1","cursor":"11","record":{"path":"tasks/t1","title":"Milk"}}\r\n\r\n',
      ]);
    }
    // Second connection must carry Last-Event-ID: 11 and emits a remove event!
    return sseResponse([
      'id: 11\nevent: ready\ndata: {"cursor":"11"}\n\n',
      'id: 12\nevent: remove\ndata: {"op":"remove","path":"tasks/t1","collection":"tasks","id":"t1","cursor":"12"}\n\n',
    ]);
  };

  const hs = createClient({ url: "http://localhost:8787", token: "tok_sse", fetch: mockFetch });
  const received = [];
  const readyCursors = [];

  await new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error("SSE watch timed out")), 3000);
    const stop = hs.collection("tasks").watch(
      (ev) => {
        received.push(ev);
        if (received.length >= 2) {
          clearTimeout(timer);
          stop();
          resolve();
        }
      },
      {
        filter: (t) => t.done.eq(false),
        initialBackoffMs: 10,
        onReady: ({ cursor }) => readyCursors.push(cursor),
      },
    );
  });

  assert.equal(readyCursors[0], "10");
  assert.equal(received.length, 2);
  assert.equal(received[0].op, "upsert");
  assert.equal(received[0].record.title, "Milk");
  assert.equal(received[1].op, "remove");
  assert.equal(requests[0].path, "/v1/changes:stream?collections=tasks&filter=done+%3D%3D+false");
  assert.equal(requests[1].lastId, "11");
  assert.ok(requests[1].path.includes("since=11"));
});

test("nested collections: parent-scoped CRUD, AEP-159 wildcards, expand=parent, force delete, schemas, and SSE parent filter", async () => {
  const calls = [];
  const sseResponse = (chunks) =>
    new Response(
      new ReadableStream({
        start(controller) {
          const enc = new TextEncoder();
          for (const chunk of chunks) controller.enqueue(enc.encode(chunk));
          controller.close();
        },
      }),
      { status: 200, headers: { "content-type": "text/event-stream" } },
    );

  const mockFetch = async (url, init = {}) => {
    const u = new URL(String(url));
    const method = init.method || "GET";
    const body = init.body ? JSON.parse(String(init.body)) : undefined;
    calls.push({ method, path: u.pathname + u.search, body });

    if (u.pathname === "/v1/changes:stream") {
      return sseResponse([
        'id: 5\nevent: ready\ndata: {"cursor":"5"}\n\n',
        'id: 6\nevent: upsert\ndata: {"op":"upsert","path":"projects/pr1/tasks/t1","collection":"projects/tasks","parent":"projects/pr1","id":"t1","cursor":"6","record":{"path":"projects/pr1/tasks/t1","parent":"projects/pr1","title":"Ship"}}\n\n',
      ]);
    }
    if (u.pathname === "/v1/projects/pr1/tasks:batchGet") {
      return new Response(
        JSON.stringify({
          results: [
            {
              path: "projects/pr1/tasks/t1",
              parent: "projects/pr1",
              title: "Ship",
            },
          ],
          included: {
            "projects/pr1": { path: "projects/pr1", name: "Launch" },
          },
        }),
        { status: 200, headers: { "content-type": "application/json" } },
      );
    }
    if (u.pathname === "/v1/projects/-/tasks" && method === "GET") {
      return new Response(
        JSON.stringify({
          results: [{ path: "projects/pr1/tasks/t1", parent: "projects/pr1", title: "Ship" }],
        }),
        { status: 200, headers: { "content-type": "application/json" } },
      );
    }
    if (u.pathname === "/v1/projects/pr1/tasks" && method === "POST") {
      return new Response(
        JSON.stringify({ path: "projects/pr1/tasks/t1", parent: "projects/pr1", ...body }),
        { status: 200, headers: { "content-type": "application/json" } },
      );
    }
    if (u.pathname === "/v1/projects/pr1/tasks/t1/notes" && method === "POST") {
      return new Response(
        JSON.stringify({ path: "projects/pr1/tasks/t1/notes/n1", parent: "projects/pr1/tasks/t1", ...body }),
        { status: 200, headers: { "content-type": "application/json" } },
      );
    }
    if (u.pathname === "/v1/types/projects/tasks") {
      return new Response(
        JSON.stringify({ name: "projects/tasks", parent: "projects", fields: [] }),
        { status: 200, headers: { "content-type": "application/json" } },
      );
    }
    return new Response(JSON.stringify({ ok: true, results: [] }), {
      status: 200,
      headers: { "content-type": "application/json" },
    });
  };

  const store = createMemoryOfflineStore();
  const hs = createClient({
    url: "http://localhost:8787",
    token: "tok_nested",
    fetch: mockFetch,
    offline: true,
    offlineStore: store,
  });

  // 1. collection(name, { parent }) create + delete with force
  const tasks = hs.collection("projects/tasks", { parent: "projects/pr1" });
  const created = await tasks.create({ title: "Ship" });
  assert.equal(created.path, "projects/pr1/tasks/t1");
  await tasks.delete("t1", { force: true });

  // 2. Fluent parent().collection() and chained .child()
  const note = await hs.parent("projects/pr1").child("tasks", "t1").collection("notes").create({ body: "Hi" });
  assert.equal(note.path, "projects/pr1/tasks/t1/notes/n1");

  // 3. AEP-159 wildcard listing
  const allTasks = await hs.collection("projects/tasks", { parent: "projects/-" }).list();
  assert.equal(allTasks.results.length, 1);

  // 4. Nested get with expand=parent uses nested :batchGet and caches included parent
  const expanded = await hs.get("projects/pr1/tasks/t1", { expand: "parent" });
  assert.equal(expanded.record.path, "projects/pr1/tasks/t1");
  assert.equal(expanded.included["projects/pr1"].name, "Launch");

  // 5. Schemas endpoints preserve `/` without %2F encoding
  const schema = await hs.schemas.get("projects/tasks");
  assert.equal(schema.parent, "projects");
  await hs.schemas.update("projects/tasks", { description: "Project tasks" });
  await hs.schemas.delete("projects/tasks", { force: true });

  // 6. SSE watch forwards parent filter
  const watched = [];
  await new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error("nested SSE watch timed out")), 3000);
    const stop = hs.parent("projects/pr1").collection("tasks").watch((ev) => {
      watched.push(ev);
      clearTimeout(timer);
      stop();
      resolve();
    });
  });
  assert.equal(watched.length, 1);
  assert.equal(watched[0].path, "projects/pr1/tasks/t1");

  // Verify wire paths
  assert.ok(calls.some((c) => c.method === "POST" && c.path === "/v1/projects/pr1/tasks"));
  assert.ok(calls.some((c) => c.method === "DELETE" && c.path === "/v1/projects/pr1/tasks/t1?force=true"));
  assert.ok(calls.some((c) => c.method === "POST" && c.path === "/v1/projects/pr1/tasks/t1/notes"));
  assert.ok(calls.some((c) => c.method === "GET" && c.path === "/v1/projects/-/tasks"));
  assert.ok(calls.some((c) => c.method === "POST" && c.path === "/v1/projects/pr1/tasks:batchGet"));
  assert.ok(calls.some((c) => c.method === "GET" && c.path === "/v1/types/projects/tasks"));
  assert.ok(calls.some((c) => c.method === "PATCH" && c.path === "/v1/types/projects/tasks"));
  assert.ok(calls.some((c) => c.method === "DELETE" && c.path === "/v1/types/projects/tasks?force=true"));
  assert.ok(
    calls.some(
      (c) =>
        c.method === "GET" &&
        c.path.startsWith("/v1/changes:stream?") &&
        c.path.includes("collections=projects%2Ftasks") &&
        c.path.includes("parent=projects%2Fpr1"),
    ),
  );
});

test("searchDetailed and reindexSearch send hybrid, filter, fields, recency_boost params", async () => {
  const fetch = fakeFetch([
    [
      200,
      {
        results: [{ path: "memories/m1", collection: "memories", score: 0.91, match_source: "hybrid" }],
        mode_used: "hybrid",
      },
    ],
    [200, { fts_indexed: 3, embeddings_indexed: 2, embeddings_skipped: 1, model_id: "nomic-embed" }],
  ]);
  const hs = createClient({ url: "http://localhost:8787", token: "t", fetch });

  const resp = await hs.searchDetailed("auth migration", {
    collections: ["memories", "decisions"],
    filter: 'project == "homestead"',
    mode: "hybrid",
    fields: ["title", "project"],
    recencyBoost: true,
    limit: 10,
  });
  assert.equal(resp.mode_used, "hybrid");
  assert.equal(resp.results.length, 1);
  assert.equal(
    fetch.calls[0].url,
    "http://localhost:8787/v1/search?q=auth+migration&collection=memories%2Cdecisions&max_page_size=10&filter=project+%3D%3D+%22homestead%22&mode=hybrid&fields=title%2Cproject&recency_boost=true",
  );

  const report = await hs.reindexSearch({ collection: "memories", force: true });
  assert.equal(report.fts_indexed, 3);
  assert.equal(fetch.calls[1].method, "POST");
  assert.equal(fetch.calls[1].url, "http://localhost:8787/v1/search:reindex");
  assert.deepEqual(JSON.parse(fetch.calls[1].body), { collection: "memories", force: true });
});
