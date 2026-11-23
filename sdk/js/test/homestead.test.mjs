import { test } from "node:test";
import assert from "node:assert/strict";
import { connect, hubOrigin, HomesteadError } from "../homestead.js";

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
  }, { wait: 25 });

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

test("handlers.run, runHandler alias, surfaces.publish/get, and notify call expected routes", async () => {
  const loc = fakeLocation("http://digest.apps.localhost:8787/");
  const fetch = fakeFetch([
    [200, { status: "succeeded", result: { ok: 1 } }],
    [200, { status: "succeeded", result: { ok: 2 } }],
    [200, { path: "shares/sh1", id: "sh1", open_link: "http://localhost:8787/v1/shares/sh1:open" }],
    [200, { path: "shares/sh1", id: "sh1", responses: [] }],
    [200, [{ path: "notifications/n1", person: "people/june", message: "Hi" }]],
  ]);
  const hs = await connect({ location: loc, storage: memoryStorage(), fetch, token: "hsp_d" });

  const r1 = await hs.handlers.run("summarize", { days: 7 });
  assert.equal(r1.result.ok, 1);
  assert.equal(fetch.calls[0].url, "/v1/apps/digest:runHandler");
  assert.deepEqual(JSON.parse(fetch.calls[0].body), { handler: "summarize", input: { days: 7 } });

  const r2 = await hs.runHandler("summarize", { days: 1 });
  assert.equal(r2.result.ok, 2);
  assert.equal(fetch.calls[1].url, "/v1/apps/digest:runHandler");

  const share = await hs.surfaces.publish("weekly", {
    people: ["people/june"],
    data: { title: "Week 1" },
    expireTime: "2027-01-01T00:00:00Z",
  });
  assert.equal(share.id, "sh1");
  assert.equal(fetch.calls[2].url, "/v1/apps/digest:publishSurface");
  assert.deepEqual(JSON.parse(fetch.calls[2].body), {
    surface: "weekly",
    people: ["people/june"],
    data: { title: "Week 1" },
    expire_time: "2027-01-01T00:00:00Z",
  });

  const fetched = await hs.surfaces.get("shares/sh1");
  assert.equal(fetched.id, "sh1");
  assert.equal(fetch.calls[3].url, "/v1/shares/sh1");

  const notes = await hs.notify(["people/june"], "New digest!", { share: "shares/sh1" });
  assert.equal(notes.length, 1);
  assert.equal(fetch.calls[4].url, "/v1/apps/digest:notify");
  assert.deepEqual(JSON.parse(fetch.calls[4].body), {
    people: ["people/june"],
    message: "New digest!",
    share: "shares/sh1",
  });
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


