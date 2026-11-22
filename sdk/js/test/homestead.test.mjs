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
