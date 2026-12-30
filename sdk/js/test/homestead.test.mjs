import { test } from "node:test";
import assert from "node:assert/strict";
import { connect, createMemoryOfflineStore, hubOrigin, HomesteadError } from "../homestead.js";

function fakeLocation(url) {
  const u = new URL(url);
  const loc = {
    protocol: u.protocol,
    host: u.host,
    origin: u.origin,
    pathname: u.pathname,
    search: u.search,
    hash: u.hash,
    assigned: null,
    assign(to) { this.assigned = to; },
  };
  return loc;
}

function memoryStorage() {
  const m = new Map();
  return { getItem: (k) => m.get(k) ?? null, setItem: (k, v) => m.set(k, v), removeItem: (k) => m.delete(k) };
}

function fakeFetch(responses) {
  const calls = [];
  const fn = async (url, init) => {
    calls.push({ url, ...init });
    const [status, body] = responses.shift() ?? [200, {}];
    return { status, ok: status < 400, text: async () => JSON.stringify(body) };
  };
  fn.calls = calls;
  return fn;
}

test("finds the hub from an app origin", () => {
  assert.equal(hubOrigin(fakeLocation("http://chores.apps.localhost:8787/x")), "http://localhost:8787");
  assert.equal(hubOrigin(fakeLocation("https://home.example/x")), "https://home.example");
  assert.equal(
    hubOrigin(fakeLocation("http://chores--sb1.apps.localhost:8787/")),
    "http://localhost:8787/sandboxes/sb1",
  );
  assert.equal(hubOrigin(fakeLocation("https://chores--ellis.example.com/")), "https://ellis.example.com");
  assert.equal(
    hubOrigin(fakeLocation("https://chores--sb1--ellis.example.com/")),
    "https://ellis.example.com/sandboxes/sb1",
  );
});

test("without a token, an app page goes to the hub to authorize", async () => {
  const loc = fakeLocation("http://chores.apps.localhost:8787/index.html?tab=2");
  connect({ location: loc, storage: memoryStorage(), fetch: fakeFetch([]) });
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(
    loc.assigned,
    "http://localhost:8787/v1/apps/chores:authorizePage?return_to=%2Findex.html%3Ftab%3D2",
  );
});

test("without a token, a shared page goes to open the share", async () => {
  const loc = fakeLocation("http://digest.apps.localhost:8787/weekly.html?share=sh123");
  connect({ location: loc, storage: memoryStorage(), fetch: fakeFetch([]) });
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(loc.assigned, "http://localhost:8787/v1/shares/sh123:open");
});

test("takes the token from the fragment and calls the API with it", async () => {
  const loc = fakeLocation("http://chores.apps.localhost:8787/index.html#homestead_token=hsp_abc");
  let replaced = null;
  const storage = memoryStorage();
  const fetch = fakeFetch([[200, { results: [], next_page_token: "p1" }], [200, { path: "events/e1" }]]);
  const hs = await connect({ location: loc, storage, fetch, history: { replaceState: (_, __, url) => { replaced = url; } } });
  assert.equal(replaced, "/index.html");
  assert.equal(storage.getItem("homestead_token"), "hsp_abc");

  const page = await hs.records.list("events", { filter: 'title == "x"', orderBy: "-start_time" });
  assert.equal(page.next_page_token, "p1");
  assert.equal(fetch.calls[0].url, "/v1/events?filter=title+%3D%3D+%22x%22&order_by=-start_time");
  assert.equal(fetch.calls[0].headers.authorization, "Bearer hsp_abc");

  await hs.records.update("events/e1", { title: "y" }, { etag: '"r2"' });
  assert.equal(fetch.calls[1].method, "PATCH");
  assert.equal(fetch.calls[1].headers["content-type"], "application/merge-patch+json");
  assert.equal(fetch.calls[1].headers["if-match"], '"r2"');
  assert.equal(hs.blobs.url("blobs/b1"), "/v1/blobs/b1:download?access_token=hsp_abc");
});

test("errors carry the problem details", async () => {
  const loc = fakeLocation("http://chores.apps.localhost:8787/");
  const fetch = fakeFetch([[403, { title: "Permission denied", detail: "apps/chores can't change people" }]]);
  const hs = await connect({ location: loc, storage: memoryStorage(), fetch, token: "hsp_x" });
  await assert.rejects(hs.records.create("people", {}), (e) => {
    assert.ok(e instanceof HomesteadError);
    assert.equal(e.status, 403);
    assert.match(e.message, /can't change people/);
    return true;
  });
});

test("shared pages read their content and respond", async () => {
  const loc = fakeLocation("http://digest.apps.localhost:8787/weekly.html?share=sh9");
  const fetch = fakeFetch([[200, { data: { title: "Week" } }], [200, { person: "people/june" }]]);
  const hs = await connect({ location: loc, storage: memoryStorage(), fetch, token: "hsv_t" });
  assert.equal((await hs.share.content()).data.title, "Week");
  await hs.share.respond({ heart: true });
  assert.equal(fetch.calls[1].url, "/v1/shares/sh9:respond");
  assert.deepEqual(JSON.parse(fetch.calls[1].body), { response: { heart: true } });
});

test("in a sandbox preview, sign-in goes to the sandbox", async () => {
  const loc = fakeLocation("http://chores--sb1.apps.localhost:8787/index.html");
  connect({ location: loc, storage: memoryStorage(), fetch: fakeFetch([]) });
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(
    loc.assigned,
    "http://localhost:8787/sandboxes/sb1/v1/apps/chores:authorizePage?return_to=%2Findex.html",
  );
});

test("info() and types() fetch household metadata and live schemas", async () => {
  const loc = fakeLocation("http://chores.apps.localhost:8787/");
  const fetch = fakeFetch([
    [200, { display_name: "Ellis Homestead", setup_complete: true }],
    [200, { results: [{ name: "people" }, { name: "grocery_items" }] }],
  ]);
  const hs = await connect({ location: loc, storage: memoryStorage(), fetch, token: "hsp_t" });
  const info = await hs.info();
  assert.equal(info.display_name, "Ellis Homestead");
  assert.equal(fetch.calls[0].url, "/v1/homestead");
  assert.equal(fetch.calls[0].headers.authorization, "Bearer hsp_t");

  const types = await hs.types();
  assert.equal(types.results.length, 2);
  assert.equal(fetch.calls[1].url, "/v1/types");
});

test("records.listAll follows next_page_token and enforces limit cap", async () => {
  const loc = fakeLocation("http://groceries.apps.localhost:8787/");
  const fetch = fakeFetch([
    [200, { results: [{ id: "g1" }, { id: "g2" }], next_page_token: "tok2" }],
    [200, { results: [{ id: "g3" }, { id: "g4" }], next_page_token: "tok3" }],
    [200, { results: [{ id: "g5" }] }],
  ]);
  const hs = await connect({ location: loc, storage: memoryStorage(), fetch, token: "hsp_g" });
  const all = await hs.records.listAll("grocery_items", { filter: "done == false", orderBy: "name", maxPageSize: 2 });
  assert.deepEqual(all.map((r) => r.id), ["g1", "g2", "g3", "g4", "g5"]);
  assert.equal(fetch.calls.length, 3);
  assert.match(fetch.calls[0].url, /^\/v1\/grocery_items\?filter=done\+==\+false&order_by=name&max_page_size=2$|^\/v1\/grocery_items\?/);
  assert.match(fetch.calls[1].url, /page_token=tok2/);
  assert.match(fetch.calls[2].url, /page_token=tok3/);

  // Safety cap `limit` stops early and trims overflow.
  const fetch2 = fakeFetch([
    [200, { results: [{ id: "a1" }, { id: "a2" }], next_page_token: "p2" }],
    [200, { results: [{ id: "a3" }, { id: "a4" }], next_page_token: "p3" }],
  ]);
  const hs2 = await connect({ location: loc, storage: memoryStorage(), fetch: fetch2, token: "hsp_g" });
  const capped = await hs2.records.listAll("grocery_items", { limit: 3 });
  assert.deepEqual(capped.map((r) => r.id), ["a1", "a2", "a3"]);
  assert.equal(fetch2.calls.length, 2);
});

test("records.undelete posts to :undelete", async () => {
  const loc = fakeLocation("http://groceries.apps.localhost:8787/");
  const fetch = fakeFetch([[200, { path: "grocery_items/g1", id: "g1" }]]);
  const hs = await connect({ location: loc, storage: memoryStorage(), fetch, token: "hsp_u" });
  const restored = await hs.records.undelete("grocery_items/g1");
  assert.equal(restored.id, "g1");
  assert.equal(fetch.calls[0].method, "POST");
  assert.equal(fetch.calls[0].url, "/v1/grocery_items/g1:undelete");
});

test("records.watch fetches initial cursor, advances cursor, filters collection, and stops cleanly on unsubscribe", async () => {
  const loc = fakeLocation("http://groceries.apps.localhost:8787/");
  const calls = [];
  let abortedInFlight = false;
  let resolveThird;
  const thirdStarted = new Promise((r) => { resolveThird = r; });

  const fetch = async (url, init) => {
    calls.push({ url, ...init });
    if (calls.length === 1) {
      return { status: 200, ok: true, text: async () => JSON.stringify({ results: [], next_cursor: "10" }) };
    }
    if (calls.length === 2) {
      return {
        status: 200,
        ok: true,
        text: async () => JSON.stringify({
          next_cursor: "12",
          results: [
            { op: "upsert", path: "people/alex", record: { id: "alex" } },
            { op: "upsert", path: "grocery_items/g1", record: { id: "g1", name: "Milk" } },
            { op: "remove", path: "grocery_items/g2" },
          ],
        }),
      };
    }
    resolveThird();
    return new Promise((resolve, reject) => {
      init.signal.addEventListener("abort", () => {
        abortedInFlight = true;
        const err = new Error("Aborted");
        err.name = "AbortError";
        reject(err);
      }, { once: true });
    });
  };

  const hs = await connect({ location: loc, storage: memoryStorage(), fetch, token: "hsp_w" });
  const seen = [];
  const unsubscribe = hs.records.watch("grocery_items", (c) => {
    seen.push(c);
  }, { wait: 25, transport: "poll" });

  await thirdStarted;
  assert.equal(calls[0].url, "/v1/changes");
  assert.equal(calls[1].url, "/v1/changes?since=10&wait=25");
  assert.equal(calls[2].url, "/v1/changes?since=12&wait=25");
  assert.deepEqual(seen.map((c) => `${c.op}:${c.path}`), [
    "upsert:grocery_items/g1",
    "remove:grocery_items/g2",
  ]);

  unsubscribe();
  await new Promise((r) => setTimeout(r, 10));
  assert.equal(abortedInFlight, true);
  assert.equal(calls.length, 3);
});

test("records.watch supports wildcard '*', explicit since, and retries transient errors with backoff", async () => {
  const loc = fakeLocation("http://groceries.apps.localhost:8787/");
  const calls = [];
  const errors = [];
  let done;
  const finished = new Promise((r) => { done = r; });

  const fetch = async (url, init) => {
    calls.push({ url, ...init });
    if (calls.length === 1) {
      return { status: 503, ok: false, text: async () => JSON.stringify({ title: "Unavailable", detail: "retry" }) };
    }
    if (calls.length === 2) {
      return {
        status: 200,
        ok: true,
        text: async () => JSON.stringify({
          next_cursor: "5",
          results: [
            { op: "upsert", path: "people/maya", record: { id: "maya" } },
            { op: "upsert", path: "recipes/r1", record: { id: "r1" } },
          ],
        }),
      };
    }
    done();
    return new Promise((_, reject) => {
      init.signal.addEventListener("abort", () => {
        const err = new Error("Aborted");
        err.name = "AbortError";
        reject(err);
      }, { once: true });
    });
  };

  const hs = await connect({ location: loc, storage: memoryStorage(), fetch, token: "hsp_w2" });
  const seen = [];
  const unsubscribe = hs.records.watch("*", (c) => seen.push(c.path), {
    since: "4",
    wait: 10,
    transport: "poll",
    initialBackoffMs: 5,
    maxBackoffMs: 20,
    onError: (e) => errors.push(e),
  });

  await finished;
  unsubscribe();
  assert.equal(errors.length, 1);
  assert.equal(calls[0].url, "/v1/changes?since=4&wait=10");
  assert.equal(calls[1].url, "/v1/changes?since=4&wait=10");
  assert.equal(calls[2].url, "/v1/changes?since=5&wait=10");
  assert.deepEqual(seen, ["people/maya", "recipes/r1"]);
});

test("blobs.download, blobs.downloadText, and blobs.delete call the blob API with Bearer auth", async () => {
  const loc = fakeLocation("http://photos.apps.localhost:8787/");
  const calls = [];
  const fetch = async (url, init) => {
    calls.push({ url, ...init });
    if (calls.length === 1) {
      const b = new Blob(["hello bytes"], { type: "text/plain" });
      return { status: 200, ok: true, blob: async () => b, text: async () => "hello bytes" };
    }
    if (calls.length === 2) {
      return { status: 200, ok: true, text: async () => "recipe text" };
    }
    return { status: 200, ok: true, text: async () => "{}" };
  };
  const hs = await connect({ location: loc, storage: memoryStorage(), fetch, token: "hsp_b" });
  const blob = await hs.blobs.download("blobs/bl123");
  assert.equal(await blob.text(), "hello bytes");
  assert.equal(calls[0].url, "/v1/blobs/bl123:download");
  assert.equal(calls[0].headers.authorization, "Bearer hsp_b");

  const txt = await hs.blobs.downloadText("blobs/bl123");
  assert.equal(txt, "recipe text");
  assert.equal(calls[1].url, "/v1/blobs/bl123:download");

  await hs.blobs.delete("blobs/bl123");
  assert.equal(calls[2].method, "DELETE");
  assert.equal(calls[2].url, "/v1/blobs/bl123");
});

test("surfaces.publish and surfaces.get call expected routes", async () => {
  const loc = fakeLocation("http://digest.apps.localhost:8787/");
  const fetch = fakeFetch([
    [200, { path: "shares/sh1", id: "sh1", open_link: "http://localhost:8787/v1/shares/sh1:open" }],
    [200, { path: "shares/sh1", id: "sh1", responses: [] }],
  ]);
  const hs = await connect({ location: loc, storage: memoryStorage(), fetch, token: "hsp_d" });

  const share = await hs.surfaces.publish("weekly", {
    people: ["people/june"],
    data: { title: "Week 1" },
    expireTime: "2027-01-01T00:00:00Z",
  });
  assert.equal(share.id, "sh1");
  assert.equal(fetch.calls[0].url, "/v1/apps/digest:publishSurface");
  assert.deepEqual(JSON.parse(fetch.calls[0].body), {
    surface: "weekly",
    people: ["people/june"],
    data: { title: "Week 1" },
    expire_time: "2027-01-01T00:00:00Z",
  });

  const fetched = await hs.surfaces.get("shares/sh1");
  assert.equal(fetched.id, "sh1");
  assert.equal(fetch.calls[1].url, "/v1/shares/sh1");
});

test("ai.capabilities, ai.available, ai.generate, ai.classify, and ai.extract call the AI API", async () => {
  const loc = fakeLocation("http://groceries.apps.localhost:8787/");
  const fetch = fakeFetch([
    [200, { available: true, tiers: { fast: true, smart: false, vision: true }, local_only: true, remaining_today: 42 }],
    [200, { available: false, tiers: { fast: false, smart: false, vision: false }, local_only: false, remaining_today: 0 }],
    [200, { text: "Hello!", tier: "fast", provider_kind: "local", usage: { input_tokens: 5, output_tokens: 3 } }],
    [200, { text: '{"label":"Produce","confidence":0.95}', data: { label: "Produce", confidence: 0.95 }, tier: "fast", provider_kind: "local", usage: { input_tokens: 12, output_tokens: 8 } }],
    [200, { text: '{"merchant":"Trader Joe\'s","total":42.5}', data: { merchant: "Trader Joe's", total: 42.5 }, tier: "vision", provider_kind: "local", usage: { input_tokens: 20, output_tokens: 10 } }],
  ]);
  const hs = await connect({ location: loc, storage: memoryStorage(), fetch, token: "hsp_ai" });

  const caps = await hs.ai.capabilities();
  assert.equal(caps.available, true);
  assert.equal(caps.tiers.fast, true);
  assert.equal(caps.local_only, true);
  assert.equal(caps.remaining_today, 42);
  assert.equal(fetch.calls[0].url, "/v1/ai/capabilities");

  const avail = await hs.ai.available();
  assert.equal(avail, false);
  assert.equal(fetch.calls[1].url, "/v1/ai/capabilities");

  const gen = await hs.ai.generate({ prompt: "Say hi", tier: "fast", max_tokens: 16 });
  assert.equal(gen.text, "Hello!");
  assert.equal(fetch.calls[2].url, "/v1/ai:generate");
  assert.deepEqual(JSON.parse(fetch.calls[2].body), { prompt: "Say hi", tier: "fast", max_tokens: 16, stream: false });

  const cls = await hs.ai.classify({ text: "Bananas", labels: ["Produce", "Dairy"], context: "Grocery aisle" });
  assert.deepEqual(cls, { label: "Produce", confidence: 0.95 });
  const clsBody = JSON.parse(fetch.calls[3].body);
  assert.equal(clsBody.tier, "fast");
  assert.equal(clsBody.stream, false);
  assert.deepEqual(clsBody.schema.properties.label.enum, ["Produce", "Dairy"]);
  assert.deepEqual(clsBody.schema.required, ["label", "confidence"]);

  const schema = {
    type: "object",
    required: ["merchant", "total"],
    properties: { merchant: { type: "string" }, total: { type: "number" } },
  };
  const ext = await hs.ai.extract({ prompt: "Parse receipt", blobs: ["blobs/bl1"], schema, tier: "vision" });
  assert.deepEqual(ext.data, { merchant: "Trader Joe's", total: 42.5 });
  assert.equal(ext.tier, "vision");
  const extBody = JSON.parse(fetch.calls[4].body);
  assert.deepEqual(extBody.blobs, ["blobs/bl1"]);
  assert.deepEqual(extBody.schema, schema);

  await assert.rejects(hs.ai.classify({ text: "x", labels: [] }), (e) => e instanceof HomesteadError && e.status === 400);
  await assert.rejects(hs.ai.extract({ prompt: "x" }), (e) => e instanceof HomesteadError && e.status === 400);
});

test("ai.stream parses SSE deltas across arbitrary UTF-8 and CRLF chunk boundaries", async () => {
  const loc = fakeLocation("http://groceries.apps.localhost:8787/");
  const rawSse =
    ": keep-alive\r\n" +
    "event: delta\r\n" +
    'data: {"text":"Hello "}\r\n\r\n' +
    "event: delta\r\n" +
    'data: {"text":"café 🌿"}\n\n' +
    "event: done\r\n" +
    'data: {"text":"Hello café 🌿","tier":"fast","provider_kind":"local","usage":{"input_tokens":7,"output_tokens":4}}\r\n\r\n';
  const bytes = new TextEncoder().encode(rawSse);
  // Split into tiny 5-byte chunks (splitting multi-byte UTF-8 and \r\n pairs!).
  const chunks = [];
  for (let i = 0; i < bytes.length; i += 5) {
    chunks.push(bytes.slice(i, i + 5));
  }
  const stream = new ReadableStream({
    start(controller) {
      for (const c of chunks) controller.enqueue(c);
      controller.close();
    },
  });
  const calls = [];
  const fetch = async (url, init) => {
    calls.push({ url, ...init });
    return { status: 200, ok: true, body: stream };
  };

  const hs = await connect({ location: loc, storage: memoryStorage(), fetch, token: "hsp_sse" });
  const deltas = [];
  const done = await hs.ai.stream({ prompt: "Greet" }, (chunk) => deltas.push(chunk.text));
  assert.equal(calls[0].url, "/v1/ai:generate");
  assert.equal(JSON.parse(calls[0].body).stream, true);
  assert.deepEqual(deltas, ["Hello ", "café 🌿"]);
  assert.equal(done.text, "Hello café 🌿");
  assert.equal(done.usage.output_tokens, 4);
});

test("ai.stream rejects with HomesteadError on SSE error event or pre-stream HTTP error", async () => {
  const loc = fakeLocation("http://groceries.apps.localhost:8787/");
  const errSse = 'event: delta\ndata: {"text":"Hi"}\n\nevent: error\ndata: {"code":"provider_error","message":"upstream broke"}\n\n';
  const stream = new ReadableStream({
    start(controller) {
      controller.enqueue(new TextEncoder().encode(errSse));
      controller.close();
    },
  });
  const fetch = async () => ({ status: 200, ok: true, body: stream });
  const hs = await connect({ location: loc, storage: memoryStorage(), fetch, token: "hsp_sse_err" });
  const seen = [];
  await assert.rejects(
    hs.ai.stream({ prompt: "hi" }, (c) => seen.push(c.text)),
    (e) => {
      assert.ok(e instanceof HomesteadError);
      assert.equal(e.code, "provider_error");
      assert.match(e.message, /upstream broke/);
      return true;
    },
  );
  assert.deepEqual(seen, ["Hi"]);

  // Pre-stream 403 local_only_required returns problem JSON with code.
  const fetch403 = fakeFetch([[403, { title: "Local-only AI policy", code: "local_only_required", detail: "cloud blocked" }]]);
  const hs2 = await connect({ location: loc, storage: memoryStorage(), fetch: fetch403, token: "hsp_sse_403" });
  await assert.rejects(
    hs2.ai.stream({ prompt: "hi" }),
    (e) => e instanceof HomesteadError && e.status === 403 && e.code === "local_only_required",
  );
});

test("ai.stream propagates AbortSignal cancellation cleanly", async () => {
  const loc = fakeLocation("http://groceries.apps.localhost:8787/");
  let cancelled = false;
  const controller = new AbortController();
  const fetch = async (_url, init) => {
    const stream = new ReadableStream({
      start(ctrl) {
        ctrl.enqueue(new TextEncoder().encode('event: delta\ndata: {"text":"part1"}\n\n'));
      },
      cancel() {
        cancelled = true;
      },
    });
    assert.equal(init.signal, controller.signal);
    return { status: 200, ok: true, body: stream };
  };
  const hs = await connect({ location: loc, storage: memoryStorage(), fetch, token: "hsp_abort" });
  const seen = [];
  const p = hs.ai.stream(
    { prompt: "long" },
    (c) => {
      seen.push(c.text);
      controller.abort();
    },
    { signal: controller.signal },
  );
  await assert.rejects(p);
  assert.deepEqual(seen, ["part1"]);
  assert.equal(cancelled, true);
});

test("offline cache serves records, sorting, filtering, state, and metadata when network drops", async () => {
  const loc = fakeLocation("http://groceries.apps.localhost:8787/");
  let offline = false;
  const store = createMemoryOfflineStore();
  const fetch = async (url) => {
    if (offline) throw new TypeError("Failed to fetch");
    if (url.startsWith("/v1/grocery_items")) {
      return {
        status: 200,
        ok: true,
        text: async () => JSON.stringify({
          results: [
            { path: "grocery_items/g2", id: "g2", item: "Bananas", checked: true, create_time: "2026-01-02T00:00:00Z" },
            { path: "grocery_items/g1", id: "g1", item: "Apples", checked: false, create_time: "2026-01-01T00:00:00Z" },
          ],
        }),
      };
    }
    if (url === "/v1/homestead") {
      return { status: 200, ok: true, text: async () => JSON.stringify({ display_name: "Ellis Homestead" }) };
    }
    if (url === "/v1/apps/groceries/state") {
      return { status: 200, ok: true, text: async () => JSON.stringify({ values: { default_store: "stores/s1" } }) };
    }
    return { status: 404, ok: false, text: async () => JSON.stringify({ title: "Not found" }) };
  };

  const hs = await connect({ location: loc, storage: memoryStorage(), fetch, token: "hsp_off1", offlineStore: store });
  const initial = await hs.records.listAll("grocery_items", { order_by: "create_time" });
  assert.equal(initial.length, 2);
  assert.equal((await hs.info()).display_name, "Ellis Homestead");
  assert.equal((await hs.state.get()).default_store, "stores/s1");
  assert.equal(hs.offline.status().online, true);

  // Go offline and verify cached reads, ordering, filtering, get(), info(), and state.get().
  offline = true;
  const cachedAll = await hs.records.listAll("grocery_items", { order_by: "create_time" });
  assert.deepEqual(cachedAll.map((r) => r.id), ["g1", "g2"]);
  assert.equal(hs.offline.status().online, false);

  const cachedDesc = await hs.records.list("grocery_items", { order_by: "-create_time", filter: "checked == false" });
  assert.deepEqual(cachedDesc.results.map((r) => r.id), ["g1"]);

  const single = await hs.records.get("grocery_items/g2");
  assert.equal(single.item, "Bananas");
  assert.equal((await hs.info()).display_name, "Ellis Homestead");
  assert.equal((await hs.state.get()).default_store, "stores/s1");
});

test("offline create + update coalesces, remaps temp paths on sync, and notifies watchers locally", async () => {
  const loc = fakeLocation("http://groceries.apps.localhost:8787/");
  let offline = true;
  const calls = [];
  const store = createMemoryOfflineStore();
  let changesCall = 0;

  const fetch = async (url, init) => {
    calls.push({ url, method: init.method, body: init.body ? JSON.parse(init.body) : undefined });
    if (offline) throw new TypeError("Network offline");
    if (url === "/v1/stores" && init.method === "POST") {
      const b = JSON.parse(init.body);
      return { status: 200, ok: true, text: async () => JSON.stringify({ ...b, id: "st_real", path: "stores/st_real", etag: '"r1"' }) };
    }
    if (url === "/v1/grocery_items" && init.method === "POST") {
      const b = JSON.parse(init.body);
      return { status: 200, ok: true, text: async () => JSON.stringify({ ...b, id: "gr_real", path: "grocery_items/gr_real", etag: '"r1"' }) };
    }
    if (url.startsWith("/v1/changes")) {
      changesCall += 1;
      if (changesCall === 1) {
        return { status: 200, ok: true, text: async () => JSON.stringify({ results: [], next_cursor: "1" }) };
      }
      return new Promise((_, reject) => {
        init.signal?.addEventListener("abort", () => {
          const e = new Error("Aborted");
          e.name = "AbortError";
          reject(e);
        }, { once: true });
      });
    }
    return { status: 200, ok: true, text: async () => "{}" };
  };

  const hs = await connect({ location: loc, storage: memoryStorage(), fetch, token: "hsp_off2", offlineStore: store });
  const watchEvents = [];
  const stopWatch = hs.records.watch("grocery_items", (c) => watchEvents.push(c), { wait: 25, initialBackoffMs: 5000 });

  // Create a store offline, create an item referencing that store, update the item, and create+delete a cancelled item.
  const tempStore = await hs.records.create("stores", { name: "Costco" });
  assert.match(tempStore.path, /^stores\/off_/);

  const tempItem = await hs.records.create("grocery_items", { item: "Oat milk", checked: false, store: tempStore.path });
  const updatedItem = await hs.records.update(tempItem.path, { checked: true, quantity: "2 cartons" });
  assert.equal(updatedItem.checked, true);
  assert.equal(updatedItem.quantity, "2 cartons");

  const tempCancel = await hs.records.create("grocery_items", { item: "Mistake" });
  await hs.records.delete(tempCancel.path);

  const pending = await hs.offline.pending();
  assert.equal(pending.length, 2);
  assert.equal(hs.offline.status().pending, 2);

  // Cached list reflects the optimistic state and excludes the deleted temp item.
  const offlineItems = await hs.records.listAll("grocery_items");
  assert.equal(offlineItems.length, 1);
  assert.equal(offlineItems[0].item, "Oat milk");
  assert.equal(offlineItems[0].checked, true);

  // Reconnect and sync!
  offline = false;
  calls.length = 0;
  const syncRes = await hs.offline.sync();
  assert.equal(syncRes.synced, 2);
  assert.equal(syncRes.remaining, 0);
  assert.equal(syncRes.conflicts.length, 0);
  assert.equal(hs.offline.status().pending, 0);
  assert.equal(hs.offline.status().online, true);

  const postCalls = calls.filter((c) => c.method === "POST");
  assert.equal(postCalls.length, 2);
  assert.equal(postCalls[0].url, "/v1/stores");
  assert.equal(postCalls[1].url, "/v1/grocery_items");
  assert.equal(postCalls[1].body.store, "stores/st_real");
  assert.equal(postCalls[1].body.checked, true);
  assert.equal(postCalls[1].body.quantity, "2 cartons");

  // Watcher was notified locally of the tempPath -> realPath swap.
  assert.ok(watchEvents.some((e) => e.op === "remove" && e.path === tempItem.path && e.local === true));
  assert.ok(watchEvents.some((e) => e.op === "upsert" && e.path === "grocery_items/gr_real" && e.local === true));

  // Cache now holds the canonical server record and no temp paths.
  assert.equal(await store.getRecord(tempItem.path), null);
  assert.equal((await store.getRecord("grocery_items/gr_real")).store, "stores/st_real");

  stopWatch();
});

test("offline update coalescing, delete superseding, 404 delete tolerance, conflicts, and state sync", async () => {
  const loc = fakeLocation("http://groceries.apps.localhost:8787/");
  const store = createMemoryOfflineStore();
  await store.putRecord("grocery_items", { path: "grocery_items/g1", id: "g1", item: "Milk", checked: false, etag: '"r1"' });
  await store.putRecord("grocery_items", { path: "grocery_items/g2", id: "g2", item: "Eggs", checked: false, etag: '"r1"' });
  await store.putRecord("grocery_items", { path: "grocery_items/g3", id: "g3", item: "Bread", checked: false, etag: '"r1"' });
  await store.setMeta("synced_collections", ["grocery_items"]);
  await store.setMeta("state", { default_store: "stores/s1" });

  let offline = true;
  const calls = [];
  const fetch = async (url, init) => {
    calls.push({ url, method: init.method, headers: init.headers, body: init.body ? JSON.parse(init.body) : undefined });
    if (offline) throw new TypeError("Offline");
    if (url === "/v1/grocery_items/g1" && init.method === "PATCH") {
      return { status: 412, ok: false, text: async () => JSON.stringify({ title: "Precondition failed", detail: "stale etag" }) };
    }
    if (url === "/v1/grocery_items/g2" && init.method === "DELETE") {
      return { status: 404, ok: false, text: async () => JSON.stringify({ title: "Not found", detail: "already gone" }) };
    }
    if (url === "/v1/grocery_items/g3" && init.method === "PATCH") {
      const b = JSON.parse(init.body);
      return { status: 200, ok: true, text: async () => JSON.stringify({ path: "grocery_items/g3", id: "g3", item: "Bread", ...b, etag: '"r2"' }) };
    }
    if (url === "/v1/apps/groceries/state" && init.method === "PATCH") {
      const b = JSON.parse(init.body);
      return { status: 200, ok: true, text: async () => JSON.stringify({ values: { default_store: "stores/s1", ...b.values } }) };
    }
    return { status: 200, ok: true, text: async () => "{}" };
  };

  const hs = await connect({ location: loc, storage: memoryStorage(), fetch, token: "hsp_off3", offlineStore: store });

  // g1 will conflict (412) because of stale etag.
  await hs.records.update("grocery_items/g1", { checked: true }, { etag: '"r1"' });
  // g2 updated then deleted -> superseded by single DELETE (404 treated as synced).
  await hs.records.update("grocery_items/g2", { checked: true });
  await hs.records.delete("grocery_items/g2");
  // g3 updated twice -> coalesced into single PATCH.
  await hs.records.update("grocery_items/g3", { checked: true });
  await hs.records.update("grocery_items/g3", { notes: "sourdough" });
  // App state updated twice offline -> coalesced into single PATCH.
  await hs.state.update({ default_store: "stores/s2" });
  const mergedState = await hs.state.update({ theme: "compact" });
  assert.deepEqual(mergedState, { default_store: "stores/s2", theme: "compact" });

  assert.equal((await hs.offline.pending()).length, 4);

  // Reconnect and sync: g1 conflicts without blocking g2, g3, and state!
  offline = false;
  calls.length = 0;
  const res = await hs.offline.sync();
  assert.equal(res.synced, 3);
  assert.equal(res.remaining, 0);
  assert.equal(res.conflicts.length, 1);
  assert.equal(res.conflicts[0].status, 412);

  const g3Call = calls.find((c) => c.url === "/v1/grocery_items/g3" && c.method === "PATCH");
  assert.deepEqual(g3Call.body, { checked: true, notes: "sourdough" });
  const stateCall = calls.find((c) => c.url === "/v1/apps/groceries/state" && c.method === "PATCH");
  assert.deepEqual(stateCall.body, { values: { default_store: "stores/s2", theme: "compact" } });

  // Discard conflict clears conflict list.
  await hs.offline.discardConflict(res.conflicts[0].id);
  assert.equal(hs.offline.status().conflicts.length, 0);
});

test("offline outbox persists across reconnects and offline: false bypasses caching", async () => {
  const loc = fakeLocation("http://groceries.apps.localhost:8787/");
  const sharedStore = createMemoryOfflineStore();
  let offline = true;
  const fetch = async (url, init) => {
    if (offline) throw new TypeError("Offline");
    if (url === "/v1/grocery_items" && init.method === "POST") {
      const b = JSON.parse(init.body);
      return { status: 200, ok: true, text: async () => JSON.stringify({ ...b, id: "gr99", path: "grocery_items/gr99" }) };
    }
    return { status: 200, ok: true, text: async () => JSON.stringify({ results: [] }) };
  };

  // First session queues a create while offline.
  const hs1 = await connect({ location: loc, storage: memoryStorage(), fetch, token: "hsp_p1", offlineStore: sharedStore });
  await hs1.records.create("grocery_items", { item: "Coffee beans" });
  assert.equal(hs1.offline.status().pending, 1);

  // Second session restarts offline using the same persistent store: sees queued item immediately.
  const hs2 = await connect({ location: loc, storage: memoryStorage(), fetch, token: "hsp_p1", offlineStore: sharedStore });
  assert.equal(hs2.offline.status().pending, 1);
  const items = await hs2.records.listAll("grocery_items");
  assert.equal(items.length, 1);
  assert.equal(items[0].item, "Coffee beans");

  // Comes online and flushes cleanly.
  offline = false;
  const synced = await hs2.offline.sync();
  assert.equal(synced.synced, 1);
  assert.equal(synced.remaining, 0);

  // With offline: false, network errors reject directly without queueing.
  offline = true;
  const hsNoOffline = await connect({ location: loc, storage: memoryStorage(), fetch, token: "hsp_p1", offline: false });
  await assert.rejects(hsNoOffline.records.create("grocery_items", { item: "Tea" }), /Offline/);
});

test("createClient auth.* and users.* manage session token lifecycle and Auth v2 routes", async () => {
  const { createClient } = await import("../homestead.js");
  const jsonResponse = (v) =>
    new Response(JSON.stringify(v), {
      status: 200,
      headers: { "content-type": "application/json" },
    });
  const calls = [];
  const fetch = async (url, init = {}) => {
    const method = (init.method || "GET").toUpperCase();
    const headers = init.headers || {};
    const auth = headers.authorization || headers.Authorization || "";
    const body = init.body ? JSON.parse(init.body) : null;
    calls.push({ method, url: String(url), auth, body });
    if (String(url).endsWith("/v1/auth:signUp")) {
      return jsonResponse({ token: "hsu_user_tok", user: { path: "users/us1", id: "us1", email: body.email, display_name: body.display_name } });
    }
    if (String(url).endsWith("/v1/auth/me")) {
      return jsonResponse({ kind: "user", principal: "users/us1", is_superuser: false, is_agent: false, groups: [] });
    }
    if (String(url).endsWith("/v1/auth:signOut")) {
      return jsonResponse({ signed_out: true });
    }
    if (String(url).endsWith("/v1/superusers:signInWithPassword")) {
      return jsonResponse({ token: "hsx_su_tok", superuser: { path: "superusers/su1", id: "su1", email: body.email } });
    }
    if (String(url).endsWith("/v1/users/us1:impersonate")) {
      return jsonResponse({ token: "hsi_imp_tok", user: { path: "users/us1", id: "us1" } });
    }
    if (String(url).endsWith("/v1/users/us1:revokeSessions")) {
      return jsonResponse({ revoked: 2, path: "users/us1" });
    }
    return jsonResponse({ ok: true });
  };

  const hb = createClient({ url: "http://localhost:8787", fetch });
  assert.equal(hb.token(), "");

  const signedUp = await hb.auth.signUp({ email: "alice@example.com", password: "password123", display_name: "Alice" });
  assert.equal(signedUp.token, "hsu_user_tok");
  assert.equal(hb.token(), "hsu_user_tok");

  const me = await hb.auth.me();
  assert.equal(me.principal, "users/us1");
  assert.equal(calls.at(-1).auth, "Bearer hsu_user_tok");

  await hb.auth.signOut();
  assert.equal(hb.token(), "");

  await hb.auth.signInSuperuser({ email: "ops@example.com", password: "super-password" });
  assert.equal(hb.token(), "hsx_su_tok");

  const imp = await hb.users.impersonate("users/us1", { ttl_seconds: 300 });
  assert.equal(imp.token, "hsi_imp_tok");
  assert.equal(calls.at(-1).auth, "Bearer hsx_su_tok");
  assert.ok(calls.at(-1).url.endsWith("/v1/users/us1:impersonate"));

  const rev = await hb.users.revokeSessions("us1");
  assert.equal(rev.revoked, 2);

  await hb.auth.oauthProviders.upsert({ id: "google", kind: "google", client_id: "gid-1" });
  assert.ok(calls.at(-1).url.endsWith("/v1/auth/oauth/providers"));

  await hb.auth.startOAuth("google", { redirect_to: "/app" });
  assert.ok(calls.at(-1).url.endsWith("/v1/auth/oauth/google:start"));

  await hb.auth.identities.list();
  assert.ok(calls.at(-1).url.endsWith("/v1/auth/identities"));
});

test("createClient RFC 8628 device flow starts, polls authorization_pending, and stores agent token", async () => {
  const { createClient } = await import("../homestead.js");
  let polls = 0;
  const fetch = async (url) => {
    const s = String(url);
    if (s.endsWith("/oauth/device/authorize")) {
      return new Response(
        JSON.stringify({
          device_code: "hbd_123",
          user_code: "BCDF-2345",
          verification_uri: "http://localhost:8787/#/device",
          verification_uri_complete: "http://localhost:8787/#/device?user_code=BCDF-2345",
          expires_in: 600,
          interval: 0.01,
        }),
        { status: 200, headers: { "content-type": "application/json" } },
      );
    }
    if (s.endsWith("/oauth/token")) {
      polls += 1;
      if (polls === 1) {
        return new Response(
          JSON.stringify({ error: "authorization_pending", error_description: "waiting" }),
          { status: 400, headers: { "content-type": "application/json" } },
        );
      }
      return new Response(
        JSON.stringify({
          access_token: "hsa_agent_tok",
          token_type: "Bearer",
          expires_in: 3600,
          scope: "tasks:read",
          client_id: "apps/ag1",
          is_agent: true,
        }),
        { status: 200, headers: { "content-type": "application/json" } },
      );
    }
    return new Response(JSON.stringify({ ok: true }), { status: 200 });
  };

  const hb = createClient({ url: "http://localhost:8787", fetch });
  const started = await hb.auth.startDeviceFlow({ client_id: "bot-cli", scopes: ["tasks:read"] });
  assert.equal(started.user_code, "BCDF-2345");
  const tok = await hb.auth.pollDeviceToken({
    device_code: started.device_code,
    client_id: "bot-cli",
    interval: 0.01,
  });
  assert.equal(polls, 2);
  assert.equal(tok.access_token, "hsa_agent_tok");
  assert.equal(hb.token(), "hsa_agent_tok");
});

test("createClient exposes workers, hooks, actions, invocations, collection.action(), and Pull Worker runner", async () => {
  const { createClient } = await import("../homestead.js");
  const calls = [];
  const fetch = async (url, init = {}) => {
    const u = String(url);
    const body = init.body ? JSON.parse(String(init.body)) : null;
    const auth = init.headers && (init.headers.authorization || init.headers.Authorization);
    calls.push({ method: init.method || "GET", url: u, body, auth });

    if (u.endsWith("/v1/workers") && init.method === "POST") {
      return new Response(JSON.stringify({ worker: { id: "billing", path: "workers/billing" }, token: "hbw_test_1" }), { status: 200 });
    }
    if (u.endsWith("/v1/invoices:reconcile")) {
      return new Response(JSON.stringify({ reconciled: true, batch: body.batch }), { status: 200 });
    }
    if (u.endsWith("/v1/invoices/iv1:void")) {
      return new Response(JSON.stringify({ voided: true, reason: body.reason }), { status: 200 });
    }
    if (u.endsWith("/v1/workers/billing:poll")) {
      return new Response(
        JSON.stringify({
          invocations: [
            {
              invocation_id: "inv1",
              lease_token: "lt1",
              kind: "before_create",
              collection: "invoices",
              next: { subtotal: 200 },
            },
            {
              invocation_id: "inv2",
              lease_token: "lt2",
              kind: "after_create",
              collection: "invoices",
              record: { id: "iv1" },
              token: "hbi_scoped_tok",
            },
            {
              invocation_id: "inv3",
              lease_token: "lt3",
              kind: "action",
              collection: "invoices",
              action_name: "void",
              input: { reason: "dup" },
            },
          ],
        }),
        { status: 200 },
      );
    }
    if (u.endsWith("/v1/audit_events") && init.method === "POST") {
      return new Response(JSON.stringify({ path: "audit_events/ae1", id: "ae1", ...body }), { status: 200 });
    }
    return new Response(JSON.stringify({ ok: true }), { status: 200 });
  };

  const hb = createClient({ url: "http://localhost:8787", token: "hsx_su", fetch, offline: false });
  const createdWorker = await hb.workers.create({ id: "billing" });
  assert.equal(createdWorker.token, "hbw_test_1");

  const collRes = await hb.collection("invoices").action("reconcile", { batch: "q4" });
  assert.equal(collRes.reconciled, true);
  assert.equal(collRes.batch, "q4");

  const recRes = await hb.collection("invoices").action("void", "iv1", { reason: "dup" });
  assert.equal(recRes.voided, true);

  const w = hb.worker("billing", { token: "hbw_test_1" });
  w.beforeCreate("invoices", ({ next }) => ({
    decision: "mutate",
    patch: { total_cents: Math.round(next.subtotal * 1.1) },
  }))
    .afterCreate("invoices", async ({ record, hb: scopedHb }) => {
      assert.equal(scopedHb.token(), "hbi_scoped_tok");
      await scopedHb.collection("audit_events").create({ invoice_id: record.id });
    })
    .action("invoices:void", ({ input }) => ({ voided: true, reason: input.reason }));

  const results = await w.pollOnce({ waitMs: 0 });
  assert.equal(results.length, 3);
  assert.ok(results.every((r) => r.ok));

  const comp1 = calls.find((c) => c.url.endsWith("/v1/invocations/inv1:complete"));
  assert.equal(comp1.auth, "Bearer hbw_test_1");
  assert.equal(comp1.body.decision, "mutate");
  assert.equal(comp1.body.patch.total_cents, 220);

  const auditCreate = calls.find((c) => c.url.endsWith("/v1/audit_events"));
  assert.equal(auditCreate.auth, "Bearer hbi_scoped_tok");

  const comp3 = calls.find((c) => c.url.endsWith("/v1/invocations/inv3:complete"));
  assert.equal(comp3.body.output.voided, true);
  assert.equal(comp3.body.output.reason, "dup");
});

test("worker handles auth lifecycle hooks with verification_token and metadata", async () => {
  const { createClient } = await import("../homestead.js");
  const completed = [];
  const fetch = async (url, init = {}) => {
    const u = String(url);
    const body = init.body ? JSON.parse(init.body) : null;
    if (u.endsWith("/v1/workers/mailer:poll")) {
      return new Response(
        JSON.stringify({
          invocations: [
            {
              invocation_id: "inv_auth_1",
              lease_token: "lt_auth_1",
              kind: "auth_invite_created",
              collection: "auth",
              token_id: "vt_1",
              verification_token: "hbv_invite_secret",
              email: "alice@example.com",
              groups: ["groups/members"],
              metadata: { church_name: "Grace Community" },
              expire_time: "2026-05-07T00:00:00Z",
              created_by: "users/admin",
            },
            {
              invocation_id: "inv_auth_2",
              lease_token: "lt_auth_2",
              kind: "auth_password_reset_requested",
              collection: "auth",
              token_id: "vt_2",
              verification_token: "hbv_reset_secret",
              email: "alice@example.com",
              principal: "users/u1",
              expire_time: "2026-05-01T00:30:00Z",
            },
          ],
        }),
        { status: 200 },
      );
    }
    if (u.includes(":complete")) {
      completed.push({ url: u, body });
    }
    return new Response(JSON.stringify({ ok: true }), { status: 200 });
  };

  const hs = createClient({ url: "http://localhost:8787", token: "hsx_su", fetch, offline: false });
  const received = [];
  const worker = hs.worker("mailer", { token: "hbw_mailer" });
  worker
    .onAuthInviteCreated((ctx) => {
      assert.equal(ctx.hs, null);
      received.push({ kind: "invite", tok: ctx.verification_token, church: ctx.metadata.church_name });
      return { delivered: true };
    })
    .onAuthPasswordResetRequested((ctx) => {
      assert.equal(ctx.hs, null);
      received.push({ kind: "reset", tok: ctx.verification_token, principal: ctx.principal });
      return { delivered: true };
    });

  const res = await worker.pollOnce({ waitMs: 0 });
  assert.equal(res.length, 2);
  assert.ok(res.every((r) => r.ok));
  assert.deepEqual(received, [
    { kind: "invite", tok: "hbv_invite_secret", church: "Grace Community" },
    { kind: "reset", tok: "hbv_reset_secret", principal: "users/u1" },
  ]);
  assert.equal(completed.length, 2);
});




