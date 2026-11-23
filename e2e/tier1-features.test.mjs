// Tier 1: Opaque-Box Feature Coverage E2E Tests (91 tests across all 17 task areas / 86 features).
// Runs strictly against compiled homestead-hub & homestead CLI binaries, real HTTP/SSE/OAuth/MCP/mDNS
// protocols, real sdk/js/homestead.js, and documented repository deliverables.

import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { after, before, describe, it } from 'node:test';
import { pathToFileURL } from 'node:url';

import {
  DNS_TYPE,
  REPO_ROOT,
  TINY_PNG_BASE64,
  TINY_PNG_BUFFER,
  buildTarGz,
  cleanupDir,
  collectionResolutions,
  computeBundleSha256,
  extractJsFunctionBody,
  extractJsStringLiterals,
  findHubCopyViolations,
  findTrustBadgeViolations,
  makeTempDir,
  probeMdnsService,
  readDirFiles,
  runCli,
  setSqliteSetting,
  startHub,
  startMockAnthropicServer,
  startMockLmStudioServer,
  startMockOllamaServer,
  startMockOpenAiServer,
  startMockRegistryServer,
  waitFor,
} from './harness.mjs';

function makeManifest(overrides) {
  return JSON.stringify(
    {
      manifest_version: 1,
      schema_version: 1,
      id: 'demo-app',
      display_name: 'Demo App',
      version: '1.0.0',
      permissions: [],
      collections: [],
      ...overrides,
    },
    null,
    2,
  );
}

// ===========================================================================
// Task 01 — Dynamic Collection Registry (5 tests)
// ===========================================================================
describe('Task 01 — Dynamic Collection Registry', () => {
  let hub;
  let adminToken;

  before(async () => {
    hub = await startHub();
    const setup = await hub.setup({
      homestead_name: 'Task 01 Homestead',
      admin_id: 'alex',
      display_name: 'Alex',
    });
    adminToken = setup.token;
  });

  after(async () => {
    if (hub) await hub.stop();
  });

  it('fresh Homestead starts with only people in GET /v1/types', async () => {
    const res = await hub.json('/v1/types', { token: adminToken });
    assert.equal(res.status, 200);
    const names = res.data.results.map((c) => c.name);
    assert.deepEqual(names, ['people']);
    assert.equal(res.data.results[0].id_prefix, 'pe');
  });

  it('admin POST /v1/types registers custom collection with all 9 Kind variants', async () => {
    const spec = {
      name: 'kitchen_logs',
      type_name: 'kitchen_log',
      id_prefix: 'kl',
      description: 'Kitchen activity entries with all 9 field kinds',
      fields: [
        { name: 'title', kind: 'string', required: true, description: 'Entry title' },
        { name: 'status', kind: 'enum', values: ['draft', 'active', 'done'], required: true },
        { name: 'servings', kind: 'number', required: false },
        { name: 'favorite', kind: 'bool', required: false },
        { name: 'cooked_time', kind: 'timestamp', required: false },
        { name: 'cost', kind: 'money', required: false },
        { name: 'chef', kind: 'reference', collection: 'people', required: false },
        { name: 'tags', kind: 'array', of: { kind: 'string' }, required: false },
        {
          name: 'nutrition',
          kind: 'object',
          required: false,
          fields: [
            { name: 'calories', kind: 'number', required: true },
            { name: 'measured_time', kind: 'timestamp', required: false },
            { name: 'ingredient_cost', kind: 'money', required: false },
          ],
        },
      ],
    };

    const createRes = await hub.json('/v1/types', {
      method: 'POST',
      token: adminToken,
      body: spec,
    });
    assert.equal(createRes.status, 200, createRes.text);
    assert.equal(createRes.data.name, 'kitchen_logs');
    assert.equal(createRes.data.id_prefix, 'kl');
    assert.equal(createRes.data.fields.length, 9);

    const listRes = await hub.json('/v1/types', { token: adminToken });
    assert.equal(listRes.status, 200);
    const found = listRes.data.results.find((c) => c.name === 'kitchen_logs');
    assert.ok(found, 'kitchen_logs should appear in GET /v1/types');
    assert.deepEqual(
      found.fields.map((f) => f.kind),
      ['string', 'enum', 'number', 'bool', 'timestamp', 'money', 'reference', 'array', 'object'],
    );
  });

  it('POST /v1/types auto-derives 2-letter id_prefix when omitted and generates matching IDs', async () => {
    const reg = await hub.json('/v1/types', {
      method: 'POST',
      token: adminToken,
      body: {
        name: 'recipes',
        type_name: 'recipe',
        fields: [{ name: 'title', kind: 'string', required: true }],
      },
    });
    assert.equal(reg.status, 200, reg.text);
    assert.match(reg.data.id_prefix, /^[a-z]{2}$/);
    assert.equal(reg.data.id_prefix, 're');

    const rec = await hub.json('/v1/recipes', {
      method: 'POST',
      token: adminToken,
      body: { title: 'Sourdough Bread' },
    });
    assert.equal(rec.status, 200, rec.text);
    assert.ok(rec.data.id.startsWith('re'), `expected id starting with "re", got ${rec.data.id}`);
    assert.equal(rec.data.path, `recipes/${rec.data.id}`);
  });

  it('full CRUD, CEL filter, order_by, ETag, revisions, and :undelete work on dynamic collection', async () => {
    const c1 = await hub.json('/v1/kitchen_logs', {
      method: 'POST',
      token: adminToken,
      body: {
        title: 'Pasta Night',
        status: 'active',
        servings: 4,
        favorite: true,
        cooked_time: '2026-10-09T10:30:00-07:00',
        cost: { amount: 18.5, currency_code: 'USD' },
        chef: 'people/alex',
        tags: ['italian', 'weeknight'],
        nutrition: {
          calories: 620,
          measured_time: '2026-10-09T11:00:00-07:00',
          ingredient_cost: { amount: 12.0, currency_code: 'USD' },
        },
      },
    });
    assert.equal(c1.status, 200, c1.text);
    assert.equal(c1.data.cooked_time, '2026-10-09T17:30:00Z');
    assert.equal(c1.data.nutrition.measured_time, '2026-10-09T18:00:00Z');
    assert.ok(c1.headers.etag, 'POST should return ETag header');

    const c2 = await hub.json('/v1/kitchen_logs', {
      method: 'POST',
      token: adminToken,
      body: { title: 'Oatmeal', status: 'done', servings: 2, favorite: false },
    });
    assert.equal(c2.status, 200, c2.text);

    // Filtered + ordered LIST
    const listRes = await hub.json(
      `/v1/kitchen_logs?filter=${encodeURIComponent('status == "active" && servings >= 4')}&order_by=-servings`,
      { token: adminToken },
    );
    assert.equal(listRes.status, 200, listRes.text);
    assert.equal(listRes.data.results.length, 1);
    assert.equal(listRes.data.results[0].id, c1.data.id);

    // PATCH with If-Match
    const patched = await hub.json(`/v1/kitchen_logs/${c1.data.id}`, {
      method: 'PATCH',
      token: adminToken,
      headers: {
        'Content-Type': 'application/merge-patch+json',
        'If-Match': c1.data.etag,
      },
      body: { servings: 6 },
    });
    assert.equal(patched.status, 200, patched.text);
    assert.equal(patched.data.servings, 6);
    assert.notEqual(patched.data.etag, c1.data.etag);

    // DELETE + GET 404 + :undelete + /revisions
    const delRes = await hub.json(`/v1/kitchen_logs/${c1.data.id}`, {
      method: 'DELETE',
      token: adminToken,
    });
    assert.equal(delRes.status, 200, delRes.text);
    assert.ok(delRes.data.delete_time);

    // AEP-164 soft delete: GET returns 200 with delete_time set; LIST omits deleted record
    const goneRes = await hub.json(`/v1/kitchen_logs/${c1.data.id}`, { token: adminToken });
    assert.equal(goneRes.status, 200, goneRes.text);
    assert.ok(goneRes.data.delete_time, 'soft-deleted GET must return delete_time');
    const listAfterDel = await hub.json('/v1/kitchen_logs', { token: adminToken });
    assert.equal(listAfterDel.status, 200, listAfterDel.text);
    assert.equal(
      listAfterDel.data.results.some((r) => r.id === c1.data.id),
      false,
      'soft-deleted record must be excluded from default LIST',
    );

    const undelRes = await hub.json(`/v1/kitchen_logs/${c1.data.id}:undelete`, {
      method: 'POST',
      token: adminToken,
      body: {},
    });
    assert.equal(undelRes.status, 200, undelRes.text);
    assert.equal(undelRes.data.delete_time, undefined);

    const revRes = await hub.json(`/v1/kitchen_logs/${c1.data.id}/revisions`, {
      token: adminToken,
    });
    assert.equal(revRes.status, 200, revRes.text);
    assert.equal(revRes.data.results.length, 4);
    assert.deepEqual(
      revRes.data.results.map((r) => r.op),
      ['undelete', 'delete', 'update', 'create'],
    );
  });

  it('dynamic collection and its records survive encrypted backup and live :restore', async () => {
    const rkRes = await hub.json('/v1/homestead:createRecoveryKey', {
      method: 'POST',
      token: adminToken,
      body: {},
    });
    assert.equal(rkRes.status, 200, rkRes.text);
    const recoveryKey = rkRes.data.recovery_key;
    assert.ok(recoveryKey);

    const bkRes = await hub.json('/v1/homestead:backup', {
      method: 'POST',
      token: adminToken,
      body: {},
    });
    assert.equal(bkRes.status, 200, bkRes.text);
    const dlRes = await hub.request(`/v1/backups/${encodeURIComponent(bkRes.data.name)}:download`, {
      method: 'GET',
      token: adminToken,
    });
    assert.equal(dlRes.status, 200);
    assert.equal(dlRes.body.subarray(0, 6).toString('ascii'), 'HSBK1\n');

    const restoredHub = await startHub();
    try {
      const restRes = await restoredHub.request('/v1/homestead:restore', {
        method: 'POST',
        headers: {
          'X-Setup-Code': restoredHub.setupCode,
          'X-Recovery-Key': recoveryKey,
          'Content-Type': 'application/octet-stream',
        },
        rawBody: dlRes.body,
      });
      assert.equal(restRes.status, 200, restRes.text);

      const signIn = await restoredHub.localSignIn('people/alex');
      const typesRes = await restoredHub.json('/v1/types', { token: signIn.token });
      assert.equal(typesRes.status, 200);
      const typeNames = typesRes.data.results.map((c) => c.name);
      assert.ok(typeNames.includes('kitchen_logs'), `missing kitchen_logs in ${typeNames}`);
      assert.ok(typeNames.includes('recipes'), `missing recipes in ${typeNames}`);

      const recList = await restoredHub.json('/v1/recipes', { token: signIn.token });
      assert.equal(recList.status, 200);
      assert.equal(recList.data.results.length, 1);
      assert.equal(recList.data.results[0].title, 'Sourdough Bread');
    } finally {
      await restoredHub.stop();
    }
  });
});

// ===========================================================================
// Task 02 — App Schema Manifests & Bindings (5 tests)
// ===========================================================================
describe('Task 02 — App Schema Manifests & Bindings', () => {
  let hub;
  let adminToken;

  const recipesCollection = {
    name: 'recipes',
    type_name: 'recipe',
    description: 'Household recipes',
    fields: [
      { name: 'title', kind: 'string', required: true },
      { name: 'servings', kind: 'number', required: false },
    ],
  };

  before(async () => {
    hub = await startHub();
    adminToken = (await hub.setup({ homestead_name: 'Task 02 Homestead' })).token;
  });

  after(async () => {
    if (hub) await hub.stop();
  });

  it('POST /v1/apps:previewInstall reports declared collections and canonical bundle digest', async () => {
    const files = {
      'manifest.json': makeManifest({
        id: 'chef-one',
        display_name: 'Chef One',
        permissions: ['recipes:write'],
        collections: [recipesCollection],
      }),
    };
    const res = await hub.previewApp(adminToken, files);
    assert.equal(res.status, 200, res.text);
    assert.equal(res.json.app, 'apps/chef-one');
    assert.equal(res.json.digest, computeBundleSha256(files));
    assert.ok(Array.isArray(res.json.review));
    // Preview reports declared collection metadata (collections or collection_previews)
    const previewJson = JSON.stringify(res.json);
    assert.ok(previewJson.includes('recipes'), `preview should mention declared collection: ${previewJson}`);
  });

  it('POST /v1/apps:install auto-provisions declared collections and identity bindings', async () => {
    const files = {
      'manifest.json': makeManifest({
        id: 'chef-one',
        display_name: 'Chef One',
        permissions: ['recipes:write'],
        collections: [recipesCollection],
      }),
    };
    const installRes = await hub.installApp(adminToken, files);
    assert.equal(installRes.status, 200, installRes.text);
    assert.equal(installRes.json.id, 'chef-one');

    const typesRes = await hub.json('/v1/types', { token: adminToken });
    assert.ok(typesRes.data.results.some((c) => c.name === 'recipes'));

    const bindRes = await hub.json('/v1/bindings?app=chef-one', { token: adminToken });
    assert.equal(bindRes.status, 200, bindRes.text);
    assert.equal(bindRes.data.results.length, 1);
    assert.equal(bindRes.data.results[0].app_collection, 'recipes');
    assert.equal(bindRes.data.results[0].target_collection, 'recipes');
  });

  it('second app declaring same collection name installs collision-free with sanitized namespaced target', async () => {
    const files = {
      'manifest.json': makeManifest({
        id: 'chef-two',
        display_name: 'Chef Two',
        permissions: ['recipes:write'],
        collections: [recipesCollection],
      }),
    };
    const installRes = await hub.installApp(adminToken, files);
    assert.equal(installRes.status, 200, installRes.text);

    const bindRes = await hub.json('/v1/bindings?app=chef-two', { token: adminToken });
    assert.equal(bindRes.status, 200, bindRes.text);
    assert.equal(bindRes.data.results.length, 1);
    assert.equal(bindRes.data.results[0].app_collection, 'recipes');
    assert.equal(bindRes.data.results[0].target_collection, 'chef_two_recipes');

    // App 2 writes to /v1/recipes and it lands cleanly in chef_two_recipes
    const { token: app2Token } = await hub.issueAppToken(adminToken, 'chef-two');
    const rec = await hub.json('/v1/recipes', {
      method: 'POST',
      token: app2Token,
      body: { title: 'Tacos' },
    });
    assert.equal(rec.status, 200, rec.text);
    assert.ok(rec.data.path.startsWith('recipes/'));

    const raw = await hub.json('/v1/chef_two_recipes', { token: adminToken });
    assert.equal(raw.status, 200);
    assert.equal(raw.data.results.length, 1);
    assert.equal(raw.data.results[0].title, 'Tacos');
  });

  it('admin GET, POST, and DELETE /v1/bindings manage bindings cleanly', async () => {
    const postRes = await hub.json('/v1/bindings', {
      method: 'POST',
      token: adminToken,
      body: {
        app_id: 'chef-two',
        app_collection: 'favorites',
        schema_version: 1,
        target_collection: 'recipes',
        filter: 'servings >= 2',
        defaults: { servings: 4 },
        field_map: { name: 'title', rating: 'ext.chef_two.rating' },
      },
    });
    assert.equal(postRes.status, 200, postRes.text);
    const bindingId = postRes.data.id;
    assert.ok(bindingId);
    assert.equal(postRes.data.target_collection, 'recipes');
    assert.equal(postRes.data.field_map.name, 'title');

    const getRes = await hub.json('/v1/bindings?app=chef-two&collection=recipes', {
      token: adminToken,
    });
    assert.equal(getRes.status, 200);
    assert.ok(getRes.data.results.some((b) => b.id === bindingId));

    const delRes = await hub.json(`/v1/bindings/${bindingId}`, {
      method: 'DELETE',
      token: adminToken,
    });
    assert.equal(delRes.status, 200, delRes.text);

    const afterDel = await hub.json('/v1/bindings?app=chef-two&collection=recipes', {
      token: adminToken,
    });
    assert.equal(afterDel.data.results.some((b) => b.id === bindingId), false);
  });

  it('POST /v1/apps/{id}:uninstall removes bindings while preserving household collection and strips ext on data=delete', async () => {
    // Write a record in recipes with ext.chef_one metadata
    const rec = await hub.json('/v1/recipes', {
      method: 'POST',
      token: adminToken,
      body: { title: 'Pancakes', servings: 3, ext: { chef_one: { pinned: true } } },
    });
    assert.equal(rec.status, 200, rec.text);

    const unRes = await hub.json('/v1/apps/chef-one:uninstall', {
      method: 'POST',
      token: adminToken,
      body: { data: 'delete' },
    });
    assert.equal(unRes.status, 200, unRes.text);
    assert.ok(unRes.data.records_cleaned >= 1);

    // Bindings for chef-one are removed
    const binds = await hub.json('/v1/bindings?app=chef-one', { token: adminToken });
    assert.equal(binds.status, 200);
    assert.equal(binds.data.results.length, 0);

    // Household collection & record survive, with ext.chef_one stripped
    const kept = await hub.json(`/v1/recipes/${rec.data.id}`, { token: adminToken });
    assert.equal(kept.status, 200);
    assert.equal(kept.data.title, 'Pancakes');
    assert.equal(kept.data.ext?.chef_one, undefined);
  });
});

// ===========================================================================
// Task 03 — Runtime Binding Translation & Sync (5 tests)
// ===========================================================================
describe('Task 03 — Runtime Binding Translation & Sync', () => {
  let hub;
  let adminToken;
  let appAToken;
  let appBToken;
  let sharedId;
  let lastEtag;

  before(async () => {
    hub = await startHub();
    adminToken = (await hub.setup({ homestead_name: 'Task 03 Homestead' })).token;

    // App A declares household `tasks`
    const installA = await hub.installApp(adminToken, {
      'manifest.json': makeManifest({
        id: 'task-master',
        display_name: 'Task Master',
        permissions: ['tasks:write'],
        collections: [
          {
            name: 'tasks',
            type_name: 'task',
            fields: [
              { name: 'title', kind: 'string', required: true },
              { name: 'done', kind: 'bool', required: false },
              { name: 'list', kind: 'string', required: false },
            ],
          },
        ],
      }),
    });
    assert.equal(installA.status, 200, installA.text);

    // App B (`chore-buddy`) binds `chores` -> `tasks` with filter, defaults, field_map, handler & trigger
    const installB = await hub.installApp(
      adminToken,
      {
        'manifest.json': makeManifest({
          id: 'chore-buddy',
          display_name: 'Chore Buddy',
          permissions: ['chores:write'],
          collections: [
            {
              name: 'chores',
              type_name: 'chore',
              fields: [
                { name: 'label', kind: 'string', required: true },
                { name: 'completed', kind: 'bool', required: false },
                { name: 'points', kind: 'number', required: false },
                { name: 'streak', kind: 'number', required: false },
              ],
            },
          ],
          handlers: [
            {
              id: 'create-and-list',
              file: 'handlers/run.js',
              from_pages: true,
            },
            {
              id: 'on-chore',
              file: 'handlers/trigger.js',
              triggers: [{ collection: 'chores', on: ['create'] }],
            },
          ],
        }),
        'handlers/run.js': `
function run(event) {
  const created = homestead.records.create('chores', {
    label: event.input.label,
    completed: false,
    points: 25
  });
  const listed = homestead.records.list('chores', { filter: 'completed == false' });
  return { createdPath: created.path, createdLabel: created.label, count: listed.results.length };
}
`,
        'handlers/trigger.js': `
function run(event) {
  homestead.state.update({ last_trigger_path: event.path, last_trigger_label: event.record.label });
}
`,
      },
      {
        chores: collectionResolutions.bindExisting({
          target_collection: 'tasks',
          filter: 'list == "Chores"',
          defaults: { list: 'Chores' },
          field_map: {
            label: 'title',
            completed: 'done',
            points: 'ext.chore_buddy.points',
          },
        }),
      },
    );
    assert.equal(installB.status, 200, installB.text);

    appAToken = (await hub.issueAppToken(adminToken, 'task-master')).token;
    appBToken = (await hub.issueAppToken(adminToken, 'chore-buddy')).token;
  });

  after(async () => {
    if (hub) await hub.stop();
  });

  it('bound app create applies defaults, translates field_map, and spills unmapped fields to ext.<ns>', async () => {
    const res = await hub.json('/v1/chores', {
      method: 'POST',
      token: appBToken,
      body: { label: 'Take out trash', completed: false, points: 10, streak: 3 },
    });
    assert.equal(res.status, 200, res.text);
    assert.ok(res.data.path.startsWith('chores/'));
    assert.equal(res.data.label, 'Take out trash');
    assert.equal(res.data.completed, false);
    assert.equal(res.data.points, 10);
    assert.equal(res.data.streak, 3);
    sharedId = res.data.id;
    lastEtag = res.data.etag;

    // Inspect underlying unified `tasks` record via App A
    const raw = await hub.json(`/v1/tasks/${sharedId}`, { token: appAToken });
    assert.equal(raw.status, 200, raw.text);
    assert.equal(raw.data.title, 'Take out trash');
    assert.equal(raw.data.done, false);
    assert.equal(raw.data.list, 'Chores');
    assert.equal(raw.data.ext.chore_buddy.points, 10);
    assert.equal(raw.data.ext.chore_buddy.streak, 3);
  });

  it('App A update is visible via App B translated CEL filter and order_by', async () => {
    const up = await hub.json(`/v1/tasks/${sharedId}`, {
      method: 'PATCH',
      token: appAToken,
      headers: { 'Content-Type': 'application/merge-patch+json' },
      body: { done: true },
    });
    assert.equal(up.status, 200, up.text);
    lastEtag = up.data.etag;

    // Create a second chore & a non-chore task in App A
    await hub.json('/v1/tasks', {
      method: 'POST',
      token: appAToken,
      body: { title: 'Aardvark scrub', done: true, list: 'Chores' },
    });
    await hub.json('/v1/tasks', {
      method: 'POST',
      token: appAToken,
      body: { title: 'Buy milk', done: true, list: 'Groceries' },
    });

    const q = await hub.json(
      `/v1/chores?filter=${encodeURIComponent('completed == true')}&order_by=-label`,
      { token: appBToken },
    );
    assert.equal(q.status, 200, q.text);
    assert.equal(q.data.results.length, 2);
    assert.equal(q.data.results[0].label, 'Take out trash');
    assert.equal(q.data.results[1].label, 'Aardvark scrub');
    assert.equal(q.data.results[0].completed, true);
  });

  it('PATCH through binding updates mapped and ext fields with ETag preserved', async () => {
    const p = await hub.json(`/v1/chores/${sharedId}`, {
      method: 'PATCH',
      token: appBToken,
      headers: {
        'Content-Type': 'application/merge-patch+json',
        'If-Match': lastEtag,
      },
      body: { label: 'Take out recycling', points: 20 },
    });
    assert.equal(p.status, 200, p.text);
    assert.equal(p.data.label, 'Take out recycling');
    assert.equal(p.data.points, 20);
    assert.notEqual(p.data.etag, lastEtag);

    const raw = await hub.json(`/v1/tasks/${sharedId}`, { token: appAToken });
    assert.equal(raw.data.title, 'Take out recycling');
    assert.equal(raw.data.ext.chore_buddy.points, 20);
    assert.equal(raw.data.list, 'Chores');
  });

  it('GET /v1/changes projects upsert under app_collection and emits remove when record leaves binding.filter', async () => {
    const cur0 = await hub.json('/v1/changes', { token: appBToken });
    assert.equal(cur0.status, 200);
    const since = cur0.data.next_cursor;

    // Update still matching binding.filter -> upsert projected as chores/<id>
    await hub.json(`/v1/tasks/${sharedId}`, {
      method: 'PATCH',
      token: appAToken,
      headers: { 'Content-Type': 'application/merge-patch+json' },
      body: { done: false },
    });
    const feed1 = await hub.json(`/v1/changes?since=${encodeURIComponent(since)}`, {
      token: appBToken,
    });
    assert.equal(feed1.status, 200);
    const up = feed1.data.results.find((e) => e.path === `chores/${sharedId}`);
    assert.ok(up, `expected upsert for chores/${sharedId}: ${feed1.text}`);
    assert.equal(up.op, 'upsert');
    assert.equal(up.record.label, 'Take out recycling');
    assert.equal(up.record.completed, false);

    // Move record out of binding.filter (list: "Chores" -> "Groceries") -> remove
    await hub.json(`/v1/tasks/${sharedId}`, {
      method: 'PATCH',
      token: appAToken,
      headers: { 'Content-Type': 'application/merge-patch+json' },
      body: { list: 'Groceries' },
    });
    const feed2 = await hub.json(`/v1/changes?since=${encodeURIComponent(feed1.data.next_cursor)}`, {
      token: appBToken,
    });
    assert.equal(feed2.status, 200);
    const rem = feed2.data.results.find((e) => e.path === `chores/${sharedId}`);
    assert.ok(rem, `expected remove for chores/${sharedId}: ${feed2.text}`);
    assert.equal(rem.op, 'remove');
  });

  it('QuickJS handler homestead.records and record_changed trigger translate bindings cleanly', async () => {
    const runRes = await hub.json('/v1/apps/chore-buddy:runHandler', {
      method: 'POST',
      token: adminToken,
      body: { handler: 'create-and-list', input: { label: 'Vacuum stairs' } },
    });
    assert.equal(runRes.status, 200, runRes.text);
    assert.equal(runRes.data.status, 'succeeded', runRes.text);
    assert.ok(runRes.data.result.createdPath.startsWith('chores/'));
    assert.equal(runRes.data.result.createdLabel, 'Vacuum stairs');
    assert.ok(runRes.data.result.count >= 1);

    // Create matching task from App A -> should fire chore-buddy's `on_chore` trigger with projected record
    const created = await hub.json('/v1/tasks', {
      method: 'POST',
      token: appAToken,
      body: { title: 'Water plants', done: false, list: 'Chores' },
    });
    assert.equal(created.status, 200);

    const state = await waitFor(
      async () => {
        const s = await hub.json('/v1/apps/chore-buddy/state', { token: adminToken });
        if (s.status === 200 && s.data.values?.last_trigger_label === 'Water plants') {
          return s.data.values;
        }
        return null;
      },
      { label: 'chore-buddy trigger projection' },
    );
    assert.equal(state.last_trigger_path, `chores/${created.data.id}`);
    assert.equal(state.last_trigger_label, 'Water plants');
  });
});

// ===========================================================================
// Task 04 — Native Sign-In Schema Handshake & Overlaps (5 tests)
// ===========================================================================
describe('Task 04 — Native Sign-In Schema Handshake & Overlaps', () => {
  let hub;
  let adminToken;
  let memberToken;

  const nativeChoresSchema = [
    {
      name: 'chores',
      type_name: 'chore',
      description: 'Daily household chores',
      fields: [
        { name: 'label', kind: 'string', required: true },
        { name: 'completed', kind: 'bool', required: false },
        { name: 'points', kind: 'number', required: false },
      ],
    },
  ];

  before(async () => {
    hub = await startHub();
    adminToken = (await hub.setup({ homestead_name: 'Task 04 Homestead' })).token;
    memberToken = (
      await hub.createPersonAndClaim(adminToken, {
        id: 'maya',
        display_name: 'Maya',
        role: 'member',
      })
    ).token;

    // Seed existing household `tasks` collection to test overlap suggestions
    const reg = await hub.json('/v1/types', {
      method: 'POST',
      token: adminToken,
      body: {
        name: 'tasks',
        type_name: 'task',
        description: 'Family tasks and chores',
        fields: [
          { name: 'title', kind: 'string', required: true },
          { name: 'done', kind: 'bool', required: false },
          { name: 'list', kind: 'string', required: false },
        ],
      },
    });
    assert.equal(reg.status, 200, reg.text);
  });

  after(async () => {
    if (hub) await hub.stop();
  });

  it('POST /oauth/register accepts schema_version and collections without a website', async () => {
    const res = await hub.json('/oauth/register', {
      method: 'POST',
      body: {
        client_name: 'Chorely Phone',
        redirect_uris: ['app.chorely:/oauth'],
        scopes: ['chores:write'],
        schema_version: 1,
        collections: nativeChoresSchema,
      },
    });
    assert.equal(res.status, 201, res.text);
    assert.ok(res.data.client_id.startsWith('hoc_'));
    assert.equal(res.data.client_name, 'Chorely Phone');
  });

  it('member PKCE OAuth sign-in queues pending approval with schema_version, collections, and overlap_suggestions', async () => {
    const flow = await hub.oauthFlow({
      clientName: 'Chorely Member',
      redirectUri: 'app.chorely.member:/oauth',
      scope: 'chores:write',
      schemaVersion: 1,
      collections: nativeChoresSchema,
      approverToken: memberToken,
      stopBeforeAdminApprove: true,
    });
    assert.ok(flow.accessToken.startsWith('hso_'));

    const approvalsRes = await hub.json('/v1/app-approvals', { token: adminToken });
    assert.equal(approvalsRes.status, 200, approvalsRes.text);
    const pending = approvalsRes.data.results.find((a) => a.client_id === flow.clientId);
    assert.ok(pending, 'expected pending approval for member-authorized native app');
    assert.equal(pending.state, 'pending');
    assert.equal(pending.schema_version, 1);
    assert.equal(pending.collections.length, 1);
    assert.equal(pending.collections[0].name, 'chores');
    assert.ok(Array.isArray(pending.overlap_suggestions));
    const overlap = pending.overlap_suggestions.find((o) => o.target_collection === 'tasks');
    assert.ok(overlap, `expected overlap suggestion targeting tasks: ${JSON.stringify(pending.overlap_suggestions)}`);
    assert.ok(overlap.field_map && typeof overlap.field_map === 'object');
  });

  it('GET /v1/oauth-requests/{id} exposes declared collections and overlap_suggestions before approval', async () => {
    const flow = await hub.oauthFlow({
      clientName: 'Chorely Inspect',
      redirectUri: 'app.chorely.inspect:/oauth',
      scope: 'chores:write',
      schemaVersion: 1,
      collections: nativeChoresSchema,
      approverToken: memberToken,
      stopBeforeAdminApprove: true,
    });
    assert.equal(flow.oauthRequest.schema_version, 1);
    assert.equal(flow.oauthRequest.collections.length, 1);
    assert.equal(flow.oauthRequest.collections[0].name, 'chores');
    assert.ok(
      flow.oauthRequest.overlap_suggestions.some((o) => o.target_collection === 'tasks'),
      `expected tasks overlap in oauth-request: ${JSON.stringify(flow.oauthRequest.overlap_suggestions)}`,
    );
  });

  it('admin approval with Share (BindExisting) binds native app onto existing household collection', async () => {
    const flow = await hub.oauthFlow({
      clientName: 'Chorely Shared',
      redirectUri: 'app.chorely.shared:/oauth',
      scope: 'chores:write',
      schemaVersion: 1,
      collections: nativeChoresSchema,
      approverToken: memberToken,
      adminToken,
      collectionResolutions: {
        chores: collectionResolutions.bindExisting({
          target_collection: 'tasks',
          defaults: { list: 'Chores' },
          field_map: { label: 'title', completed: 'done' },
        }),
      },
    });
    assert.equal(flow.approval.state, 'approved');

    const created = await hub.json('/v1/chores', {
      method: 'POST',
      token: flow.accessToken,
      body: { label: 'Fold laundry', completed: false, points: 5 },
    });
    assert.equal(created.status, 200, created.text);
    assert.equal(created.data.label, 'Fold laundry');

    const rawTask = await hub.json(`/v1/tasks/${created.data.id}`, { token: adminToken });
    assert.equal(rawTask.status, 200, rawTask.text);
    assert.equal(rawTask.data.title, 'Fold laundry');
    assert.equal(rawTask.data.list, 'Chores');
  });

  it('admin approval with Keep Separate (CreateSeparate) provisions isolated bound collection', async () => {
    const flow = await hub.oauthFlow({
      clientName: 'Chorely Separate',
      redirectUri: 'app.chorely.separate:/oauth',
      scope: 'chores:write',
      schemaVersion: 1,
      collections: nativeChoresSchema,
      approverToken: memberToken,
      adminToken,
      collectionResolutions: {
        chores: collectionResolutions.createSeparate('private_chores'),
      },
    });
    assert.equal(flow.approval.state, 'approved');

    const typesRes = await hub.json('/v1/types', { token: adminToken });
    assert.ok(typesRes.data.results.some((c) => c.name === 'private_chores'));

    const created = await hub.json('/v1/chores', {
      method: 'POST',
      token: flow.accessToken,
      body: { label: 'Clean desk', completed: true, points: 2 },
    });
    assert.equal(created.status, 200, created.text);

    // Must land in private_chores, NOT tasks
    const inPriv = await hub.json(`/v1/private_chores/${created.data.id}`, { token: adminToken });
    assert.equal(inPriv.status, 200);
    const inTasks = await hub.json(`/v1/tasks/${created.data.id}`, { token: adminToken });
    assert.equal(inTasks.status, 404);
  });

  it('console UI wires overlap approval cards (Share vs Keep separate) and inline admin /v1/oauth-requests/:approve accepts collection_resolutions', async () => {
    const appJsPath = path.join(REPO_ROOT, 'crates/hub/console/app.js');
    execFileSync(process.execPath, ['--check', appJsPath]);
    const appJs = fs.readFileSync(appJsPath, 'utf8');

    const connectBody = extractJsFunctionBody(appJs, 'connectAppView');
    const appsBody = extractJsFunctionBody(appJs, 'appsView');
    assert.ok(connectBody, 'connectAppView function not found in crates/hub/console/app.js');
    assert.ok(appsBody, 'appsView function not found in crates/hub/console/app.js');

    assert.ok(appJs.includes('overlap_suggestions'), 'console app.js must read overlap_suggestions');
    assert.ok(appJs.includes('collection_resolutions'), 'console app.js must submit collection_resolutions');

    const literals = extractJsStringLiterals(appJs);
    assert.ok(
      literals.some((l) => l.value === 'radio') || /type\s*=\s*["']radio["']/i.test(appJs),
      'console app.js must render radio choices for overlap resolution',
    );
    assert.ok(
      literals.some((l) => /\bshare\s+with\b/i.test(l.value)),
      'console app.js must offer "Share with ..." choice in overlap cards',
    );
    assert.ok(
      literals.some((l) => /\bkeep\s+separate\b/i.test(l.value)),
      'console app.js must offer "Keep separate" choice in overlap cards',
    );

    const viewUsesOverlaps = (body) => {
      if (/overlap_suggestions|collection_resolutions/.test(body)) return true;
      const calls = body.match(/\b([A-Za-z_$][A-Za-z0-9_$]*)\s*\(/g) || [];
      for (const raw of calls) {
        const fnName = raw.replace(/\s*\($/, '');
        if (fnName === 'h' || fnName === 'api') continue;
        const helperBody = extractJsFunctionBody(appJs, fnName);
        if (helperBody && /overlap_suggestions|collection_resolutions/.test(helperBody)) {
          return true;
        }
      }
      return false;
    };
    assert.ok(
      viewUsesOverlaps(connectBody),
      'connectAppView must wire overlap_suggestions / collection_resolutions (directly or via helper)',
    );
    assert.ok(
      viewUsesOverlaps(appsBody),
      'appsView must wire overlap_suggestions / collection_resolutions (directly or via helper)',
    );

    // Live check of connectAppView's inline admin approval route: POST /v1/oauth-requests/{id}:approve
    const directFlow = await hub.oauthFlow({
      clientName: 'Chorely Admin Direct',
      redirectUri: 'app.chorely.direct:/oauth',
      scope: 'chores:write',
      schemaVersion: 1,
      collections: nativeChoresSchema,
      approverToken: adminToken,
      adminToken,
      collectionResolutions: {
        chores: collectionResolutions.bindExisting({
          target_collection: 'tasks',
          defaults: { list: 'Chores' },
          field_map: { label: 'title', completed: 'done' },
        }),
      },
    });
    const created = await hub.json('/v1/chores', {
      method: 'POST',
      token: directFlow.accessToken,
      body: { label: 'Water plants', completed: false, points: 3 },
    });
    assert.equal(created.status, 200, created.text);

    const rawTask = await hub.json(`/v1/tasks/${created.data.id}`, { token: adminToken });
    assert.equal(rawTask.status, 200, rawTask.text);
    assert.equal(rawTask.data.title, 'Water plants');
    assert.equal(rawTask.data.list, 'Chores');
  });
});

// ===========================================================================
// Task 05 — Two-Tier Schema Evolution (5 tests)
// ===========================================================================
describe('Task 05 — Two-Tier Schema Evolution', () => {
  let hub;
  let adminToken;
  let appToken;
  let appId;

  const v1Schema = [
    {
      name: 'dishes',
      type_name: 'dish',
      fields: [
        { name: 'title', kind: 'string', required: true },
        { name: 'meal', kind: 'enum', values: ['breakfast', 'dinner'], required: true },
      ],
    },
  ];

  const v2AdditiveSchema = [
    {
      name: 'dishes',
      type_name: 'dish',
      description: 'Updated description',
      fields: [
        { name: 'title', kind: 'string', required: true },
        { name: 'meal', kind: 'enum', values: ['breakfast', 'lunch', 'dinner'], required: false },
        { name: 'prep_minutes', kind: 'number', required: false },
      ],
    },
    {
      name: 'pantry_notes',
      type_name: 'pantry_note',
      fields: [{ name: 'body', kind: 'string', required: true }],
    },
  ];

  const v3BreakingSchema = [
    {
      name: 'dishes',
      type_name: 'dish',
      fields: [
        { name: 'title', kind: 'string', required: true },
        { name: 'meal', kind: 'enum', values: ['dinner'], required: true }, // removed values + tightened required
        { name: 'prep_minutes', kind: 'string', required: false }, // kind changed number -> string
      ],
    },
  ];

  before(async () => {
    hub = await startHub();
    adminToken = (await hub.setup({ homestead_name: 'Task 05 Homestead' })).token;
    const flow = await hub.oauthFlow({
      clientName: 'MenuApp',
      redirectUri: 'app.menuapp:/oauth',
      scope: 'dishes:write',
      schemaVersion: 1,
      collections: v1Schema,
      approverToken: adminToken,
    });
    appToken = flow.accessToken;
    appId = flow.appId;
    assert.ok(appId, 'expected discovered appId from /v1/sessions/current');
  });

  after(async () => {
    if (hub) await hub.stop();
  });

  it('POST /v1/apps/{id}:syncSchema with identical schema returns status unchanged', async () => {
    const res = await hub.json(`/v1/apps/${appId}:syncSchema`, {
      method: 'POST',
      token: appToken,
      body: { schema_version: 1, collections: v1Schema },
    });
    assert.equal(res.status, 200, res.text);
    assert.equal(res.data.status, 'unchanged');
    assert.equal(res.data.schema_version, 1);
  });

  it('Tier 1 additive :syncSchema auto-applies optional field, enum value, relaxed required, and new collection', async () => {
    const res = await hub.json(`/v1/apps/${appId}:syncSchema`, {
      method: 'POST',
      token: appToken,
      body: { schema_version: 2, collections: v2AdditiveSchema },
    });
    assert.equal(res.status, 200, res.text);
    assert.equal(res.data.status, 'applied');
    assert.equal(res.data.schema_version, 2);

    const typesRes = await hub.json('/v1/types', { token: adminToken });
    const dishes = typesRes.data.results.find((c) => c.name === 'dishes');
    assert.ok(dishes.fields.some((f) => f.name === 'prep_minutes'));
    const mealField = dishes.fields.find((f) => f.name === 'meal');
    assert.ok(mealField.values.includes('lunch'));
    assert.equal(mealField.required, false);
    assert.ok(typesRes.data.results.some((c) => c.name === 'pantry_notes'));
  });

  it('Tier 1 additive :syncSchema logs schema.auto_evolve in GET /v1/auth-events', async () => {
    const evRes = await hub.json('/v1/auth-events', { token: adminToken });
    assert.equal(evRes.status, 200, evRes.text);
    const match = evRes.data.results.find((e) => e.action === 'schema.auto_evolve');
    assert.ok(match, `expected schema.auto_evolve in auth-events: ${evRes.text}`);
  });

  it('concurrent X-Homestead-Schema-Version 1 and 2 devices read and write same underlying records cleanly', async () => {
    // Device running v1 creates a record
    const v1Create = await hub.json('/v1/dishes', {
      method: 'POST',
      token: appToken,
      headers: { 'X-Homestead-Schema-Version': '1' },
      body: { title: 'French Toast', meal: 'breakfast' },
    });
    assert.equal(v1Create.status, 200, v1Create.text);

    // Device running v2 reads it and patches the new v2 optional field
    const v2Patch = await hub.json(`/v1/dishes/${v1Create.data.id}`, {
      method: 'PATCH',
      token: appToken,
      headers: {
        'X-Homestead-Schema-Version': '2',
        'Content-Type': 'application/merge-patch+json',
      },
      body: { prep_minutes: 15 },
    });
    assert.equal(v2Patch.status, 200, v2Patch.text);
    assert.equal(v2Patch.data.prep_minutes, 15);

    // Device running v1 still reads the unified record cleanly
    const v1Read = await hub.json(`/v1/dishes/${v1Create.data.id}`, {
      token: appToken,
      headers: { 'X-Homestead-Schema-Version': '1' },
    });
    assert.equal(v1Read.status, 200, v1Read.text);
    assert.equal(v1Read.data.title, 'French Toast');
    assert.equal(v1Read.data.meal, 'breakfast');
  });

  it('Tier 2 breaking :syncSchema returns pending_approval proposal, approving applies migration, and :revert restores prior schema', async () => {
    const syncRes = await hub.json(`/v1/apps/${appId}:syncSchema`, {
      method: 'POST',
      token: appToken,
      body: { schema_version: 3, collections: v3BreakingSchema },
    });
    assert.equal(syncRes.status, 200, syncRes.text);
    assert.equal(syncRes.data.status, 'pending_approval');
    assert.match(syncRes.data.proposal, /^proposals\/pr/);

    // Collection must remain unchanged while proposal is open
    const beforeApprove = await hub.json('/v1/types', { token: adminToken });
    const dishesBefore = beforeApprove.data.results.find((c) => c.name === 'dishes');
    assert.equal(dishesBefore.fields.find((f) => f.name === 'prep_minutes').kind, 'number');

    const propRes = await hub.json(`/v1/${syncRes.data.proposal}`, { token: adminToken });
    assert.equal(propRes.status, 200);
    assert.equal(propRes.data.kind, 'schema_migration');
    assert.equal(propRes.data.state, 'open');

    const approveRes = await hub.json(`/v1/${syncRes.data.proposal}:approve`, {
      method: 'POST',
      token: adminToken,
      body: {},
    });
    assert.equal(approveRes.status, 200, approveRes.text);
    assert.equal(approveRes.data.state, 'applied');

    const afterApprove = await hub.json('/v1/types', { token: adminToken });
    const dishesAfter = afterApprove.data.results.find((c) => c.name === 'dishes');
    assert.equal(dishesAfter.fields.find((f) => f.name === 'prep_minutes').kind, 'string');

    // Revert the applied schema_migration proposal -> restores prior field kind & logs proposal.revert
    const revertRes = await hub.json(`/v1/${syncRes.data.proposal}:revert`, {
      method: 'POST',
      token: adminToken,
      body: {},
    });
    assert.equal(revertRes.status, 200, revertRes.text);
    assert.equal(revertRes.data.state, 'reverted');

    const afterRevert = await hub.json('/v1/types', { token: adminToken });
    assert.equal(afterRevert.status, 200, afterRevert.text);
    const dishesReverted = afterRevert.data.results.find((c) => c.name === 'dishes');
    assert.equal(dishesReverted.fields.find((f) => f.name === 'prep_minutes').kind, 'number');

    const revEvents = await hub.json('/v1/auth-events', { token: adminToken });
    assert.equal(revEvents.status, 200, revEvents.text);
    assert.ok(
      revEvents.data.results.some(
        (e) => e.action === 'proposal.revert' && JSON.stringify(e).includes(syncRes.data.proposal),
      ),
      `expected proposal.revert in auth-events: ${revEvents.text}`,
    );
  });

  it('POST /v1/apps:previewInstall classifies additive vs breaking schema upgrades on bundled apps', async () => {
    const v1Inst = await hub.installApp(adminToken, {
      'manifest.json': makeManifest({
        id: 'menu-bundle',
        display_name: 'Menu Bundle',
        version: '1.0.0',
        schema_version: 1,
        permissions: ['menu_cards:write'],
        collections: [
          {
            name: 'menu_cards',
            type_name: 'menu_card',
            fields: [
              { name: 'title', kind: 'string', required: true },
              { name: 'price', kind: 'number', required: false },
            ],
          },
        ],
      }),
    });
    assert.equal(v1Inst.status, 200, v1Inst.text);

    // Additive bundled upgrade (v1.1.0 adds optional `notes`)
    const additive = await hub.previewApp(adminToken, {
      'manifest.json': makeManifest({
        id: 'menu-bundle',
        display_name: 'Menu Bundle',
        version: '1.1.0',
        schema_version: 2,
        permissions: ['menu_cards:write'],
        collections: [
          {
            name: 'menu_cards',
            type_name: 'menu_card',
            fields: [
              { name: 'title', kind: 'string', required: true },
              { name: 'price', kind: 'number', required: false },
              { name: 'notes', kind: 'string', required: false },
            ],
          },
        ],
      }),
    });
    assert.equal(additive.status, 200, additive.text);
    assert.equal(additive.json.current_version, '1.0.0');

    // Breaking bundled upgrade (v2.0.0 changes `price` number -> string)
    const breaking = await hub.previewApp(adminToken, {
      'manifest.json': makeManifest({
        id: 'menu-bundle',
        display_name: 'Menu Bundle',
        version: '2.0.0',
        schema_version: 2,
        permissions: ['menu_cards:write'],
        collections: [
          {
            name: 'menu_cards',
            type_name: 'menu_card',
            fields: [
              { name: 'title', kind: 'string', required: true },
              { name: 'price', kind: 'string', required: false },
            ],
          },
        ],
      }),
    });
    assert.equal(breaking.status, 200, breaking.text);
    assert.equal(breaking.json.current_version, '1.0.0');

    if (additive.json.schema_diff) {
      assert.equal(additive.json.schema_diff.tier, 'additive');
      assert.ok(Array.isArray(additive.json.schema_diff.changes) && additive.json.schema_diff.changes.length >= 1);
    }
    if (breaking.json.schema_diff) {
      assert.equal(breaking.json.schema_diff.tier, 'breaking');
      assert.ok(Array.isArray(breaking.json.schema_diff.changes) && breaking.json.schema_diff.changes.length >= 1);
    }

    const addStr = JSON.stringify(additive.json).toLowerCase();
    const brkStr = JSON.stringify(breaking.json).toLowerCase();
    assert.notEqual(addStr, brkStr, 'additive and breaking upgrade previews must differ');
    assert.ok(addStr.includes('additive'), `expected additive classification in ${additive.text}`);
    assert.equal(
      addStr.includes('breaking'),
      false,
      `additive upgrade must not be labeled breaking: ${additive.text}`,
    );
    assert.ok(
      brkStr.includes('breaking') || brkStr.includes('migration'),
      `expected breaking classification in ${breaking.text}`,
    );
  });
});

// ===========================================================================
// Task 06 — Agent Meshing, Generic Steward & Bridges (5 tests)
// ===========================================================================
describe('Task 06 — Agent Meshing, Generic Steward & Bridges', () => {
  let hub;
  let adminToken;
  let agentToken;

  before(async () => {
    hub = await startHub();
    adminToken = (await hub.setup({ homestead_name: 'Task 06 Homestead' })).token;

    // Register dynamic collections for Generic Steward duplicate + repoint test
    const vRes = await hub.json('/v1/types', {
      method: 'POST',
      token: adminToken,
      body: {
        name: 'vendors',
        type_name: 'vendor',
        fields: [
          { name: 'name', kind: 'string', required: true },
          { name: 'total', kind: 'money', required: false },
        ],
      },
    });
    assert.equal(vRes.status, 200, vRes.text);

    const oRes = await hub.json('/v1/types', {
      method: 'POST',
      token: adminToken,
      body: {
        name: 'orders',
        type_name: 'order',
        fields: [
          { name: 'title', kind: 'string', required: true },
          { name: 'vendor', kind: 'reference', collection: 'vendors', required: false },
        ],
      },
    });
    assert.equal(oRes.status, 200, oRes.text);

    // Connect an OAuth MCP build agent
    const agentFlow = await hub.oauthFlow({
      clientName: 'Meshing Agent',
      redirectUri: 'http://127.0.0.1:44111/cb',
      scope: 'build',
      approverToken: adminToken,
    });
    agentToken = agentFlow.accessToken;
  });

  after(async () => {
    if (hub) await hub.stop();
  });

  it('Generic Steward POST /v1/homestead:runSteward detects duplicates on custom collection and proposes reference repointing', async () => {
    // Use explicit ordered IDs so same-second create_time tie-breaking deterministically keeps v1 and drops v2
    const v1 = await hub.json('/v1/vendors?id=ve-bakery-1', {
      method: 'POST',
      token: adminToken,
      body: { name: 'Corner Bakery', total: { amount: 24.5, currency_code: 'USD' } },
    });
    const v2 = await hub.json('/v1/vendors?id=ve-bakery-2', {
      method: 'POST',
      token: adminToken,
      body: { name: 'Corner Bakery', total: { amount: 24.5, currency_code: 'USD' } },
    });
    assert.equal(v1.status, 200);
    assert.equal(v2.status, 200);

    const ord = await hub.json('/v1/orders', {
      method: 'POST',
      token: adminToken,
      body: { title: 'Baguettes', vendor: v2.data.path },
    });
    assert.equal(ord.status, 200);

    const stewardRes = await hub.json('/v1/homestead:runSteward', {
      method: 'POST',
      token: adminToken,
      body: {},
    });
    assert.equal(stewardRes.status, 200, stewardRes.text);
    assert.ok(stewardRes.data.duplicates_found >= 1, stewardRes.text);
    assert.ok(stewardRes.data.proposed.length >= 1);

    const prop = await hub.json(`/v1/${stewardRes.data.proposed[0]}`, { token: adminToken });
    assert.equal(prop.status, 200);
    // Proposal should include repointing the order reference
    const propStr = JSON.stringify(prop.data);
    assert.ok(propStr.includes(ord.data.path), `expected repoint of ${ord.data.path} in ${propStr}`);
  });

  it('QuickJS handler homestead.links create, list, and delete manage record links', async () => {
    const install = await hub.installApp(adminToken, {
      'manifest.json': makeManifest({
        id: 'link-tester',
        display_name: 'Link Tester',
        permissions: ['vendors:write', 'orders:write'],
        handlers: [{ id: 'check-links', file: 'handlers/links.js', from_pages: true }],
      }),
      'handlers/links.js': `
function run(event) {
  const v = homestead.records.create('vendors', { name: 'Link Vendor' });
  const o = homestead.records.create('orders', { title: 'Link Order' });
  homestead.links.create(v.path, 'supplied', o.path);
  const afterCreate = homestead.links.list(v.path, { relation: 'supplied' });
  homestead.links.delete(v.path, 'supplied', o.path);
  const afterDelete = homestead.links.list(v.path, { relation: 'supplied' });
  return { afterCreate, afterDelete, from: v.path, to: o.path };
}
`,
    });
    assert.equal(install.status, 200, install.text);

    const runRes = await hub.json('/v1/apps/link-tester:runHandler', {
      method: 'POST',
      token: adminToken,
      body: { handler: 'check-links' },
    });
    assert.equal(runRes.status, 200, runRes.text);
    assert.equal(runRes.data.status, 'succeeded', runRes.text);
    assert.equal(runRes.data.result.afterCreate.length, 1);
    assert.equal(runRes.data.result.afterDelete.length, 0);
  });

  it('Reactive Bridge handler receives trigger event with actor and creates linked records', async () => {
    const install = await hub.installApp(adminToken, {
      'manifest.json': makeManifest({
        id: 'meal-bridge',
        display_name: 'Meal Bridge',
        permissions: ['meal_plans:read', 'shopping_list:write'],
        collections: [
          {
            name: 'meal_plans',
            type_name: 'meal_plan',
            fields: [
              { name: 'dish', kind: 'string', required: true },
              { name: 'ingredient', kind: 'string', required: true },
            ],
          },
          {
            name: 'shopping_list',
            type_name: 'shopping_item',
            description: 'Household shopping and grocery list',
            fields: [
              { name: 'item', kind: 'string', required: true },
              { name: 'checked', kind: 'bool', required: false },
              { name: 'triggered_by', kind: 'string', required: false },
            ],
          },
        ],
        handlers: [
          {
            id: 'sync-meal',
            file: 'handlers/bridge.js',
            triggers: [{ collection: 'meal_plans', on: ['create'] }],
          },
        ],
      }),
      'handlers/bridge.js': `
function run(event) {
  const existing = homestead.links.list(event.path, { relation: 'needs_ingredient' });
  if (existing.length > 0) return;
  const g = homestead.records.create('shopping_list', {
    item: event.record.ingredient,
    triggered_by: event.actor || ''
  });
  homestead.links.create(event.path, 'needs_ingredient', g.path);
}
`,
    });
    assert.equal(install.status, 200, install.text);

    const meal = await hub.json('/v1/meal_plans', {
      method: 'POST',
      token: adminToken,
      body: { dish: 'Pesto Pasta', ingredient: 'Fresh Basil' },
    });
    assert.equal(meal.status, 200, meal.text);

    const createdItem = await waitFor(
      async () => {
        const list = await hub.json('/v1/shopping_list', { token: adminToken });
        return list.data?.results?.find((r) => r.item === 'Fresh Basil') || null;
      },
      { label: 'meal-bridge linked shopping_list item' },
    );
    assert.equal(createdItem.item, 'Fresh Basil');
    assert.equal(createdItem.triggered_by, 'people/alex');
  });

  it('MCP list_schemas and dynamic describe_homestead return live collections, app_schemas, and bindings', async () => {
    const desc = await hub.mcpCallTool(agentToken, 'describe_homestead', {}, 1);
    assert.equal(desc.ok, true, desc.rawText);
    const coreNames = desc.parsed.core_types.map((c) => c.name);
    assert.ok(coreNames.includes('vendors'));
    assert.ok(coreNames.includes('meal_plans'));

    const schemas = await hub.mcpCallTool(agentToken, 'list_schemas', {}, 2);
    assert.equal(schemas.ok, true, schemas.rawText);
    assert.ok(Array.isArray(schemas.parsed.collections));
    assert.ok(Array.isArray(schemas.parsed.app_schemas));
    assert.ok(Array.isArray(schemas.parsed.bindings));
    assert.ok(schemas.parsed.collections.some((c) => c.name === 'meal_plans'));
    assert.ok(schemas.parsed.app_schemas.some((s) => s.app_id === 'meal-bridge'));
    assert.ok(schemas.parsed.bindings.some((b) => b.app_id === 'meal-bridge'));
  });

  it('MCP suggest_bindings and propose_binding create upsert_binding Proposal whose approval activates binding', async () => {
    // Install a second app with its own separate collection that overlaps `shopping_list`
    const install2 = await hub.installApp(
      adminToken,
      {
        'manifest.json': makeManifest({
          id: 'pantry-pal',
          display_name: 'Pantry Pal',
          permissions: ['groceries:write'],
          collections: [
            {
              name: 'groceries',
              type_name: 'grocery',
              description: 'Household grocery shopping list',
              fields: [
                { name: 'name', kind: 'string', required: true },
                { name: 'done', kind: 'bool', required: false },
              ],
            },
          ],
        }),
      },
      { groceries: collectionResolutions.createSeparate('pantry_pal_groceries') },
    );
    assert.equal(install2.status, 200, install2.text);

    const sug = await hub.mcpCallTool(
      agentToken,
      'suggest_bindings',
      { app_id: 'pantry-pal' },
      3,
    );
    assert.equal(sug.ok, true, sug.rawText);
    const suggestions = Array.isArray(sug.parsed)
      ? sug.parsed
      : sug.parsed?.suggestions || sug.parsed?.results || [];
    assert.ok(suggestions.length > 0, `expected non-empty suggest_bindings result: ${sug.rawText}`);
    const match = suggestions.find(
      (s) => s.app_collection === 'groceries' && s.target_collection === 'shopping_list',
    );
    assert.ok(
      match,
      `expected suggestion linking groceries -> shopping_list, got: ${JSON.stringify(suggestions)}`,
    );
    assert.ok(
      match.field_map && typeof match.field_map === 'object' && Object.keys(match.field_map).length > 0,
      `expected non-empty field_map in suggestion: ${JSON.stringify(match)}`,
    );

    const propCall = await hub.mcpCallTool(
      agentToken,
      'propose_binding',
      {
        title: 'Share Pantry Pal groceries with shopping_list',
        summary: 'Map name -> item',
        app_id: 'pantry-pal',
        app_collection: 'groceries',
        schema_version: 1,
        target_collection: 'shopping_list',
        field_map: { name: 'item' },
      },
      4,
    );
    assert.equal(propCall.ok, true, propCall.rawText);
    const proposalPath = propCall.parsed.path || propCall.parsed.proposal?.path;
    assert.match(proposalPath, /^proposals\/pr/);

    const approved = await hub.json(`/v1/${proposalPath}:approve`, {
      method: 'POST',
      token: adminToken,
      body: {},
    });
    assert.equal(approved.status, 200, approved.text);
    assert.equal(approved.data.state, 'applied');

    const binds = await hub.json('/v1/bindings?app=pantry-pal', { token: adminToken });
    const active = binds.data.results.find(
      (b) => b.app_collection === 'groceries' && b.target_collection === 'shopping_list',
    );
    assert.ok(active, `expected activated binding in ${binds.text}`);
  });
});

// ===========================================================================
// Task 07 — Web SDK, Dynamic .d.ts & UI Kit (5 tests)
// ===========================================================================
describe('Task 07 — Web SDK, Dynamic .d.ts & UI Kit', () => {
  let hub;
  let adminToken;
  let pageToken;

  before(async () => {
    hub = await startHub();
    adminToken = (await hub.setup({ homestead_name: 'Task 07 Homestead' })).token;

    const install = await hub.installApp(adminToken, {
      'manifest.json': makeManifest({
        id: 'notes-web',
        display_name: 'Notes Web',
        permissions: ['notes:write', 'blobs:write', 'notifications:write', 'people:read'],
        collections: [
          {
            name: 'notes',
            type_name: 'note',
            fields: [
              { name: 'title', kind: 'string', required: true },
              { name: 'priority', kind: 'enum', values: ['low', 'high'], required: false },
              { name: 'budget', kind: 'money', required: false },
            ],
          },
        ],
        pages: { entry: 'index.html' },
        surfaces: [{ id: 'card', display_name: 'Shared Note', page: 'card.html' }],
        handlers: [{ id: 'ping', file: 'handlers/ping.js', from_pages: true }],
      }),
      'index.html': '<!doctype html><html><body><main class="hs-page">Notes</main></body></html>',
      'card.html': '<!doctype html><html><body>Shared Card</body></html>',
      'handlers/ping.js': 'function run(event) { return { pong: event.input?.msg || "ok" }; }',
    });
    assert.equal(install.status, 200, install.text);

    pageToken = (await hub.authorizePage(adminToken, 'notes-web', '/index.html')).token;
  });

  after(async () => {
    if (hub) await hub.stop();
  });

  it('app-origin GET /_homestead/ui.css returns 200 text/css with Homestead tokens, 44px targets, and .hs-* classes', async () => {
    const res = await hub.appRequest('notes-web', '/_homestead/ui.css');
    assert.equal(res.status, 200, res.text);
    assert.ok(String(res.headers['content-type']).includes('text/css'));
    assert.equal(res.headers['x-content-type-options'], 'nosniff');

    for (const token of ['#F6F7F4', '#FFFFFF', '#1F6F5C', '#E2E5DF', '#1C2328', '#5A6470']) {
      assert.ok(
        res.text.toUpperCase().includes(token.toUpperCase()),
        `ui.css missing token ${token}`,
      );
    }
    assert.match(res.text, /min-height:\s*44px/i);
    for (const cls of [
      '.hs-page',
      '.hs-card',
      '.hs-row',
      '.hs-stack',
      '.hs-btn',
      '.hs-btn-primary',
      '.hs-btn-danger',
      '.hs-field',
      '.hs-list',
      '.hs-empty',
      '.hs-pill',
    ]) {
      assert.ok(res.text.includes(cls), `ui.css missing selector ${cls}`);
    }
  });

  it('app-origin GET /_homestead/sdk.d.ts and alias /_homestead/homestead.d.ts include generated TS interfaces', async () => {
    const dts = await hub.appRequest('notes-web', '/_homestead/sdk.d.ts');
    assert.equal(dts.status, 200, dts.text);
    assert.ok(dts.text.includes('interface Note'), `sdk.d.ts missing Note interface:\n${dts.text}`);
    assert.ok(dts.text.includes('"low"') && dts.text.includes('"high"'));
    assert.ok(dts.text.includes('links'), 'sdk.d.ts should include HandlerAPI.links');

    const alias = await hub.appRequest('notes-web', '/_homestead/homestead.d.ts');
    assert.equal(alias.status, 200, alias.text);
    assert.equal(alias.text, dts.text);
  });

  it('hub GET /v1/types:typescript returns generated TS interfaces for household collections', async () => {
    const res = await hub.request('/v1/types:typescript', { token: adminToken });
    assert.equal(res.status, 200, res.text);
    assert.ok(res.text.includes('interface Note'), res.text);
    assert.ok(res.text.includes('interface Person'), res.text);
    assert.ok(res.text.includes('budget?: Money'), res.text);
  });

  it('app page token directly calls POST /v1/apps/{id}:publishSurface, GET /v1/shares/{id}, and POST /v1/apps/{id}:notify', async () => {
    const pub = await hub.json('/v1/apps/notes-web:publishSurface', {
      method: 'POST',
      token: pageToken,
      body: {
        surface: 'card',
        people: ['people/alex'],
        data: { headline: 'Weekend plan' },
      },
    });
    assert.equal(pub.status, 200, pub.text);
    assert.ok(pub.data.path.startsWith('shares/'));
    assert.ok(pub.data.open_link);

    const share = await hub.json(`/v1/${pub.data.path}`, { token: pageToken });
    assert.equal(share.status, 200, share.text);
    assert.equal(share.data.data.headline, 'Weekend plan');

    const notif = await hub.json('/v1/apps/notes-web:notify', {
      method: 'POST',
      token: pageToken,
      body: {
        people: ['people/alex'],
        message: 'Check out the weekend plan',
        share: pub.data.path,
      },
    });
    assert.equal(notif.status, 200, notif.text);
    assert.ok(Array.isArray(notif.data));
    assert.equal(notif.data.length, 1);
  });

  it('real sdk/js/homestead.js exercises info, types, listAll, undelete, watch, blobs, handlers, surfaces, and notify against live hub', async () => {
    const sdkUrl = pathToFileURL(path.join(REPO_ROOT, 'sdk/js/homestead.js')).href;
    const { connect } = await import(sdkUrl);

    const hs = await connect(hub.sdkOptions('notes-web', pageToken));

    // info() and types()
    const info = await hs.info();
    assert.equal(info.setup_complete, true);
    const types = await hs.types();
    assert.ok(types.results.some((c) => c.name === 'notes'));

    // records create -> listAll -> delete -> undelete
    const n1 = await hs.records.create('notes', { title: 'SDK Note 1', priority: 'high' });
    const n2 = await hs.records.create('notes', { title: 'SDK Note 2', priority: 'low' });
    const all = await hs.records.listAll('notes', { maxPageSize: 1 });
    assert.ok(all.length >= 2);
    assert.ok(all.some((r) => r.id === n1.id));
    assert.ok(all.some((r) => r.id === n2.id));

    await hs.records.delete(n2.path);
    const restored = await hs.records.undelete(n2.path);
    assert.equal(restored.id, n2.id);

    // records.watch() receives live event & stops cleanly on unsubscribe()
    const curRes = await hub.json('/v1/changes', { token: pageToken });
    assert.equal(curRes.status, 200, curRes.text);
    const seen = [];
    let unsubscribe = null;
    try {
      unsubscribe = hs.records.watch(
        'notes',
        (ev) => {
          seen.push(ev);
        },
        { since: curRes.data.next_cursor },
      );
      const liveRec = await hs.records.create('notes', { title: 'Live Watch Event' });
      await waitFor(() => seen.some((e) => e.path === liveRec.path), {
        timeoutMs: 6000,
        label: 'sdk records.watch live event',
      });
    } finally {
      if (unsubscribe) unsubscribe();
    }

    // blobs.upload / download / downloadText / delete
    const blobMeta = await hs.blobs.upload(new Blob(['hello sdk blob'], { type: 'text/plain' }));
    assert.ok(blobMeta.path.startsWith('blobs/'));
    const dlText = await hs.blobs.downloadText(blobMeta.path);
    assert.equal(dlText, 'hello sdk blob');
    await hs.blobs.delete(blobMeta.path);

    // handlers.run, surfaces.publish/get, notify
    const run = await hs.handlers.run('ping', { msg: 'from-sdk' });
    assert.equal(run.status, 'succeeded');
    assert.equal(run.result.pong, 'from-sdk');

    const sh = await hs.surfaces.publish('card', {
      people: ['people/alex'],
      data: { via: 'sdk' },
    });
    assert.ok(sh.path.startsWith('shares/'));
    const fetchedShare = await hs.surfaces.get(sh.path);
    assert.equal(fetchedShare.data.via, 'sdk');

    const sent = await hs.notify(['people/alex'], 'SDK hello');
    assert.equal(sent.length, 1);
  });
});

// ===========================================================================
// Task 08 — Native Client Parity (5 tests)
// ===========================================================================
describe('Task 08 — Native Client Parity', () => {
  let hub;
  let adminToken;
  let nativeToken;
  let nativeAppId;

  const nativeV1 = [
    {
      name: 'workouts',
      type_name: 'workout',
      fields: [{ name: 'activity', kind: 'string', required: true }],
    },
  ];
  const nativeV2 = [
    {
      name: 'workouts',
      type_name: 'workout',
      fields: [
        { name: 'activity', kind: 'string', required: true },
        { name: 'minutes', kind: 'number', required: false },
      ],
    },
  ];

  before(async () => {
    hub = await startHub();
    adminToken = (await hub.setup({ homestead_name: 'Ellis Homestead' })).token;
    const flow = await hub.oauthFlow({
      clientName: 'FitNative',
      redirectUri: 'app.fitnative:/oauth',
      scope: 'workouts:write blobs:write',
      schemaVersion: 1,
      collections: nativeV1,
      approverToken: adminToken,
    });
    nativeToken = flow.accessToken;
    nativeAppId = flow.appId;
  });

  after(async () => {
    if (hub) await hub.stop();
  });

  it('native OAuth app uploads, downloads with security headers, and deletes binary blobs', async () => {
    const pngBytes = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x01, 0x02]);
    const up = await hub.request('/v1/blobs', {
      method: 'POST',
      token: nativeToken,
      headers: { 'Content-Type': 'image/png' },
      rawBody: pngBytes,
    });
    assert.equal(up.status, 200, up.text);
    assert.ok(up.json.path.startsWith('blobs/'));
    assert.equal(up.json.size_bytes, pngBytes.length);

    const dl = await hub.request(`/v1/${up.json.path}:download`, {
      method: 'GET',
      token: nativeToken,
    });
    assert.equal(dl.status, 200);
    assert.deepEqual(dl.body, pngBytes);
    assert.equal(dl.headers['x-content-type-options'], 'nosniff');
    assert.match(String(dl.headers['content-security-policy']), /sandbox/);

    const del = await hub.json(`/v1/${up.json.path}`, {
      method: 'DELETE',
      token: nativeToken,
    });
    assert.equal(del.status, 200);

    const afterDel = await hub.request(`/v1/${up.json.path}:download`, {
      method: 'GET',
      token: nativeToken,
    });
    assert.equal(afterDel.status, 404);
  });

  it('native OAuth app reads and merge-patches its own /v1/apps/{id}/state', async () => {
    const initial = await hub.json(`/v1/apps/${nativeAppId}/state`, { token: nativeToken });
    assert.equal(initial.status, 200, initial.text);
    assert.deepEqual(initial.data.values, {});

    const patch1 = await hub.json(`/v1/apps/${nativeAppId}/state`, {
      method: 'PATCH',
      token: nativeToken,
      body: { values: { theme: 'dark', streak: 7 } },
    });
    assert.equal(patch1.status, 200, patch1.text);
    assert.deepEqual(patch1.data.values, { theme: 'dark', streak: 7 });

    const patch2 = await hub.json(`/v1/apps/${nativeAppId}/state`, {
      method: 'PATCH',
      token: nativeToken,
      body: { values: { streak: null } },
    });
    assert.equal(patch2.status, 200, patch2.text);
    assert.deepEqual(patch2.data.values, { theme: 'dark' });
  });

  it('native OAuth app discovers app_id via /v1/sessions/current and invokes :syncSchema with X-Homestead-Schema-Version', async () => {
    const sess = await hub.json('/v1/sessions/current', { token: nativeToken });
    assert.equal(sess.status, 200);
    assert.equal(sess.data.principal, `apps/${nativeAppId}`);

    const sync = await hub.json(`/v1/apps/${nativeAppId}:syncSchema`, {
      method: 'POST',
      token: nativeToken,
      body: { schema_version: 2, collections: nativeV2 },
    });
    assert.equal(sync.status, 200, sync.text);
    assert.equal(sync.data.status, 'applied');

    const rec = await hub.json('/v1/workouts', {
      method: 'POST',
      token: nativeToken,
      headers: { 'X-Homestead-Schema-Version': '2' },
      body: { activity: 'Run', minutes: 35 },
    });
    assert.equal(rec.status, 200, rec.text);
    assert.equal(rec.data.minutes, 35);
  });

  it('hub resolves .local Host header to flat app origin and homestead-client exports Task 08 UniFFI API', async () => {
    const install = await hub.installApp(adminToken, {
      'manifest.json': makeManifest({
        id: 'wifi-page',
        display_name: 'WiFi Page',
        pages: { entry: 'index.html' },
      }),
      'index.html': '<h1>LAN OK</h1>',
    });
    assert.equal(install.status, 200, install.text);

    const pageRes = await hub.request('/index.html', {
      hostHeader: `wifi-page--ellis-homestead.local:${hub.port}`,
    });
    assert.equal(pageRes.status, 200, pageRes.text);
    assert.ok(pageRes.text.includes('LAN OK'));

    const clientLib = fs.readFileSync(
      path.join(REPO_ROOT, 'clients/homestead-client/src/lib.rs'),
      'utf8',
    );
    for (const sym of [
      'schema_version',
      'collections_json',
      'SchemaSyncResult',
      'BlobInfo',
      'sync_schema',
      'upload_blob',
      'download_blob',
      'delete_blob',
      'get_state',
      'update_state',
      'run_handler',
      '.local',
    ]) {
      assert.ok(clientLib.includes(sym), `clients/homestead-client/src/lib.rs missing ${sym}`);
    }
  });

  it('Swift and Kotlin client test wrappers match updated AppConfig with schema_version and collections_json', () => {
    const swiftTest = fs.readFileSync(
      path.join(REPO_ROOT, 'clients/swift/Tests/HomesteadClientTests/HomesteadClientTests.swift'),
      'utf8',
    );
    const kotlinTest = fs.readFileSync(
      path.join(REPO_ROOT, 'clients/kotlin/src/test/kotlin/Scenario.kt'),
      'utf8',
    );
    assert.match(swiftTest, /schemaVersion|schema_version/);
    assert.match(swiftTest, /collectionsJson|collections_json/);
    assert.match(kotlinTest, /schemaVersion|schema_version/);
    assert.match(kotlinTest, /collectionsJson|collections_json/);
  });
});

// ===========================================================================
// Task 09 — Examples, Console & Docs (5 tests)
// ===========================================================================
describe('Task 09 — Examples, Console & Docs', () => {
  let hub;
  let adminToken;

  before(async () => {
    hub = await startHub();
    adminToken = (await hub.setup({ homestead_name: 'Task 09 Homestead' })).token;
  });

  after(async () => {
    if (hub) await hub.stop();
  });

  it('GET /v1/examples lists all 3 examples and installing grocery-list dynamically registers grocery_items', async () => {
    const list = await hub.json('/v1/examples', { token: adminToken });
    assert.equal(list.status, 200, list.text);
    const ids = list.data.results.map((e) => e.id).sort();
    assert.deepEqual(ids, ['grocery-list', 'receipt-tagger', 'weekly-digest']);

    const install = await hub.json('/v1/apps:installExample', {
      method: 'POST',
      token: adminToken,
      body: { id: 'grocery-list' },
    });
    assert.equal(install.status, 200, install.text);

    const types = await hub.json('/v1/types', { token: adminToken });
    const gi = types.data.results.find((c) => c.name === 'grocery_items');
    assert.ok(gi, 'grocery_items should be registered dynamically');
    const fieldNames = gi.fields.map((f) => f.name);
    for (const f of ['item', 'aisle', 'quantity', 'checked', 'checked_time']) {
      assert.ok(fieldNames.includes(f), `grocery_items missing field ${f}`);
    }
  });

  it('receipt-tagger declares receipts, tags a Costco receipt via trigger, and retag handler succeeds', async () => {
    const install = await hub.json('/v1/apps:installExample', {
      method: 'POST',
      token: adminToken,
      body: { id: 'receipt-tagger' },
    });
    assert.equal(install.status, 200, install.text);

    const rec = await hub.json('/v1/receipts', {
      method: 'POST',
      token: adminToken,
      body: {
        merchant: 'Costco',
        purchase_time: '2026-10-10T18:00:00Z',
        total: { amount: 142.3, currency_code: 'USD' },
      },
    });
    assert.equal(rec.status, 200, rec.text);

    const tagged = await waitFor(
      async () => {
        const g = await hub.json(`/v1/receipts/${rec.data.id}`, { token: adminToken });
        return g.data?.ext?.receipt_tagger?.category === 'groceries' ? g.data : null;
      },
      { label: 'receipt-tagger Costco category' },
    );
    assert.equal(tagged.ext.receipt_tagger.category, 'groceries');

    const retag = await hub.json('/v1/apps/receipt-tagger:runHandler', {
      method: 'POST',
      token: adminToken,
      body: { handler: 'retag' },
    });
    assert.equal(retag.status, 200, retag.text);
    assert.equal(retag.data.status, 'succeeded', retag.text);
  });

  it('weekly-digest declares events, tasks, and photos, runs send handler cleanly, and all example JS passes node --check', async () => {
    const wdManifest = JSON.parse(
      fs.readFileSync(path.join(REPO_ROOT, 'examples/weekly-digest/manifest.json'), 'utf8'),
    );
    const declaredNames = (wdManifest.collections || []).map((c) => c.name);
    assert.ok(declaredNames.includes('events'), 'weekly-digest must declare events');
    assert.ok(declaredNames.includes('tasks'), 'weekly-digest must declare tasks');
    assert.ok(declaredNames.includes('photos'), 'weekly-digest must declare photos');

    const install = await hub.json('/v1/apps:installExample', {
      method: 'POST',
      token: adminToken,
      body: { id: 'weekly-digest' },
    });
    assert.equal(install.status, 200, install.text);

    const sendRun = await hub.json('/v1/apps/weekly-digest:runHandler', {
      method: 'POST',
      token: adminToken,
      body: { handler: 'send' },
    });
    assert.equal(sendRun.status, 200, sendRun.text);
    assert.equal(sendRun.data.status, 'succeeded', sendRun.text);

    // Syntax check every JS file across all 3 examples
    for (const app of ['grocery-list', 'receipt-tagger', 'weekly-digest']) {
      const files = readDirFiles(path.join(REPO_ROOT, 'examples', app));
      for (const rel of Object.keys(files)) {
        if (rel.endsWith('.js') || rel.endsWith('.mjs')) {
          execFileSync(process.execPath, ['--check', path.join(REPO_ROOT, 'examples', app, rel)]);
        }
      }
    }
  });

  it('console app.js passes node --check and supports dynamic types, nested prettyValue, Data & connections, and schema/binding proposals', () => {
    const appJsPath = path.join(REPO_ROOT, 'crates/hub/console/app.js');
    execFileSync(process.execPath, ['--check', appJsPath]);
    const src = fs.readFileSync(appJsPath, 'utf8');
    assert.match(src, /(?:\/v1\/|["'`])bindings\b/, 'console app.js should integrate bindings API');
    assert.ok(src.includes('schema_migration'), 'console app.js should render schema_migration proposals');
    assert.ok(src.includes('upsert_binding'), 'console app.js should render upsert_binding proposals');
    assert.match(src, /Data\s*&\s*connections/i);
    assert.ok(src.includes('prettyValue'));
  });

  it('updated docs and CLAUDE.md reflect dynamic app-defined schemas', () => {
    const docs = [
      'docs/architecture.md',
      'docs/apps.md',
      'docs/building.md',
      'docs/native-apps.md',
      'docs/native-library.md',
      'docs/agents.md',
      'CLAUDE.md',
    ];
    for (const rel of docs) {
      const full = path.join(REPO_ROOT, rel);
      assert.ok(fs.existsSync(full), `missing doc ${rel}`);
      const content = fs.readFileSync(full, 'utf8');
      assert.ok(content.length > 200, `doc ${rel} unexpectedly empty`);
    }
    const arch = fs.readFileSync(path.join(REPO_ROOT, 'docs/architecture.md'), 'utf8');
    assert.match(arch, /app_collection_bindings|bindings/i);
    assert.match(arch, /people/i);
  });
});

// ===========================================================================
// Task 10 — App Security Hardening & 1-Click Undo (5 tests)
// ===========================================================================
describe('Task 10 — App Security Hardening & 1-Click Undo', () => {
  let hub;
  let adminToken;
  let undoAppToken;
  let existingRecId;
  let createdRecId;

  before(async () => {
    hub = await startHub();
    adminToken = (await hub.setup({ homestead_name: 'Task 10 Homestead' })).token;

    const reg = await hub.json('/v1/types', {
      method: 'POST',
      token: adminToken,
      body: {
        name: 'ledgers',
        type_name: 'ledger',
        fields: [
          { name: 'label', kind: 'string', required: true },
          { name: 'amount', kind: 'number', required: false },
        ],
      },
    });
    assert.equal(reg.status, 200);

    const existing = await hub.json('/v1/ledgers', {
      method: 'POST',
      token: adminToken,
      body: { label: 'Original Entry', amount: 100 },
    });
    assert.equal(existing.status, 200);
    existingRecId = existing.data.id;

    const install = await hub.installApp(adminToken, {
      'manifest.json': makeManifest({
        id: 'ledger-bot',
        display_name: 'Ledger Bot',
        permissions: ['ledgers:write'],
      }),
    });
    assert.equal(install.status, 200, install.text);
    undoAppToken = (await hub.issueAppToken(adminToken, 'ledger-bot')).token;

    // App modifies existing household record and creates a brand-new record
    const mod = await hub.json(`/v1/ledgers/${existingRecId}`, {
      method: 'PATCH',
      token: undoAppToken,
      headers: { 'Content-Type': 'application/merge-patch+json' },
      body: { label: 'Overwritten By App', amount: 999 },
    });
    assert.equal(mod.status, 200, mod.text);

    const created = await hub.json('/v1/ledgers', {
      method: 'POST',
      token: undoAppToken,
      body: { label: 'App Created Row', amount: 42 },
    });
    assert.equal(created.status, 200, created.text);
    createdRecId = created.data.id;
  });

  after(async () => {
    if (hub) await hub.stop();
  });

  it('all 3 bundled examples produce zero warnings in POST /v1/apps:previewInstall review', async () => {
    for (const ex of ['grocery-list', 'receipt-tagger', 'weekly-digest']) {
      const files = readDirFiles(path.join(REPO_ROOT, 'examples', ex));
      const preview = await hub.previewApp(adminToken, files);
      assert.equal(preview.status, 200, `${ex}: ${preview.text}`);
      const warnings = (preview.json.review || []).filter((n) => n.level === 'warning');
      assert.deepEqual(warnings, [], `${ex} should have 0 steward warnings, got: ${JSON.stringify(warnings)}`);
    }
  });

  it('POST /v1/apps:previewInstall digest matches independent computeBundleSha256', async () => {
    const files = {
      'manifest.json': makeManifest({ id: 'digest-check', display_name: 'Digest Check' }),
      'index.html': '<p>Clean page</p>',
    };
    const preview = await hub.previewApp(adminToken, files);
    assert.equal(preview.status, 200, preview.text);
    assert.equal(preview.json.digest, computeBundleSha256(files));
  });

  it('POST /v1/apps/{id}:undoChanges with dry_run=true previews exact counts without modifying data', async () => {
    const dry = await hub.json('/v1/apps/ledger-bot:undoChanges', {
      method: 'POST',
      token: adminToken,
      body: { dry_run: true },
    });
    assert.equal(dry.status, 200, dry.text);
    assert.equal(dry.data.restored, 1);
    assert.equal(dry.data.deleted, 1);
    assert.equal(dry.data.records.length, 2);

    // Verify zero mutation happened during dry_run
    const stillMod = await hub.json(`/v1/ledgers/${existingRecId}`, { token: adminToken });
    assert.equal(stillMod.data.label, 'Overwritten By App');
    const stillExists = await hub.json(`/v1/ledgers/${createdRecId}`, { token: adminToken });
    assert.equal(stillExists.status, 200);
  });

  it('POST /v1/apps/{id}:undoChanges restores modified household records and soft-deletes app-created records', async () => {
    const undo = await hub.json('/v1/apps/ledger-bot:undoChanges', {
      method: 'POST',
      token: adminToken,
      body: { dry_run: false },
    });
    assert.equal(undo.status, 200, undo.text);
    assert.equal(undo.data.restored, 1);
    assert.equal(undo.data.deleted, 1);

    const restored = await hub.json(`/v1/ledgers/${existingRecId}`, { token: adminToken });
    assert.equal(restored.status, 200);
    assert.equal(restored.data.label, 'Original Entry');
    assert.equal(restored.data.amount, 100);

    const softDel = await hub.json(`/v1/ledgers/${createdRecId}`, { token: adminToken });
    assert.equal(softDel.status, 200, softDel.text);
    assert.ok(softDel.data.delete_time, 'soft-deleted app-created record must have delete_time');
    const ledgerList = await hub.json('/v1/ledgers', { token: adminToken });
    assert.equal(ledgerList.status, 200, ledgerList.text);
    assert.equal(
      ledgerList.data.results.some((r) => r.id === createdRecId),
      false,
      'soft-deleted app-created record must be excluded from default LIST',
    );
  });

  it('undo mutations are logged in /revisions under admin actor and console has honest boundary copy and Undo UI', async () => {
    const revs = await hub.json(`/v1/ledgers/${existingRecId}/revisions`, { token: adminToken });
    assert.equal(revs.status, 200);
    assert.equal(revs.data.results[0].actor, 'people/alex');
    assert.equal(revs.data.results[0].op, 'update');

    const appJs = fs.readFileSync(path.join(REPO_ROOT, 'crates/hub/console/app.js'), 'utf8');
    assert.ok(appJs.includes('undoChanges'), 'console should wire :undoChanges');
    assert.match(appJs, /Undo recent changes/i);
    assert.match(appJs, /Runs privately inside your Homestead/i);
    assert.match(appJs, /runs outside your Homestead/i);
  });
});

// ===========================================================================
// Task 11 — GitHub App Registry & CLI (5 tests)
// ===========================================================================
describe('Task 11 — GitHub App Registry & CLI', () => {
  let hub;
  let adminToken;

  before(async () => {
    hub = await startHub();
    adminToken = (await hub.setup({ homestead_name: 'Task 11 Homestead' })).token;
  });

  after(async () => {
    if (hub) await hub.stop();
  });

  it('registry/ files exist with exact bundle_sha256 matching examples/* via computeBundleSha256', () => {
    assert.ok(fs.existsSync(path.join(REPO_ROOT, 'registry/README.md')));
    assert.ok(fs.existsSync(path.join(REPO_ROOT, 'registry/advisories.json')));
    const index = JSON.parse(fs.readFileSync(path.join(REPO_ROOT, 'registry/index.json'), 'utf8'));
    assert.ok(Array.isArray(index.apps));
    const ids = index.apps.map((a) => a.id);
    assert.deepEqual(ids, [...ids].sort(), 'registry/index.json apps must be sorted by id');

    for (const ex of ['grocery-list', 'receipt-tagger', 'weekly-digest']) {
      const entryPath = path.join(REPO_ROOT, `registry/apps/${ex}.json`);
      assert.ok(fs.existsSync(entryPath), `missing ${entryPath}`);
      const entry = JSON.parse(fs.readFileSync(entryPath, 'utf8'));
      const expectedSha = computeBundleSha256(readDirFiles(path.join(REPO_ROOT, 'examples', ex)));
      assert.equal(entry.bundle_sha256, expectedSha, `${ex} bundle_sha256 mismatch`);
    }
  });

  it('homestead registry validate passes on repo registry with exit code 0', async () => {
    const res = await runCli(['registry', 'validate'], { cwd: REPO_ROOT });
    assert.equal(res.code, 0, `registry validate failed:\nSTDOUT: ${res.stdout}\nSTDERR: ${res.stderr}`);
  });

  it('homestead publish and homestead registry build-index work on temp bundle directories', async () => {
    const tmp = makeTempDir('homestead-reg-cli-');
    try {
      const appDir = path.join(tmp, 'plant-care');
      fs.mkdirSync(appDir, { recursive: true });
      const manifestStr = makeManifest({
        id: 'plant-care',
        display_name: 'Plant Care',
        description: 'Track watering',
        permissions: ['plants:write'],
        collections: [
          {
            name: 'plants',
            type_name: 'plant',
            fields: [{ name: 'name', kind: 'string', required: true }],
          },
        ],
      });
      fs.writeFileSync(path.join(appDir, 'manifest.json'), manifestStr);
      const expectedSha = computeBundleSha256({ 'manifest.json': manifestStr });
      const commit = 'a'.repeat(40);

      const pub = await runCli(
        ['publish', appDir, '--github', 'acme/plant-care', '--commit', commit, '--category', 'home'],
        { cwd: tmp },
      );
      assert.equal(pub.code, 0, `publish failed: ${pub.stderr}\n${pub.stdout}`);

      // Extract JSON object from stdout
      const jsonStart = pub.stdout.indexOf('{');
      const jsonEnd = pub.stdout.lastIndexOf('}');
      assert.ok(jsonStart !== -1 && jsonEnd > jsonStart, `expected JSON output from publish: ${pub.stdout}`);
      const entry = JSON.parse(pub.stdout.slice(jsonStart, jsonEnd + 1));
      assert.equal(entry.id, 'plant-care');
      assert.equal(entry.bundle_sha256, expectedSha);
      assert.equal(entry.source.commit, commit);

      // Build deterministic index in temp registry dir
      const regDir = path.join(tmp, 'reg');
      fs.mkdirSync(path.join(regDir, 'apps'), { recursive: true });
      fs.writeFileSync(path.join(regDir, 'advisories.json'), JSON.stringify({ advisories: [] }));
      fs.writeFileSync(path.join(regDir, 'apps', 'plant-care.json'), JSON.stringify(entry, null, 2));

      const build = await runCli(['registry', 'build-index', '--registry', regDir], { cwd: tmp });
      assert.equal(build.code, 0, `build-index failed: ${build.stderr}\n${build.stdout}`);
      const builtIdx = JSON.parse(fs.readFileSync(path.join(regDir, 'index.json'), 'utf8'));
      assert.equal(builtIdx.apps.length, 1);
      assert.equal(builtIdx.apps[0].id, 'plant-care');
    } finally {
      cleanupDir(tmp);
    }
  });

  it('Hub GET /v1/registry, GET/PATCH /v1/homestead/registry-settings, and POST /v1/registry/grocery-list:preview & :install work', async () => {
    const settings = await hub.json('/v1/homestead/registry-settings', { token: adminToken });
    assert.equal(settings.status, 200, settings.text);
    assert.ok(settings.data.sources.includes('rambleraptor/homestead2'));

    const patched = await hub.json('/v1/homestead/registry-settings', {
      method: 'PATCH',
      token: adminToken,
      body: { sources: ['rambleraptor/homestead2', 'family/custom-apps'] },
    });
    assert.equal(patched.status, 200, patched.text);
    assert.deepEqual(patched.data.sources, ['rambleraptor/homestead2', 'family/custom-apps']);

    // Restore default
    await hub.json('/v1/homestead/registry-settings', {
      method: 'PATCH',
      token: adminToken,
      body: { sources: ['rambleraptor/homestead2'] },
    });

    const catalog = await hub.json('/v1/registry', { token: adminToken });
    assert.equal(catalog.status, 200, catalog.text);
    const apps = catalog.data.apps || catalog.data.results || [];
    assert.ok(apps.some((a) => a.id === 'grocery-list'), `missing grocery-list in ${catalog.text}`);

    const prev = await hub.json('/v1/registry/grocery-list:preview', {
      method: 'POST',
      token: adminToken,
      body: {},
    });
    assert.equal(prev.status, 200, prev.text);
    assert.equal(prev.data.app, 'apps/grocery-list');

    const inst = await hub.json('/v1/registry/grocery-list:install', {
      method: 'POST',
      token: adminToken,
      body: {},
    });
    assert.equal(inst.status, 200, inst.text);
    assert.equal(inst.data.id, 'grocery-list');
  });

  it('.github/workflows/registry.yml is a valid CI workflow running registry validate on registry/ and examples/', () => {
    const wfPath = path.join(REPO_ROOT, '.github/workflows/registry.yml');
    assert.ok(fs.existsSync(wfPath), 'missing .github/workflows/registry.yml');
    const yml = fs.readFileSync(wfPath, 'utf8');
    assert.match(yml, /registry\//);
    assert.match(yml, /examples\//);
    assert.match(yml, /registry\s+validate/);
    assert.equal(/docker/i.test(yml), false, 'registry.yml must contain zero Docker references');
  });

  it('console Browse apps catalog wires registry/updates/advisories/settings and GET /v1/registry surfaces updates & advisories without auto-deleting installed apps', async () => {
    const appJsPath = path.join(REPO_ROOT, 'crates/hub/console/app.js');
    execFileSync(process.execPath, ['--check', appJsPath]);
    const appJs = fs.readFileSync(appJsPath, 'utf8');
    const literals = extractJsStringLiterals(appJs);

    // Console Browse apps catalog, update badge, advisory warning banner, and App registries settings
    assert.match(appJs, /["'`/]registry(?:["'`/?:]|\b)/, 'console app.js must call registry API');
    assert.match(appJs, /:preview/, 'console app.js must wire registry :preview');
    assert.match(appJs, /:install/, 'console app.js must wire registry :install');
    assert.match(appJs, /homestead\/registry-settings/, 'console app.js must wire homestead/registry-settings');
    assert.ok(
      literals.some((l) => /\bbrowse\s+apps\b/i.test(l.value)),
      'console app.js must include "Browse apps" catalog copy',
    );
    assert.ok(appJs.includes('category'), 'console app.js must support registry category filtering');
    assert.ok(
      literals.some((l) => /\bsearch\b/i.test(l.value)) || /\bsearch\b/i.test(appJs),
      'console app.js must support registry catalog search',
    );
    assert.ok(appJs.includes('update_available'), 'console app.js must check update_available');
    assert.ok(
      literals.some((l) => /\bupdate\s+available\b/i.test(l.value)),
      'console app.js must display "Update available" badge copy',
    );
    assert.match(appJs, /\badvisor(?:y|ies)\b/i, 'console app.js must render advisory warnings');
    assert.ok(
      literals.some((l) => /\bapp\s+registr(?:y|ies)\b/i.test(l.value)),
      'console app.js settings must include "App registries" card copy',
    );

    // Live check: GET /v1/registry surfaces installed_version, update_available, and non-empty advisory
    // without auto-deleting the installed app or its household records
    const commit = '11223344556677889900aabbccddeeff11223344';
    const v1Files = {
      'manifest.json': makeManifest({
        id: 'journal-app',
        display_name: 'Journal App',
        version: '1.0.0',
        permissions: ['journal_entries:write'],
        collections: [
          {
            name: 'journal_entries',
            type_name: 'journal_entry',
            fields: [{ name: 'text', kind: 'string', required: true }],
          },
        ],
        pages: { entry: 'index.html' },
      }),
      'index.html': '<!doctype html><main>Journal v1</main>',
    };
    const v2Files = {
      'manifest.json': makeManifest({
        id: 'journal-app',
        display_name: 'Journal App',
        version: '2.0.0',
        permissions: ['journal_entries:write'],
        collections: [
          {
            name: 'journal_entries',
            type_name: 'journal_entry',
            fields: [{ name: 'text', kind: 'string', required: true }],
          },
        ],
        pages: { entry: 'index.html' },
      }),
      'index.html': '<!doctype html><main>Journal v2</main>',
    };
    const v2Sha = computeBundleSha256(v2Files);
    const v2Tar = buildTarGz({
      [`journal-${commit}/manifest.json`]: v2Files['manifest.json'],
      [`journal-${commit}/index.html`]: v2Files['index.html'],
    });

    let mockReg = null;
    let tmpDir = null;
    let regHub = null;
    try {
      mockReg = await startMockRegistryServer({
        index: {
          apps: [
            {
              id: 'journal-app',
              display_name: 'Journal App',
              summary: 'Family journal',
              author: 'mock',
              kind: 'bundle',
              category: 'family',
              version: '2.0.0',
              source: { github: 'mock/journal', commit, path: '.' },
              bundle_sha256: v2Sha,
              permissions: ['journal_entries:write'],
              collections: ['journal_entries'],
            },
          ],
          advisories: [
            {
              app_id: 'journal-app',
              version: '1.0.0',
              versions: ['1.0.0'],
              severity: 'warning',
              summary: 'Update to 2.0.0 for data export fix.',
            },
          ],
        },
        tarballs: {
          [`/tar.gz/${commit}`]: v2Tar,
          [`/${commit}.tar.gz`]: v2Tar,
          [`/tarball/${commit}`]: v2Tar,
        },
      });

      tmpDir = makeTempDir('homestead-reg-adv-t1-');
      const dbPath = path.join(tmpDir, 'homestead.db');
      regHub = await startHub({ tmpDir, dbPath, keepDir: true });
      const tok0 = (await regHub.setup({ homestead_name: 'Advisory T1 Hub' })).token;

      // Install v1.0.0 locally and save a family record
      const instV1 = await regHub.installApp(tok0, v1Files);
      assert.equal(instV1.status, 200, instV1.text);
      const entryRes = await regHub.json('/v1/journal_entries', {
        method: 'POST',
        token: tok0,
        body: { text: 'Family picnic memories' },
      });
      assert.equal(entryRes.status, 200, entryRes.text);
      const entryId = entryRes.data.id;

      await regHub.stop();
      regHub = null;

      const db = new DatabaseSync(dbPath);
      try {
        db.prepare('INSERT OR REPLACE INTO settings (key, value) VALUES (?, ?)').run(
          'registry_api_base',
          mockReg.url,
        );
      } finally {
        db.close();
      }

      regHub = await startHub({ tmpDir, dbPath, keepDir: true });
      const tok = (await regHub.localSignIn('people/alex')).token;

      const patchSrc = await regHub.json('/v1/homestead/registry-settings', {
        method: 'PATCH',
        token: tok,
        body: { sources: ['mock/journal'] },
      });
      assert.equal(patchSrc.status, 200, patchSrc.text);

      const reg = await regHub.json('/v1/registry', { token: tok });
      assert.equal(reg.status, 200, reg.text);
      assert.ok(
        mockReg.requests.some((r) => String(r.url || '').includes('index.json')),
        `expected mock registry index.json fetch, saw: ${JSON.stringify(mockReg.requests.map((r) => r.url))}`,
      );
      const item = (reg.data.apps || reg.data.results || []).find((a) => a.id === 'journal-app');
      assert.ok(item, `journal-app missing from GET /v1/registry: ${reg.text}`);
      assert.equal(item.installed_version, '1.0.0');
      assert.equal(item.update_available, true);
      assert.ok(item.advisory, `expected advisory surfaced on installed app: ${JSON.stringify(item)}`);
      assert.match(JSON.stringify(item.advisory), /Update to 2\.0\.0/i);

      // Installed app and user records must NOT be auto-deleted by advisories
      const appsAfter = await regHub.json('/v1/apps', { token: tok });
      assert.equal(appsAfter.status, 200, appsAfter.text);
      assert.ok(appsAfter.data.results.some((a) => a.id === 'journal-app'));
      const entryAfter = await regHub.json(`/v1/journal_entries/${entryId}`, { token: tok });
      assert.equal(entryAfter.status, 200, entryAfter.text);
      assert.equal(entryAfter.data.text, 'Family picnic memories');
    } finally {
      if (regHub) await regHub.stop();
      if (mockReg) await mockReg.close();
      if (tmpDir) cleanupDir(tmpDir);
    }
  });
});

// ===========================================================================
// Task 12 — Zero-API-Key Agents, Tasks & Local Models (5 tests)
// ===========================================================================
describe('Task 12 — Zero-API-Key Agents, Tasks & Local Models', () => {
  let hub;
  let adminToken;
  let agentToken;
  let taskId;

  before(async () => {
    hub = await startHub();
    adminToken = (await hub.setup({ homestead_name: 'Task 12 Homestead' })).token;
    const agent = await hub.oauthFlow({
      clientName: 'Claude Assistant',
      redirectUri: 'http://127.0.0.1:44222/cb',
      scope: 'build',
      approverToken: adminToken,
    });
    agentToken = agent.accessToken;
  });

  after(async () => {
    if (hub) await hub.stop();
  });

  it('POST /v1/agent-tasks and GET /v1/agent-tasks?state=open create and list tasks', async () => {
    const created = await hub.json('/v1/agent-tasks', {
      method: 'POST',
      token: adminToken,
      body: {
        kind: 'build_app',
        title: 'Build a family chore tracker',
        detail: 'Track weekly chores and points',
        context: { requested_feature: 'chores' },
      },
    });
    assert.equal(created.status, 200, created.text);
    assert.equal(created.data.kind, 'build_app');
    assert.equal(created.data.state, 'open');
    assert.equal(created.data.created_by, 'people/alex');
    taskId = created.data.id;

    const list = await hub.json('/v1/agent-tasks?state=open', { token: adminToken });
    assert.equal(list.status, 200, list.text);
    assert.ok(list.data.results.some((t) => t.id === taskId));
  });

  it('POST /v1/agent-tasks/{id}:dismiss transitions task to dismissed', async () => {
    const extra = await hub.json('/v1/agent-tasks', {
      method: 'POST',
      token: adminToken,
      body: { kind: 'custom', title: 'Temporary ask', detail: 'Dismiss me' },
    });
    assert.equal(extra.status, 200);

    const dis = await hub.json(`/v1/agent-tasks/${extra.data.id}:dismiss`, {
      method: 'POST',
      token: adminToken,
      body: {},
    });
    assert.equal(dis.status, 200, dis.text);
    assert.equal(dis.data.state, 'dismissed');

    const openList = await hub.json('/v1/agent-tasks?state=open', { token: adminToken });
    assert.equal(openList.data.results.some((t) => t.id === extra.data.id), false);
  });

  it('MCP list_agent_tasks, claim_agent_task, and complete_agent_task complete full lifecycle with proposal', async () => {
    const listed = await hub.mcpCallTool(agentToken, 'list_agent_tasks', {}, 1);
    assert.equal(listed.ok, true, listed.rawText);
    const items = Array.isArray(listed.parsed) ? listed.parsed : listed.parsed.results || listed.parsed.tasks || [];
    assert.ok(items.some((t) => t.id === taskId), `task ${taskId} not in ${listed.rawText}`);

    const claimed = await hub.mcpCallTool(agentToken, 'claim_agent_task', { id: taskId }, 2);
    assert.equal(claimed.ok, true, claimed.rawText);
    assert.equal(claimed.parsed.state, 'claimed');

    // Propose an app so we have a real proposals/<id> to attach
    const prop = await hub.mcpCallTool(
      agentToken,
      'propose_app',
      {
        title: 'Chore Tracker',
        summary: 'Generated for family task',
        files: {
          'manifest.json': makeManifest({
            id: 'chore-tracker',
            display_name: 'Chore Tracker',
            permissions: ['chores:write'],
            collections: [
              {
                name: 'chores',
                type_name: 'chore',
                fields: [{ name: 'title', kind: 'string', required: true }],
              },
            ],
          }),
        },
      },
      3,
    );
    assert.equal(prop.ok, true, prop.rawText);
    const proposalPath = prop.parsed.path;
    assert.match(proposalPath, /^proposals\/pr/);

    const completed = await hub.mcpCallTool(
      agentToken,
      'complete_agent_task',
      { id: taskId, proposal: proposalPath },
      4,
    );
    assert.equal(completed.ok, true, completed.rawText);
    assert.equal(completed.parsed.state, 'done');
    assert.equal(completed.parsed.proposal, proposalPath);
  });

  it('Tier 2 breaking :syncSchema auto-creates open schema_migration task in GET /v1/agent-tasks', async () => {
    const native = await hub.oauthFlow({
      clientName: 'BreakingTaskApp',
      redirectUri: 'app.breakingtask:/oauth',
      scope: 'books:write',
      schemaVersion: 1,
      collections: [
        {
          name: 'books',
          type_name: 'book',
          fields: [
            { name: 'title', kind: 'string', required: true },
            { name: 'pages', kind: 'number', required: false },
          ],
        },
      ],
      approverToken: adminToken,
    });

    const sync = await hub.json(`/v1/apps/${native.appId}:syncSchema`, {
      method: 'POST',
      token: native.accessToken,
      body: {
        schema_version: 2,
        collections: [
          {
            name: 'books',
            type_name: 'book',
            fields: [
              { name: 'title', kind: 'string', required: true },
              { name: 'pages', kind: 'string', required: false }, // breaking kind change
            ],
          },
        ],
      },
    });
    assert.equal(sync.status, 200, sync.text);
    assert.equal(sync.data.status, 'pending_approval');

    const tasks = await hub.json('/v1/agent-tasks?state=open', { token: adminToken });
    assert.equal(tasks.status, 200);
    const migTask = tasks.data.results.find((t) => t.kind === 'schema_migration');
    assert.ok(migTask, `expected auto-created schema_migration task in ${tasks.text}`);
  });

  it('GET /v1/homestead/steward-models discovers live models from local mock Ollama & LM Studio servers and console has AI assistants card', async () => {
    let ollama = null;
    let lmStudio = null;
    try {
      ollama = await startMockOllamaServer({
        port: 11434,
        models: ['llama3.2:latest', 'qwen2.5:7b'],
      });
      lmStudio = await startMockLmStudioServer({
        port: 1234,
        models: ['local-llama-3.1-8b'],
      });

      const res = await hub.json('/v1/homestead/steward-models', { token: adminToken });
      assert.equal(res.status, 200, res.text);
      assert.ok(Array.isArray(res.data.providers));

      const ollamaProv = res.data.providers.find((p) => /ollama/i.test(p.name));
      assert.ok(ollamaProv, `expected Ollama provider in ${res.text}`);
      assert.ok(ollamaProv.models.includes('llama3.2:latest'));

      const lmProv = res.data.providers.find((p) => /lm studio/i.test(p.name));
      assert.ok(lmProv, `expected LM Studio provider in ${res.text}`);
      assert.ok(lmProv.models.includes('local-llama-3.1-8b'));
    } finally {
      if (lmStudio) await lmStudio.close();
      if (ollama) await ollama.close();
    }

    const appJs = fs.readFileSync(path.join(REPO_ROOT, 'crates/hub/console/app.js'), 'utf8');
    assert.match(appJs, /AI assistants/i);
    assert.match(appJs, /(?:steward|ai)-models/);
    assert.match(appJs, /agent-tasks/, 'console app.js must wire /v1/agent-tasks UI');
    assert.match(
      appJs,
      /list_agent_tasks|copy\s+prompt/i,
      'console app.js must provide 1-click prompt handoff for agent tasks',
    );
    assert.match(
      appJs,
      /<details|\bh\(\s*['"]details['"]|createElement\(\s*['"]details['"]\)|\bel\(\s*['"]details['"]/,
      'console app.js should tuck manual API key inside a collapsible <details>',
    );
  });
});

// ===========================================================================
// Task 13 — Guided Setup Wizard & Cloud Backups (5 tests)
// ===========================================================================
describe('Task 13 — Guided Setup Wizard & Cloud Backups', () => {
  let fakeHome;
  let hub;
  let adminToken;
  let recoveryKey;

  before(async () => {
    fakeHome = makeTempDir('homestead-fake-home-');
    fs.mkdirSync(path.join(fakeHome, 'Dropbox'), { recursive: true });
    fs.mkdirSync(path.join(fakeHome, 'OneDrive'), { recursive: true });

    hub = await startHub({ homeDir: fakeHome });
    adminToken = (await hub.setup({ homestead_name: 'Task 13 Homestead' })).token;
  });

  after(async () => {
    if (hub) await hub.stop();
    cleanupDir(fakeHome);
  });

  it('GET /v1/homestead/backup-settings detects Dropbox and OneDrive without creating Homestead Backups subdirs', async () => {
    const res = await hub.json('/v1/homestead/backup-settings', { token: adminToken });
    assert.equal(res.status, 200, res.text);
    const suggested = res.data.suggested_folders || [];
    assert.ok(
      suggested.some((f) => f.path === path.join(fakeHome, 'Dropbox', 'Homestead Backups')),
      `expected Dropbox suggestion in ${JSON.stringify(suggested)}`,
    );
    assert.ok(
      suggested.some((f) => f.path === path.join(fakeHome, 'OneDrive', 'Homestead Backups')),
      `expected OneDrive suggestion in ${JSON.stringify(suggested)}`,
    );

    // Must NOT pre-create subdirectories on GET!
    assert.equal(fs.existsSync(path.join(fakeHome, 'Dropbox', 'Homestead Backups')), false);
    assert.equal(fs.existsSync(path.join(fakeHome, 'OneDrive', 'Homestead Backups')), false);
  });

  it('PATCH /v1/homestead/backup-settings creates leaf Homestead Backups dir when parent exists', async () => {
    const targetDir = path.join(fakeHome, 'Dropbox', 'Homestead Backups');
    const res = await hub.json('/v1/homestead/backup-settings', {
      method: 'PATCH',
      token: adminToken,
      body: { folder: targetDir, enabled: true, keep: 10 },
    });
    assert.equal(res.status, 200, res.text);
    assert.equal(res.data.folder, targetDir);
    assert.equal(res.data.keep, 10);
    assert.equal(fs.existsSync(targetDir), true);
  });

  it('POST /v1/homestead:createRecoveryKey and :backup write encrypted .hsbackup listed and downloadable via /v1/backups', async () => {
    const rk = await hub.json('/v1/homestead:createRecoveryKey', {
      method: 'POST',
      token: adminToken,
      body: {},
    });
    assert.equal(rk.status, 200, rk.text);
    recoveryKey = rk.data.recovery_key;

    const bk = await hub.json('/v1/homestead:backup', {
      method: 'POST',
      token: adminToken,
      body: {},
    });
    assert.equal(bk.status, 200, bk.text);
    assert.match(bk.data.name, /^homestead-.*\.hsbackup$/);

    const list = await hub.json('/v1/backups', { token: adminToken });
    assert.equal(list.status, 200);
    assert.ok(list.data.results.some((b) => b.name === bk.data.name));

    const dl = await hub.request(`/v1/backups/${encodeURIComponent(bk.data.name)}:download`, {
      token: adminToken,
    });
    assert.equal(dl.status, 200);
    assert.equal(dl.headers['content-type'], 'application/octet-stream');
    assert.equal(dl.body.subarray(0, 6).toString('ascii'), 'HSBK1\n');
  });

  it('POST /v1/homestead:verifyBackup succeeds both header-only and with valid recovery_key', async () => {
    const headerOnly = await hub.json('/v1/homestead:verifyBackup', {
      method: 'POST',
      token: adminToken,
      body: {},
    });
    assert.equal(headerOnly.status, 200, headerOnly.text);
    assert.equal(headerOnly.data.ok, true);
    assert.equal(headerOnly.data.decrypted_ok, false);
    assert.ok(headerOnly.data.size_bytes > 0);

    const fullDecrypt = await hub.json('/v1/homestead:verifyBackup', {
      method: 'POST',
      token: adminToken,
      body: { recovery_key: recoveryKey },
    });
    assert.equal(fullDecrypt.status, 200, fullDecrypt.text);
    assert.equal(fullDecrypt.data.ok, true);
    assert.equal(fullDecrypt.data.decrypted_ok, true);
  });

  it('console welcomeView implements 4-step skippable stepper in localStorage, Test latest backup, and Cloudflare helper', () => {
    const appJs = fs.readFileSync(path.join(REPO_ROOT, 'crates/hub/console/app.js'), 'utf8');
    assert.ok(appJs.includes('localStorage'));
    assert.match(appJs, /Skip to Home/i);
    assert.ok(appJs.includes('verifyBackup'));
    assert.match(appJs, /Test latest backup/i);
    assert.match(appJs, /cloudflare/i);
  });
});

// ===========================================================================
// Task 14 — Wi-Fi Discovery & Desktop Installers (5 tests)
// ===========================================================================
describe('Task 14 — Wi-Fi Discovery & Desktop Installers', () => {
  let lanHub;
  let lanOrigin;
  let lanIp;

  before(async () => {
    lanHub = await startHub({ host: '0.0.0.0' });
    await lanHub.setup({
      homestead_name: 'Ellis Homestead',
      admin_id: 'alex',
      display_name: 'Alex',
    });
    const info = await lanHub.json('/v1/homestead');
    assert.equal(info.status, 200);
    lanOrigin = info.data.lan_origin;
    lanIp = info.data.lan_ip;
  });

  after(async () => {
    if (lanHub) await lanHub.stop();
  });

  it('hub bound to 0.0.0.0:<P> exposes lan_origin and lan_ip in GET /v1/homestead', () => {
    assert.equal(lanOrigin, `http://ellis-homestead.local:${lanHub.port}`);
    assert.match(String(lanIp), /^\d{1,3}(\.\d{1,3}){3}$/);
    assert.notEqual(lanIp, '127.0.0.1');
  });

  it('live UDP mDNS PTR query for _homestead._tcp.local. receives valid RFC 6763 PTR, SRV, TXT, and A records', async () => {
    const responses = await probeMdnsService({
      qname: '_homestead._tcp.local.',
      qtype: DNS_TYPE.PTR,
      timeoutMs: 3000,
      retries: 3,
      match: (pkt) =>
        pkt.allRecords.some(
          (r) =>
            r.type === DNS_TYPE.PTR &&
            r.target.toLowerCase() === 'ellis-homestead._homestead._tcp.local',
        ),
    });

    const matchPkt = responses.find((pkt) =>
      pkt.allRecords.some(
        (r) =>
          r.type === DNS_TYPE.PTR &&
          r.target.toLowerCase() === 'ellis-homestead._homestead._tcp.local',
      ),
    );
    assert.ok(matchPkt, `expected mDNS PTR response for ellis-homestead, got ${responses.length} packets`);

    const srv = matchPkt.allRecords.find((r) => r.type === DNS_TYPE.SRV);
    assert.ok(srv, 'expected SRV record in mDNS PTR response');
    assert.equal(srv.srv.port, lanHub.port);
    assert.equal(srv.srv.target.toLowerCase(), 'ellis-homestead.local');

    const txt = matchPkt.allRecords.find((r) => r.type === DNS_TYPE.TXT);
    assert.ok(txt, 'expected TXT record in mDNS PTR response');
    assert.equal(txt.txt.map.name, 'Ellis Homestead');
    assert.equal(txt.txt.map.origin, lanOrigin);

    const aRec = matchPkt.allRecords.find((r) => r.type === DNS_TYPE.A);
    assert.ok(aRec, 'expected A record in mDNS PTR response');
    assert.equal(aRec.ip, lanIp);
  });

  it('direct mDNS SRV/TXT query for instance and A query for hostname succeed against live hub', async () => {
    const srvResps = await probeMdnsService({
      qname: 'ellis-homestead._homestead._tcp.local.',
      qtype: DNS_TYPE.SRV,
      timeoutMs: 2500,
      retries: 3,
      match: (pkt) => pkt.allRecords.some((r) => r.type === DNS_TYPE.SRV && r.srv.port === lanHub.port),
    });
    assert.ok(
      srvResps.some((pkt) => pkt.allRecords.some((r) => r.type === DNS_TYPE.SRV && r.srv.port === lanHub.port)),
      'expected direct SRV mDNS response',
    );

    const aResps = await probeMdnsService({
      qname: 'ellis-homestead.local.',
      qtype: DNS_TYPE.A,
      timeoutMs: 2500,
      retries: 3,
      match: (pkt) => pkt.allRecords.some((r) => r.type === DNS_TYPE.A && r.ip === lanIp),
    });
    assert.ok(
      aResps.some((pkt) => pkt.allRecords.some((r) => r.type === DNS_TYPE.A && r.ip === lanIp)),
      'expected direct A mDNS response',
    );
  });

  it('homestead-client discovery.rs and desktop/src/main.rs implement Wi-Fi discovery and stay-awake tray toggle', () => {
    const discPath = path.join(REPO_ROOT, 'clients/homestead-client/src/discovery.rs');
    assert.ok(fs.existsSync(discPath), 'missing clients/homestead-client/src/discovery.rs');
    const discSrc = fs.readFileSync(discPath, 'utf8');
    assert.ok(discSrc.includes('discover_local_homesteads'));
    assert.ok(discSrc.includes('DiscoveredHomestead'));

    const desktopMain = fs.readFileSync(path.join(REPO_ROOT, 'desktop/src/main.rs'), 'utf8');
    assert.ok(desktopMain.includes('Keep awake while plugged in'));
    assert.ok(desktopMain.includes('desktop-prefs.json'));
    assert.match(desktopMain, /caffeinate|systemd-inhibit/);
  });

  it('.github/workflows/desktop-release.yml defines native macOS/Windows/Linux Tauri releases and desktop/README.md documents Wi-Fi', () => {
    const wfPath = path.join(REPO_ROOT, '.github/workflows/desktop-release.yml');
    assert.ok(fs.existsSync(wfPath), 'missing .github/workflows/desktop-release.yml');
    const yml = fs.readFileSync(wfPath, 'utf8');
    assert.ok(yml.includes('tauri-apps/tauri-action'));
    assert.ok(yml.includes('macos-latest'));
    assert.ok(yml.includes('windows-latest'));
    assert.match(yml, /ubuntu-/);
    assert.equal(/docker/i.test(yml), false);

    const readme = fs.readFileSync(path.join(REPO_ROOT, 'desktop/README.md'), 'utf8');
    assert.match(readme, /Wi-Fi|LAN|\.local/i);
  });
});

function makeProduceClassifyHandler() {
  return (reqRecord) => {
    const raw = reqRecord.body || '';
    const quoted = raw.match(/"(Produce|produce)"/);
    const bare = quoted || raw.match(/\b(Produce|produce)\b/);
    const label = bare ? bare[1] : 'Produce';
    return { json: { label, confidence: 0.95 } };
  };
}

// ===========================================================================
// Task 15 — Homestead-Wide AI Service, Tiers, Policies & Console UX
// ===========================================================================
describe('Task 15 — Homestead-Wide AI Service, Tiers, Policies & Console UX', () => {
  it('T1-15.1: Admin GET/PATCH /v1/homestead/ai-settings supports off/local/cloud/hybrid, redacts key, preserves on omit, and clears on empty string', async () => {
    let hub = null;
    let ollama = null;
    let anthropic = null;
    try {
      ollama = await startMockOpenAiServer();
      anthropic = await startMockAnthropicServer();
      hub = await startHub();
      const { token: adminToken } = await hub.setup();

      const initial = await hub.json('/v1/homestead/ai-settings', { token: adminToken });
      assert.equal(initial.status, 200, initial.text);
      assert.equal(initial.data.mode, 'off');
      assert.equal(initial.data.default_daily_calls_local, 100);
      assert.equal(initial.data.default_daily_calls_cloud, 50);
      assert.equal(initial.data.default_daily_tokens_cloud, 200000);

      const localPatch = await hub.json('/v1/homestead/ai-settings', {
        method: 'PATCH',
        token: adminToken,
        body: {
          mode: 'local',
          local_provider: { kind: 'ollama', base_url: ollama.url },
          tiers: {
            fast: { provider: 'local', model: 'llama3.2:latest' },
            smart: { provider: 'local', model: 'llama3.2:latest' },
            vision: { provider: 'local', model: 'llava:latest' },
          },
        },
      });
      assert.equal(localPatch.status, 200, localPatch.text);
      assert.equal(localPatch.data.mode, 'local');
      assert.equal(localPatch.data.local_provider.base_url, ollama.url);
      assert.equal(localPatch.data.tiers.vision.model, 'llava:latest');

      const secretKey = 'sk-ant-t1-secret-abc';
      const cloudPatch = await hub.json('/v1/homestead/ai-settings', {
        method: 'PATCH',
        token: adminToken,
        body: {
          mode: 'cloud',
          cloud_provider: {
            kind: 'anthropic',
            base_url: anthropic.url,
            api_key: secretKey,
          },
          tiers: {
            fast: { provider: 'cloud', model: 'claude-3-5-haiku' },
            smart: { provider: 'cloud', model: 'claude-sonnet-4-5' },
            vision: { provider: 'cloud', model: 'claude-sonnet-4-5' },
          },
        },
      });
      assert.equal(cloudPatch.status, 200, cloudPatch.text);
      assert.equal(cloudPatch.data.mode, 'cloud');
      assert.equal(cloudPatch.data.cloud_provider.has_api_key, true);
      assert.equal(cloudPatch.data.cloud_provider.api_key, undefined);
      assert.equal(cloudPatch.text.includes(secretKey), false);

      // Omitting api_key preserves previously stored cloud secret
      const hybridPatch = await hub.json('/v1/homestead/ai-settings', {
        method: 'PATCH',
        token: adminToken,
        body: {
          mode: 'hybrid',
          local_provider: { kind: 'ollama', base_url: ollama.url },
          cloud_provider: { kind: 'anthropic', base_url: anthropic.url },
          tiers: {
            fast: { provider: 'local', model: 'llama3.2:latest' },
            smart: { provider: 'cloud', model: 'claude-sonnet-4-5' },
            vision: { provider: 'local', model: 'llava:latest' },
          },
        },
      });
      assert.equal(hybridPatch.status, 200, hybridPatch.text);
      assert.equal(hybridPatch.data.mode, 'hybrid');
      assert.equal(hybridPatch.data.cloud_provider.has_api_key, true);
      assert.equal(hybridPatch.text.includes(secretKey), false);

      // Empty string clears stored API key
      const clearPatch = await hub.json('/v1/homestead/ai-settings', {
        method: 'PATCH',
        token: adminToken,
        body: {
          cloud_provider: { kind: 'anthropic', base_url: anthropic.url, api_key: '' },
        },
      });
      assert.equal(clearPatch.status, 200, clearPatch.text);
      assert.equal(clearPatch.data.cloud_provider.has_api_key, false);
    } finally {
      if (hub) await hub.stop();
      if (anthropic) await anthropic.close();
      if (ollama) await ollama.close();
    }
  });

  it('T1-15.2: Legacy steward-settings.model auto-migrates into ai_settings on hub restart', async () => {
    let hub1 = null;
    let hub2 = null;
    let ollama = null;
    let tmpDir = null;
    try {
      ollama = await startMockOpenAiServer();
      tmpDir = makeTempDir('homestead-t1-15-2-');
      const dbPath = path.join(tmpDir, 'homestead.db');

      hub1 = await startHub({ tmpDir, dbPath, keepDir: true });
      await hub1.setup();
      await hub1.stop();
      hub1 = null;

      // Seed legacy steward model config and remove any ai_settings row
      const db = new DatabaseSync(dbPath);
      try {
        db.prepare("DELETE FROM settings WHERE key = 'ai_settings'").run();
      } finally {
        db.close();
      }
      setSqliteSetting(dbPath, 'steward', {
        enabled: true,
        model: {
          where: 'this-computer',
          url: ollama.url,
          name: 'llama3.2:latest',
        },
      });

      hub2 = await startHub({ tmpDir, dbPath, keepDir: true });
      const { token: adminToken } = await hub2.localSignIn('people/alex');
      const res = await hub2.json('/v1/homestead/ai-settings', { token: adminToken });
      assert.equal(res.status, 200, res.text);
      assert.equal(res.data.mode, 'local');
      assert.equal(res.data.local_provider.base_url, ollama.url);
      assert.equal(res.data.tiers.fast.provider, 'local');
      assert.equal(res.data.tiers.fast.model, 'llama3.2:latest');
    } finally {
      if (hub2) await hub2.stop();
      if (hub1) await hub1.stop();
      if (ollama) await ollama.close();
      if (tmpDir) cleanupDir(tmpDir);
    }
  });

  it('T1-15.3: GET /v1/homestead/ai-models tags vision vs text-only models and POST /v1/homestead/ai-settings:test verifies local & cloud tiers', async () => {
    let hub = null;
    let fixedOllama = null;
    let fixedLmStudio = null;
    let ephOllama = null;
    let ephAnthropic = null;
    try {
      hub = await startHub();
      const { token: adminToken } = await hub.setup();

      // Fixed loopback discovery probe (11434 + 1234)
      try {
        fixedOllama = await startMockOpenAiServer({
          port: 11434,
          models: ['llama3.2:latest', 'llava:latest', 'llama3.2-vision:latest'],
        });
        fixedLmStudio = await startMockOpenAiServer({
          port: 1234,
          models: ['local-llama-3.1-8b'],
        });

        const modelsRes = await hub.json('/v1/homestead/ai-models', { token: adminToken });
        assert.equal(modelsRes.status, 200, modelsRes.text);
        assert.ok(Array.isArray(modelsRes.data.providers), modelsRes.text);

        const ollamaProv = modelsRes.data.providers.find((p) => /ollama/i.test(p.name || p.kind || ''));
        assert.ok(ollamaProv, `expected Ollama provider in ${modelsRes.text}`);
        const byName = new Map(
          ollamaProv.models.map((m) => (typeof m === 'string' ? [m, { name: m }] : [m.name, m])),
        );
        assert.equal(byName.get('llava:latest')?.vision, true);
        assert.equal(byName.get('llama3.2-vision:latest')?.vision, true);
        assert.equal(byName.get('llama3.2:latest')?.vision, false);

        const lmProv = modelsRes.data.providers.find((p) => /lm\s*studio/i.test(p.name || p.kind || ''));
        assert.ok(lmProv, `expected LM Studio provider in ${modelsRes.text}`);
        assert.ok(
          lmProv.models.some((m) => (typeof m === 'string' ? m : m.name) === 'local-llama-3.1-8b'),
        );
      } finally {
        if (fixedLmStudio) {
          await fixedLmStudio.close();
          fixedLmStudio = null;
        }
        if (fixedOllama) {
          await fixedOllama.close();
          fixedOllama = null;
        }
      }

      // Ephemeral hybrid health test
      ephOllama = await startMockOpenAiServer({ defaultReply: { content: 'pong' } });
      ephAnthropic = await startMockAnthropicServer({
        expectedApiKey: 'sk-test-health',
        defaultReply: { text: 'pong-cloud' },
      });

      const cfg = await hub.json('/v1/homestead/ai-settings', {
        method: 'PATCH',
        token: adminToken,
        body: {
          mode: 'hybrid',
          local_provider: { kind: 'ollama', base_url: ephOllama.url },
          cloud_provider: {
            kind: 'anthropic',
            base_url: ephAnthropic.url,
            api_key: 'sk-test-health',
          },
          tiers: {
            fast: { provider: 'local', model: 'llama3.2:latest' },
            smart: { provider: 'cloud', model: 'claude-sonnet-4-5' },
            vision: { provider: 'local', model: 'llava:latest' },
          },
        },
      });
      assert.equal(cfg.status, 200, cfg.text);

      const testFast = await hub.json('/v1/homestead/ai-settings:test', {
        method: 'POST',
        token: adminToken,
        body: { tier: 'fast' },
      });
      assert.equal(testFast.status, 200, testFast.text);
      assert.equal(testFast.data.ok, true);
      assert.equal(testFast.data.tier, 'fast');
      assert.equal(testFast.data.provider_kind, 'local');
      assert.equal(typeof testFast.data.latency_ms, 'number');
      assert.ok(ephOllama.requests.length >= 1);

      const testSmart = await hub.json('/v1/homestead/ai-settings:test', {
        method: 'POST',
        token: adminToken,
        body: { tier: 'smart' },
      });
      assert.equal(testSmart.status, 200, testSmart.text);
      assert.equal(testSmart.data.ok, true);
      assert.equal(testSmart.data.tier, 'smart');
      assert.equal(testSmart.data.provider_kind, 'cloud');
      assert.equal(typeof testSmart.data.latency_ms, 'number');
      assert.ok(ephAnthropic.requests.length >= 1);
      assert.equal(ephAnthropic.requests[0].headers['x-api-key'], 'sk-test-health');
    } finally {
      if (ephAnthropic) await ephAnthropic.close();
      if (ephOllama) await ephOllama.close();
      if (fixedLmStudio) await fixedLmStudio.close();
      if (fixedOllama) await fixedOllama.close();
      if (hub) await hub.stop();
    }
  });

  it('T1-15.4: GET/PATCH /v1/apps/{id}/ai-policy seeds from ai.default_local_only and governs GET /v1/ai/capabilities', async () => {
    let hub = null;
    let ollama = null;
    let anthropic = null;
    try {
      ollama = await startMockOpenAiServer();
      anthropic = await startMockAnthropicServer();
      hub = await startHub();
      const { token: adminToken } = await hub.setup();

      const cfg = await hub.json('/v1/homestead/ai-settings', {
        method: 'PATCH',
        token: adminToken,
        body: {
          mode: 'hybrid',
          local_provider: { kind: 'ollama', base_url: ollama.url },
          cloud_provider: { kind: 'anthropic', base_url: anthropic.url, api_key: 'sk-ant-policy' },
          tiers: {
            fast: { provider: 'local', model: 'llama3.2:latest' },
            smart: { provider: 'cloud', model: 'claude-sonnet-4-5' },
            vision: { provider: 'local', model: 'llava:latest' },
          },
        },
      });
      assert.equal(cfg.status, 200, cfg.text);

      const files = {
        'manifest.json': makeManifest({
          id: 'tax-helper',
          display_name: 'Tax Helper',
          permissions: ['ai:use', 'ai:vision', 'blobs:read'],
          ai: {
            required: false,
            tiers: ['fast', 'smart', 'vision'],
            default_local_only: true,
            reason: 'Keeps tax docs on this computer.',
          },
        }),
      };

      const preview = await hub.previewApp(adminToken, files);
      assert.equal(preview.status, 200, preview.text);
      assert.match(preview.text, /ai|vision|local|computer/i);

      const install = await hub.installApp(adminToken, files);
      assert.equal(install.status, 200, install.text);

      const pol1 = await hub.json('/v1/apps/tax-helper/ai-policy', { token: adminToken });
      assert.equal(pol1.status, 200, pol1.text);
      assert.equal(pol1.data.local_only, true);
      assert.equal(pol1.data.usage_today.call_count, 0);

      const { token: appToken } = await hub.issueAppToken(adminToken, 'tax-helper');
      const caps1 = await hub.json('/v1/ai/capabilities', { token: appToken });
      assert.equal(caps1.status, 200, caps1.text);
      assert.equal(caps1.data.available, true);
      assert.equal(caps1.data.local_only, true);
      assert.equal(caps1.data.tiers.fast, true);
      assert.equal(caps1.data.tiers.vision, true);
      assert.equal(caps1.data.tiers.smart, false, 'cloud smart tier must be hidden when local_only is true');
      assert.ok(caps1.data.remaining_today > 0);

      const pol2 = await hub.json('/v1/apps/tax-helper/ai-policy', {
        method: 'PATCH',
        token: adminToken,
        body: { local_only: false, daily_call_limit: 25, daily_token_limit: 50000 },
      });
      assert.equal(pol2.status, 200, pol2.text);
      assert.equal(pol2.data.local_only, false);
      assert.equal(pol2.data.daily_call_limit, 25);
      assert.equal(pol2.data.daily_token_limit, 50000);

      const caps2 = await hub.json('/v1/ai/capabilities', { token: appToken });
      assert.equal(caps2.status, 200, caps2.text);
      assert.equal(caps2.data.local_only, false);
      assert.equal(caps2.data.tiers.smart, true);
      assert.equal(caps2.data.remaining_today, 25);
    } finally {
      if (hub) await hub.stop();
      if (anthropic) await anthropic.close();
      if (ollama) await ollama.close();
    }
  });

  it('T1-15.5: POST /v1/ai:generate supports non-streaming text, cloud Anthropic, structured JSON schema, and vision blobs', async () => {
    let hub = null;
    let ollama = null;
    let anthropic = null;
    try {
      ollama = await startMockOpenAiServer({
        replies: [
          { content: 'Hello from local Ollama', usage: { prompt_tokens: 10, completion_tokens: 6, total_tokens: 16 } },
          { json: { merchant: 'Green Grocer', total: 42.5 } },
          { json: { merchant: 'Corner Cafe', total: 8.75 } },
        ],
      });
      anthropic = await startMockAnthropicServer({
        expectedApiKey: 'sk-ant-t1-15-5',
        replies: [{ text: 'Cloud summary ok', usage: { input_tokens: 18, output_tokens: 7 } }],
      });
      hub = await startHub();
      const { token: adminToken } = await hub.setup();

      const cfg = await hub.json('/v1/homestead/ai-settings', {
        method: 'PATCH',
        token: adminToken,
        body: {
          mode: 'hybrid',
          local_provider: { kind: 'ollama', base_url: ollama.url },
          cloud_provider: { kind: 'anthropic', base_url: anthropic.url, api_key: 'sk-ant-t1-15-5' },
          tiers: {
            fast: { provider: 'local', model: 'llama3.2:latest' },
            smart: { provider: 'cloud', model: 'claude-sonnet-4-5' },
            vision: { provider: 'local', model: 'llava:latest' },
          },
        },
      });
      assert.equal(cfg.status, 200, cfg.text);

      const pngBlob = await hub.uploadBlob(adminToken, TINY_PNG_BUFFER, { contentType: 'image/png' });
      assert.equal(pngBlob.status, 200, pngBlob.text);
      assert.ok(pngBlob.path);

      const inst = await hub.installApp(adminToken, {
        'manifest.json': makeManifest({
          id: 'doc-reader',
          display_name: 'Doc Reader',
          permissions: ['ai:use', 'ai:vision', 'blobs:read'],
        }),
      });
      assert.equal(inst.status, 200, inst.text);
      const { token: appToken } = await hub.issueAppToken(adminToken, 'doc-reader');

      // 1. Local text
      const rText = await hub.json('/v1/ai:generate', {
        method: 'POST',
        token: appToken,
        body: { tier: 'fast', prompt: 'Say hello' },
      });
      assert.equal(rText.status, 200, rText.text);
      assert.equal(rText.data.text, 'Hello from local Ollama');
      assert.equal(rText.data.tier, 'fast');
      assert.equal(rText.data.provider_kind, 'local');
      assert.ok(rText.data.usage.input_tokens > 0);

      // 2. Cloud Anthropic
      const rCloud = await hub.json('/v1/ai:generate', {
        method: 'POST',
        token: appToken,
        body: { tier: 'smart', prompt: 'Summarize', system: 'Be brief' },
      });
      assert.equal(rCloud.status, 200, rCloud.text);
      assert.equal(rCloud.data.text, 'Cloud summary ok');
      assert.equal(rCloud.data.provider_kind, 'cloud');
      assert.equal(anthropic.requests.length, 1);
      assert.equal(anthropic.requests[0].headers['x-api-key'], 'sk-ant-t1-15-5');
      assert.equal(anthropic.requests[0].headers['anthropic-version'], '2023-06-01');

      // 3. Structured JSON schema
      const receiptSchema = {
        type: 'object',
        required: ['merchant', 'total'],
        properties: {
          merchant: { type: 'string' },
          total: { type: 'number' },
        },
      };
      const rSchema = await hub.json('/v1/ai:generate', {
        method: 'POST',
        token: appToken,
        body: { tier: 'fast', prompt: 'Parse receipt', schema: receiptSchema },
      });
      assert.equal(rSchema.status, 200, rSchema.text);
      assert.deepEqual(rSchema.data.data, { merchant: 'Green Grocer', total: 42.5 });

      // 4. Vision blobs
      const rVision = await hub.json('/v1/ai:generate', {
        method: 'POST',
        token: appToken,
        body: {
          tier: 'vision',
          prompt: 'Read receipt image',
          blobs: [pngBlob.path],
          schema: receiptSchema,
        },
      });
      assert.equal(rVision.status, 200, rVision.text);
      assert.deepEqual(rVision.data.data, { merchant: 'Corner Cafe', total: 8.75 });
      const visionReq = ollama.requests[ollama.requests.length - 1];
      assert.ok(
        visionReq.body.includes(TINY_PNG_BASE64),
        'vision provider request must include base64-encoded PNG bytes from blob store',
      );
    } finally {
      if (hub) await hub.stop();
      if (anthropic) await anthropic.close();
      if (ollama) await ollama.close();
    }
  });

  it('T1-15.6: Console AI Models card, install privacy destination copy, app detail local-only toggle, and zero hub/badge violations', () => {
    const appJsPath = path.join(REPO_ROOT, 'crates/hub/console/app.js');
    execFileSync(process.execPath, ['--check', appJsPath]);

    const appJs = fs.readFileSync(appJsPath, 'utf8');
    const indexHtml = fs.readFileSync(path.join(REPO_ROOT, 'crates/hub/console/index.html'), 'utf8');
    const combined = `${appJs}\n${indexHtml}`;

    // Settings AI Models card wiring
    assert.match(appJs, /homestead\/ai-settings/);
    assert.match(appJs, /homestead\/ai-models/);
    assert.match(appJs, /homestead\/ai-settings:test/);
    assert.match(appJs, /\bfast\b/i);
    assert.match(appJs, /\bsmart\b/i);
    assert.match(appJs, /\bvision\b/i);
    assert.match(
      appJs,
      /<details|\bh\(\s*['"]details['"]|createElement\(\s*['"]details['"]\)|\bel\(\s*['"]details['"]/,
      'cloud API key configuration must stay collapsed inside <details>',
    );

    // Install privacy copy & required-AI warning
    assert.match(combined, /this computer/i);
    assert.match(combined, /cloud provider|app developer/i);
    assert.match(appJs, /ai\.required|required/i);

    // App detail per-app local-only toggle & daily usage
    assert.match(appJs, /ai-policy/);
    assert.match(appJs, /local_only/);
    assert.match(appJs, /usage_today|daily_call_limit|call_count/);

    // Strict Homestead copy & zero-trust-badge invariants
    assert.deepEqual(findHubCopyViolations(appJs), []);
    assert.deepEqual(findTrustBadgeViolations(appJs), []);
  });
});

// ===========================================================================
// Task 16 — App AI Runtime, Streaming HTTP/SDK/Native & Example Integration
// ===========================================================================
describe('Task 16 — App AI Runtime, Streaming HTTP/SDK/Native & Example Integration', () => {
  it('T1-16.1: POST /v1/ai:generate with stream: true emits SSE event: delta + event: done for both local Ollama and cloud Anthropic', async () => {
    let hub = null;
    let ollama = null;
    let anthropic = null;
    try {
      ollama = await startMockOpenAiServer({
        replies: [
          {
            chunks: ['Fresh ', 'local ', 'bread'],
            usage: { prompt_tokens: 8, completion_tokens: 5, total_tokens: 13 },
          },
        ],
      });
      anthropic = await startMockAnthropicServer({
        expectedApiKey: 'sk-ant-stream',
        replies: [
          {
            chunks: ['Cloud ', 'summary'],
            usage: { input_tokens: 12, output_tokens: 6 },
          },
        ],
      });
      hub = await startHub();
      const { token: adminToken } = await hub.setup();

      const cfg = await hub.json('/v1/homestead/ai-settings', {
        method: 'PATCH',
        token: adminToken,
        body: {
          mode: 'hybrid',
          local_provider: { kind: 'ollama', base_url: ollama.url },
          cloud_provider: { kind: 'anthropic', base_url: anthropic.url, api_key: 'sk-ant-stream' },
          tiers: {
            fast: { provider: 'local', model: 'llama3.2:latest' },
            smart: { provider: 'cloud', model: 'claude-sonnet-4-5' },
            vision: { provider: 'local', model: 'llava:latest' },
          },
        },
      });
      assert.equal(cfg.status, 200, cfg.text);

      const inst = await hub.installApp(adminToken, {
        'manifest.json': makeManifest({
          id: 'sse-demo',
          display_name: 'SSE Demo',
          permissions: ['ai:use'],
        }),
      });
      assert.equal(inst.status, 200, inst.text);
      const { token: appToken } = await hub.issueAppToken(adminToken, 'sse-demo');

      const localSse = await hub.postSse('/v1/ai:generate', {
        token: appToken,
        body: { tier: 'fast', prompt: 'Stream local', stream: true },
      });
      assert.equal(localSse.status, 200);
      assert.match(String(localSse.headers['content-type'] || ''), /text\/event-stream/i);
      assert.equal(localSse.deltas.map((d) => d.text).join(''), 'Fresh local bread');
      assert.ok(localSse.done, 'expected event: done frame');
      assert.equal(localSse.done.tier, 'fast');
      assert.equal(localSse.done.provider_kind, 'local');
      assert.ok(localSse.done.usage.output_tokens > 0);

      const cloudSse = await hub.postSse('/v1/ai:generate', {
        token: appToken,
        body: { tier: 'smart', prompt: 'Stream cloud', stream: true },
      });
      assert.equal(cloudSse.status, 200);
      assert.equal(cloudSse.deltas.map((d) => d.text).join(''), 'Cloud summary');
      assert.ok(cloudSse.done, 'expected event: done frame from Anthropic');
      assert.equal(cloudSse.done.tier, 'smart');
      assert.equal(cloudSse.done.provider_kind, 'cloud');
    } finally {
      if (hub) await hub.stop();
      if (anthropic) await anthropic.close();
      if (ollama) await ollama.close();
    }
  });

  it('T1-16.2: QuickJS frozen homestead.ai.{available,capabilities,generate,classify,extract} works inside installed app handlers', async () => {
    let hub = null;
    let ollama = null;
    try {
      ollama = await startMockOpenAiServer({
        replies: [
          { content: 'QuickJS hello' },
          { json: { label: 'Produce', confidence: 0.95 } },
          { json: { merchant: 'Farm Stand' } },
        ],
      });
      hub = await startHub();
      const { token: adminToken } = await hub.setup();

      const cfg = await hub.json('/v1/homestead/ai-settings', {
        method: 'PATCH',
        token: adminToken,
        body: {
          mode: 'local',
          local_provider: { kind: 'ollama', base_url: ollama.url },
          tiers: {
            fast: { provider: 'local', model: 'llama3.2:latest' },
            smart: { provider: 'local', model: 'llama3.2:latest' },
            vision: { provider: 'local', model: 'llava:latest' },
          },
        },
      });
      assert.equal(cfg.status, 200, cfg.text);

      const pngBlob = await hub.uploadBlob(adminToken, TINY_PNG_BUFFER, { contentType: 'image/png' });
      assert.equal(pngBlob.status, 200, pngBlob.text);

      const inst = await hub.installApp(adminToken, {
        'manifest.json': makeManifest({
          id: 'ai-handler-demo',
          display_name: 'AI Handler Demo',
          permissions: ['ai:use', 'ai:vision', 'blobs:read'],
          handlers: [
            { id: 'h-check', file: 'handlers/check.js', from_pages: true },
            { id: 'h-gen', file: 'handlers/gen.js', from_pages: true },
            { id: 'h-classify', file: 'handlers/classify.js', from_pages: true },
            { id: 'h-extract', file: 'handlers/extract.js', from_pages: true },
          ],
        }),
        'handlers/check.js': `function run() {
          return {
            frozen: Object.isFrozen(homestead.ai),
            available: homestead.ai.available(),
            caps: homestead.ai.capabilities(),
          };
        }`,
        'handlers/gen.js': `function run() {
          return homestead.ai.generate({ prompt: 'Hello', tier: 'fast' });
        }`,
        'handlers/classify.js': `function run() {
          return homestead.ai.classify({ text: 'Baby Spinach', labels: ['Produce', 'Dairy', 'Bakery'] });
        }`,
        'handlers/extract.js': `function run(event) {
          return homestead.ai.extract({
            prompt: 'Read receipt',
            blobs: [event.input.blob],
            tier: 'vision',
            schema: {
              type: 'object',
              required: ['merchant'],
              properties: { merchant: { type: 'string' } },
            },
          });
        }`,
      });
      assert.equal(inst.status, 200, inst.text);

      const rCheck = await hub.json('/v1/apps/ai-handler-demo:runHandler', {
        method: 'POST',
        token: adminToken,
        body: { handler: 'h-check' },
      });
      assert.equal(rCheck.status, 200, rCheck.text);
      assert.equal(rCheck.data.status, 'succeeded', rCheck.text);
      assert.equal(rCheck.data.result.frozen, true);
      assert.equal(rCheck.data.result.available, true);
      assert.equal(rCheck.data.result.caps.tiers.fast, true);
      assert.equal(rCheck.data.result.caps.tiers.vision, true);

      const rGen = await hub.json('/v1/apps/ai-handler-demo:runHandler', {
        method: 'POST',
        token: adminToken,
        body: { handler: 'h-gen' },
      });
      assert.equal(rGen.status, 200, rGen.text);
      assert.equal(rGen.data.status, 'succeeded', rGen.text);
      assert.equal(rGen.data.result.text, 'QuickJS hello');

      const rClass = await hub.json('/v1/apps/ai-handler-demo:runHandler', {
        method: 'POST',
        token: adminToken,
        body: { handler: 'h-classify' },
      });
      assert.equal(rClass.status, 200, rClass.text);
      assert.equal(rClass.data.status, 'succeeded', rClass.text);
      assert.equal(rClass.data.result.label, 'Produce');
      assert.equal(typeof rClass.data.result.confidence, 'number');

      const rExt = await hub.json('/v1/apps/ai-handler-demo:runHandler', {
        method: 'POST',
        token: adminToken,
        body: { handler: 'h-extract', input: { blob: pngBlob.path } },
      });
      assert.equal(rExt.status, 200, rExt.text);
      assert.equal(rExt.data.status, 'succeeded', rExt.text);
      assert.equal(rExt.data.result.data.merchant, 'Farm Stand');

      const lastReq = ollama.requests[ollama.requests.length - 1];
      assert.ok(
        lastReq.body.includes(TINY_PNG_BASE64),
        'vision extract in QuickJS must resolve PNG bytes from hub blob store outside JS heap',
      );
    } finally {
      if (hub) await hub.stop();
      if (ollama) await ollama.close();
    }
  });

  it('T1-16.3: Sandbox default ai_mode="stub" returns deterministic schema-conforming JSON and SSE with 0 network calls', async () => {
    let hub = null;
    let ollama = null;
    try {
      ollama = await startMockOpenAiServer();
      hub = await startHub();
      const { token: adminToken } = await hub.setup();

      const cfg = await hub.json('/v1/homestead/ai-settings', {
        method: 'PATCH',
        token: adminToken,
        body: {
          mode: 'local',
          local_provider: { kind: 'ollama', base_url: ollama.url },
          tiers: {
            fast: { provider: 'local', model: 'llama3.2:latest' },
            smart: { provider: 'local', model: 'llama3.2:latest' },
            vision: { provider: 'local', model: 'llava:latest' },
          },
        },
      });
      assert.equal(cfg.status, 200, cfg.text);
      ollama.reset();

      const sb = await hub.json('/v1/sandboxes', {
        method: 'POST',
        token: adminToken,
        body: { copy_apps: false, sample_data: false },
      });
      assert.equal(sb.status, 200, sb.text);
      assert.equal(sb.data.ai_mode, 'stub');

      const complexSchema = {
        type: 'object',
        required: ['category', 'title', 'amount', 'count', 'verified', 'tags', 'meta'],
        properties: {
          category: { type: 'string', enum: ['groceries', 'dining', 'travel'] },
          title: { type: 'string' },
          amount: { type: 'number' },
          count: { type: 'integer' },
          verified: { type: 'boolean' },
          tags: { type: 'array', items: { type: 'string' } },
          meta: {
            type: 'object',
            required: ['note'],
            properties: { note: { type: 'string' } },
          },
        },
      };

      const call1 = await hub.json(`/sandboxes/${sb.data.id}/v1/ai:generate`, {
        method: 'POST',
        token: sb.data.token,
        body: { tier: 'fast', prompt: 'Stub test', schema: complexSchema },
      });
      const call2 = await hub.json(`/sandboxes/${sb.data.id}/v1/ai:generate`, {
        method: 'POST',
        token: sb.data.token,
        body: { tier: 'fast', prompt: 'Stub test', schema: complexSchema },
      });
      assert.equal(call1.status, 200, call1.text);
      assert.equal(call2.status, 200, call2.text);
      assert.equal(call1.data.provider_kind, 'sandbox_stub');
      assert.deepEqual(call1.data.data, call2.data.data);
      assert.ok(['groceries', 'dining', 'travel'].includes(call1.data.data.category));
      assert.equal(typeof call1.data.data.title, 'string');
      assert.equal(typeof call1.data.data.amount, 'number');
      assert.equal(Number.isInteger(call1.data.data.count), true);
      assert.equal(typeof call1.data.data.verified, 'boolean');
      assert.ok(Array.isArray(call1.data.data.tags));
      assert.equal(typeof call1.data.data.meta.note, 'string');

      // Streaming stub SSE
      const stubSse = await hub.postSse(`/sandboxes/${sb.data.id}/v1/ai:generate`, {
        token: sb.data.token,
        body: { tier: 'fast', prompt: 'Stream stub', stream: true },
      });
      assert.equal(stubSse.status, 200);
      assert.ok(stubSse.deltas.length >= 1);
      assert.equal(stubSse.done?.provider_kind, 'sandbox_stub');

      assert.equal(ollama.requests.length, 0, 'sandbox stub mode must make ZERO upstream network calls');
    } finally {
      if (hub) await hub.stop();
      if (ollama) await ollama.close();
    }
  });

  it('T1-16.4: Sandbox ai_mode="live" delegates cleanly to parent hub AI provider', async () => {
    let hub = null;
    let ollama = null;
    try {
      ollama = await startMockOpenAiServer({ defaultReply: { content: 'Live sandbox reply' } });
      hub = await startHub();
      const { token: adminToken } = await hub.setup();

      const cfg = await hub.json('/v1/homestead/ai-settings', {
        method: 'PATCH',
        token: adminToken,
        body: {
          mode: 'local',
          local_provider: { kind: 'ollama', base_url: ollama.url },
          tiers: {
            fast: { provider: 'local', model: 'llama3.2:latest' },
            smart: { provider: 'local', model: 'llama3.2:latest' },
            vision: { provider: 'local', model: 'llava:latest' },
          },
        },
      });
      assert.equal(cfg.status, 200, cfg.text);

      const sb = await hub.json('/v1/sandboxes', {
        method: 'POST',
        token: adminToken,
        body: { copy_apps: false, sample_data: false, ai_mode: 'live' },
      });
      assert.equal(sb.status, 200, sb.text);
      assert.equal(sb.data.ai_mode, 'live');

      const gen = await hub.json(`/sandboxes/${sb.data.id}/v1/ai:generate`, {
        method: 'POST',
        token: sb.data.token,
        body: { tier: 'fast', prompt: 'Hello from live sandbox' },
      });
      assert.equal(gen.status, 200, gen.text);
      assert.equal(gen.data.text, 'Live sandbox reply');
      assert.equal(gen.data.provider_kind, 'local');
      assert.equal(ollama.requests.length, 1);
    } finally {
      if (hub) await hub.stop();
      if (ollama) await ollama.close();
    }
  });

  it('T1-16.5: Real Web SDK sdk/js/homestead.js hs.ai.{capabilities,available,generate,stream,classify,extract} works end-to-end against live hub', async () => {
    let hub = null;
    let ollama = null;
    try {
      ollama = await startMockOpenAiServer({
        handler(reqRecord) {
          if (reqRecord.json?.stream) {
            return { chunks: ['Stream ', 'works!'] };
          }
          if (/Dairy|Produce/.test(reqRecord.body)) {
            return { json: { label: 'Dairy', confidence: 0.97 } };
          }
          if (reqRecord.body.includes(TINY_PNG_BASE64)) {
            return { json: { merchant: 'SDK Market', total: 19.25 } };
          }
          return { content: 'SDK generate reply' };
        },
      });
      hub = await startHub();
      const { token: adminToken } = await hub.setup();

      const cfg = await hub.json('/v1/homestead/ai-settings', {
        method: 'PATCH',
        token: adminToken,
        body: {
          mode: 'local',
          local_provider: { kind: 'ollama', base_url: ollama.url },
          tiers: {
            fast: { provider: 'local', model: 'llama3.2:latest' },
            smart: { provider: 'local', model: 'llama3.2:latest' },
            vision: { provider: 'local', model: 'llava:latest' },
          },
        },
      });
      assert.equal(cfg.status, 200, cfg.text);

      const pngBlob = await hub.uploadBlob(adminToken, TINY_PNG_BUFFER, { contentType: 'image/png' });
      assert.equal(pngBlob.status, 200, pngBlob.text);

      const inst = await hub.installApp(adminToken, {
        'manifest.json': makeManifest({
          id: 'ai-web-app',
          display_name: 'AI Web App',
          permissions: ['ai:use', 'ai:vision', 'blobs:read'],
          pages: { entry: 'index.html' },
        }),
        'index.html': '<!doctype html><html><body>AI Web App</body></html>',
      });
      assert.equal(inst.status, 200, inst.text);

      const { token: pageToken } = await hub.authorizePage(adminToken, 'ai-web-app');
      const { connect } = await import(pathToFileURL(path.join(REPO_ROOT, 'sdk/js/homestead.js')).href);
      const hs = await connect(hub.sdkOptions('ai-web-app', pageToken));

      assert.equal(await hs.ai.available(), true);

      const caps = await hs.ai.capabilities();
      assert.equal(caps.available, true);
      assert.equal(caps.local_only, false);
      assert.equal(caps.tiers.fast, true);
      assert.equal(caps.tiers.vision, true);
      assert.equal(typeof caps.remaining_today, 'number');

      const gen = await hs.ai.generate({ tier: 'fast', prompt: 'Hi from SDK' });
      assert.equal(gen.text, 'SDK generate reply');
      assert.equal(gen.tier, 'fast');
      assert.equal(gen.provider_kind, 'local');
      assert.ok(gen.usage);

      const streamChunks = [];
      const streamed = await hs.ai.stream({ tier: 'fast', prompt: 'Stream please' }, (delta) => {
        streamChunks.push(typeof delta === 'string' ? delta : delta.text);
      });
      assert.equal(streamChunks.join(''), 'Stream works!');
      assert.equal(streamed.text, 'Stream works!');
      assert.equal(streamed.provider_kind, 'local');

      const classified = await hs.ai.classify({ text: 'Whole Milk', labels: ['Dairy', 'Produce'] });
      assert.equal(classified.label, 'Dairy');
      assert.equal(typeof classified.confidence, 'number');

      const extracted = await hs.ai.extract({
        prompt: 'Extract receipt',
        blobs: [pngBlob.path],
        tier: 'vision',
        schema: {
          type: 'object',
          required: ['merchant', 'total'],
          properties: {
            merchant: { type: 'string' },
            total: { type: 'number' },
          },
        },
      });
      assert.deepEqual(extracted.data, { merchant: 'SDK Market', total: 19.25 });
    } finally {
      if (hub) await hub.stop();
      if (ollama) await ollama.close();
    }
  });

  it('T1-16.6: Dynamic TypeScript defs (/_homestead/sdk.d.ts, /_homestead/homestead.d.ts, /v1/types:typescript) export PageAiClient & HandlerAiAPI', async () => {
    let hub = null;
    try {
      hub = await startHub();
      const { token: adminToken } = await hub.setup();

      const inst = await hub.installApp(adminToken, {
        'manifest.json': makeManifest({
          id: 'dts-ai-app',
          display_name: 'DTS AI App',
          permissions: ['ai:use'],
          pages: { entry: 'index.html' },
        }),
        'index.html': '<!doctype html><html><body>hi</body></html>',
      });
      assert.equal(inst.status, 200, inst.text);

      const sdkDts = await hub.appRequest('dts-ai-app', '/_homestead/sdk.d.ts');
      const aliasDts = await hub.appRequest('dts-ai-app', '/_homestead/homestead.d.ts');
      const typesTs = await hub.request('/v1/types:typescript', { token: adminToken });

      assert.equal(sdkDts.status, 200, sdkDts.text);
      assert.equal(aliasDts.status, 200, aliasDts.text);
      assert.equal(typesTs.status, 200, typesTs.text);
      assert.equal(aliasDts.text, sdkDts.text);

      const staticDts = fs.readFileSync(path.join(REPO_ROOT, 'sdk/js/homestead.d.ts'), 'utf8');
      for (const content of [sdkDts.text, staticDts]) {
        for (const sym of [
          'PageAiClient',
          'HandlerAiAPI',
          'AiCapabilities',
          'AiGenerateRequest',
          'AiGenerateResponse',
          'AiClassifyRequest',
          'AiExtractRequest',
        ]) {
          assert.ok(content.includes(sym), `missing TypeScript AI symbol ${sym}`);
        }
        assert.match(
          content,
          /\bstream\s*(?:<[^\n]*>)?\s*\(/,
          'missing TypeScript AI method stream(...)',
        );
      }
    } finally {
      if (hub) await hub.stop();
    }
  });

  it('T1-16.7: Native OAuth client with ai:use + ai metadata calls /v1/ai/capabilities & /v1/ai:generate (JSON + SSE) and UniFFI AI surface exists', async () => {
    let hub = null;
    let ollama = null;
    try {
      ollama = await startMockOpenAiServer({
        replies: [
          { content: 'Native non-stream reply' },
          { chunks: ['Native ', 'stream ', 'reply'] },
        ],
      });
      hub = await startHub();
      const { token: adminToken } = await hub.setup();

      const cfg = await hub.json('/v1/homestead/ai-settings', {
        method: 'PATCH',
        token: adminToken,
        body: {
          mode: 'local',
          local_provider: { kind: 'ollama', base_url: ollama.url },
          tiers: {
            fast: { provider: 'local', model: 'llama3.2:latest' },
            smart: { provider: 'local', model: 'llama3.2:latest' },
            vision: { provider: 'local', model: 'llava:latest' },
          },
        },
      });
      assert.equal(cfg.status, 200, cfg.text);

      const native = await hub.oauthFlow({
        clientName: 'NativeNoteAI',
        redirectUri: 'app.nativenote:/oauth',
        scope: 'ai:use',
        ai: {
          required: false,
          tiers: ['fast'],
          default_local_only: true,
          reason: 'Drafts notes locally',
        },
        approverToken: adminToken,
      });
      assert.ok(native.accessToken);
      assert.ok(native.appId);

      const pol = await hub.json(`/v1/apps/${native.appId}/ai-policy`, { token: adminToken });
      assert.equal(pol.status, 200, pol.text);
      assert.equal(pol.data.local_only, true);

      const caps = await hub.json('/v1/ai/capabilities', { token: native.accessToken });
      assert.equal(caps.status, 200, caps.text);
      assert.equal(caps.data.available, true);
      assert.equal(caps.data.local_only, true);
      assert.equal(caps.data.tiers.fast, true);

      const gen = await hub.json('/v1/ai:generate', {
        method: 'POST',
        token: native.accessToken,
        body: { tier: 'fast', prompt: 'Summarize note' },
      });
      assert.equal(gen.status, 200, gen.text);
      assert.equal(gen.data.text, 'Native non-stream reply');

      const sse = await hub.postSse('/v1/ai:generate', {
        token: native.accessToken,
        body: { tier: 'fast', prompt: 'Stream note', stream: true },
      });
      assert.equal(sse.status, 200);
      assert.equal(sse.deltas.map((d) => d.text).join(''), 'Native stream reply');
      assert.equal(sse.done?.provider_kind, 'local');

      // Verify UniFFI native client AI parity surface in clients/homestead-client/src/
      const clientSrcDir = path.join(REPO_ROOT, 'clients/homestead-client/src');
      const rsFiles = fs
        .readdirSync(clientSrcDir)
        .filter((f) => f.endsWith('.rs'))
        .map((f) => fs.readFileSync(path.join(clientSrcDir, f), 'utf8'))
        .join('\n');
      for (const sym of [
        'ai_capabilities',
        'ai_generate',
        'ai_extract',
        'ai_generate_stream',
        'AiStreamCallback',
        'AiCapabilities',
        'AiGenerateRequest',
        'AiGenerateResponse',
        'AiStreamChunk',
      ]) {
        assert.ok(rsFiles.includes(sym), `missing UniFFI AI symbol ${sym} in clients/homestead-client/src/`);
      }
    } finally {
      if (hub) await hub.stop();
      if (ollama) await ollama.close();
    }
  });

  it('T1-16.8: examples/grocery-list optional AI degrades gracefully when off, auto-categorizes when enabled, passes registry validate, and docs/apps.md documents AI APIs', async () => {
    let hub = null;
    let ollama = null;
    try {
      const groceryDir = path.join(REPO_ROOT, 'examples/grocery-list');
      const manifest = JSON.parse(fs.readFileSync(path.join(groceryDir, 'manifest.json'), 'utf8'));
      assert.ok(manifest.permissions.includes('ai:use'), 'grocery-list must declare ai:use');
      assert.equal(manifest.ai?.required, false, 'grocery-list must mark ai.required === false');

      ollama = await startMockOpenAiServer({ handler: makeProduceClassifyHandler() });
      hub = await startHub();
      const { token: adminToken } = await hub.setup();

      const files = readDirFiles(groceryDir);
      const preview = await hub.previewApp(adminToken, files);
      assert.equal(preview.status, 200, preview.text);
      const warnings = (preview.json.review || []).filter((n) => n.level === 'warning');
      assert.deepEqual(warnings, [], `grocery-list must have 0 Steward warnings: ${JSON.stringify(warnings)}`);

      const inst = await hub.installApp(adminToken, files);
      assert.equal(inst.status, 200, inst.text);

      // 1. With AI off, adding item without aisle succeeds cleanly with zero failed handler runs
      const offItem = await hub.json('/v1/grocery_items', {
        method: 'POST',
        token: adminToken,
        body: { item: 'Sourdough' },
      });
      assert.equal(offItem.status, 200, offItem.text);
      await new Promise((r) => setTimeout(r, 300));
      const runsOff = await hub.json('/v1/apps/grocery-list/runs', { token: adminToken });
      assert.equal(runsOff.status, 200, runsOff.text);
      const failedRuns = (runsOff.data.results || []).filter((r) => r.status === 'failed');
      assert.deepEqual(failedRuns, [], `expected 0 failed runs with AI off: ${JSON.stringify(failedRuns)}`);

      // 2. Enable local AI on fast tier and verify automatic Produce aisle classification
      const cfg = await hub.json('/v1/homestead/ai-settings', {
        method: 'PATCH',
        token: adminToken,
        body: {
          mode: 'local',
          local_provider: { kind: 'ollama', base_url: ollama.url },
          tiers: {
            fast: { provider: 'local', model: 'llama3.2:latest' },
            smart: { provider: 'local', model: 'llama3.2:latest' },
            vision: { provider: 'local', model: 'llava:latest' },
          },
        },
      });
      assert.equal(cfg.status, 200, cfg.text);

      const onItem = await hub.json('/v1/grocery_items', {
        method: 'POST',
        token: adminToken,
        body: { item: 'Organic Kale' },
      });
      assert.equal(onItem.status, 200, onItem.text);

      const categorized = await waitFor(
        async () => {
          const rec = await hub.json(`/v1/grocery_items/${onItem.data.id}`, { token: adminToken });
          if (rec.status === 200 && typeof rec.data?.aisle === 'string' && /produce/i.test(rec.data.aisle)) {
            return rec.data;
          }
          return null;
        },
        { timeoutMs: 8000, label: 'grocery-list AI auto-categorization of Organic Kale' },
      );
      assert.match(categorized.aisle, /produce/i);

      // 3. Registry CLI validation passes (proves examples/grocery-list <-> examples.rs <-> registry/ sync)
      const val = await runCli(['registry', 'validate'], { cwd: REPO_ROOT });
      assert.equal(val.code, 0, `homestead registry validate failed: ${val.stdout}\n${val.stderr}`);

      // 4. docs/apps.md documents AI scopes, QuickJS API, HTTP API, and links to app-ai-service.md
      const appsDoc = fs.readFileSync(path.join(REPO_ROOT, 'docs/apps.md'), 'utf8');
      assert.ok(appsDoc.includes('ai:use'));
      assert.ok(appsDoc.includes('ai:vision'));
      assert.ok(appsDoc.includes('homestead.ai'));
      assert.ok(appsDoc.includes('/v1/ai:generate'));
      assert.ok(appsDoc.includes('app-ai-service.md'));
    } finally {
      if (hub) await hub.stop();
      if (ollama) await ollama.close();
    }
  });
});

// ===========================================================================
// Task 17 — Delightful Setup Wizard Polish (4 tests)
// ===========================================================================
describe('Task 17 — Delightful Setup Wizard Polish', () => {
  it('T1-17.1: Personalization round-trip, restart persistence, and dynamic PWA / invite branding', async () => {
    const tmpDir = makeTempDir('homestead-t17-brand-');
    const dbPath = path.join(tmpDir, 'homestead.db');
    let hub = null;
    try {
      hub = await startHub({ tmpDir, dbPath, keepDir: true });
      const { token: adminToken } = await hub.setup({ homestead_name: 'Maple Home' });

      // Default emblem & accent_color on public GET /v1/homestead
      const initial = await hub.json('/v1/homestead');
      assert.equal(initial.status, 200, initial.text);
      assert.equal(initial.data.emblem, '🏡');
      assert.equal(initial.data.accent_color, '#2f6f4e');

      // Update display_name, emblem, and accent_color via PATCH /v1/homestead
      const patched = await hub.json('/v1/homestead', {
        method: 'PATCH',
        token: adminToken,
        body: {
          display_name: 'Sunny Hollow',
          emblem: '☀️',
          accent_color: '#b85437',
        },
      });
      assert.equal(patched.status, 200, patched.text);
      assert.equal(patched.data.display_name, 'Sunny Hollow');
      assert.equal(patched.data.emblem, '☀️');
      assert.equal(patched.data.accent_color, '#b85437');

      // Dynamic /manifest.webmanifest reflects updated name & theme_color
      const manifestRes = await hub.json('/manifest.webmanifest');
      assert.equal(manifestRes.status, 200, manifestRes.text);
      assert.equal(manifestRes.data.name, 'Sunny Hollow');
      assert.equal(manifestRes.data.theme_color, '#b85437');

      // Dynamic /icon.svg reflects updated accent_color and preserves initial (>S<)
      const iconRes = await hub.request('/icon.svg');
      assert.equal(iconRes.status, 200, iconRes.text);
      assert.match(String(iconRes.headers['content-type'] || ''), /image\/svg\+xml/i);
      assert.ok(iconRes.text.includes('<svg'), iconRes.text);
      assert.ok(iconRes.text.includes('#b85437'), iconRes.text);
      assert.ok(iconRes.text.includes('>S<'), iconRes.text);

      // Invite landing page /i/{id} reflects accent_color, emblem, and display_name
      const memberRes = await hub.json('/v1/people?id=june', {
        method: 'POST',
        token: adminToken,
        body: { display_name: 'June', role: 'member' },
      });
      assert.equal(memberRes.status, 200, memberRes.text);
      const invRes = await hub.json('/v1/invites', {
        method: 'POST',
        token: adminToken,
        body: { person: 'people/june' },
      });
      assert.equal(invRes.status, 200, invRes.text);
      const landingRes = await hub.request(`/i/${invRes.data.id}`);
      assert.equal(landingRes.status, 200, landingRes.text);
      assert.ok(landingRes.text.includes('#b85437'), landingRes.text);
      assert.ok(landingRes.text.includes('☀️'), landingRes.text);
      assert.ok(landingRes.text.includes('Sunny Hollow'), landingRes.text);

      // Restart hub on same DB -> personalization persists
      await hub.stop();
      hub = await startHub({ tmpDir, dbPath, keepDir: true });
      const afterRestart = await hub.json('/v1/homestead');
      assert.equal(afterRestart.status, 200, afterRestart.text);
      assert.equal(afterRestart.data.display_name, 'Sunny Hollow');
      assert.equal(afterRestart.data.emblem, '☀️');
      assert.equal(afterRestart.data.accent_color, '#b85437');
    } finally {
      if (hub) await hub.stop();
      cleanupDir(tmpDir);
    }
  });

  it('T1-17.2: GET /v1/homestead/onboarding-events tracks new sessions and claimed invites in real time', async () => {
    let hub = null;
    try {
      hub = await startHub();
      const { token: adminToken } = await hub.setup({ homestead_name: 'Onboarding Events Home' });

      const before = await hub.json('/v1/homestead/onboarding-events', { token: adminToken });
      assert.equal(before.status, 200, before.text);
      const baseCount = before.data.session_count;
      assert.ok(baseCount >= 1);
      assert.ok(Array.isArray(before.data.recent_sessions));

      const personRes = await hub.json('/v1/people?id=sam', {
        method: 'POST',
        token: adminToken,
        body: { display_name: 'Sam', role: 'member' },
      });
      assert.equal(personRes.status, 200, personRes.text);

      const invRes = await hub.json('/v1/invites', {
        method: 'POST',
        token: adminToken,
        body: { person: 'people/sam' },
      });
      assert.equal(invRes.status, 200, invRes.text);

      const claimRes = await hub.json(`/v1/invites/${invRes.data.id}:claim`, {
        method: 'POST',
        body: { secret: invRes.data.secret, device_name: 'iPhone' },
      });
      assert.equal(claimRes.status, 200, claimRes.text);

      const after = await hub.json('/v1/homestead/onboarding-events', { token: adminToken });
      assert.equal(after.status, 200, after.text);
      assert.equal(after.data.session_count, baseCount + 1);
      assert.ok(
        after.data.recent_sessions.some(
          (s) => s.kind === 'device' && s.principal === 'people/sam' && s.invite === invRes.data.id,
        ),
        `expected claimed device session in ${after.text}`,
      );
      const tracked = after.data.invites.find((i) => i.id === invRes.data.id);
      assert.ok(tracked, `expected invite ${invRes.data.id} in ${after.text}`);
      assert.equal(tracked.claimed_devices, 1);
      assert.equal(tracked.claimed_by, 'people/sam');
      assert.ok(typeof tracked.claim_time === 'string' && tracked.claim_time.length > 0);
    } finally {
      if (hub) await hub.stop();
    }
  });

  it('T1-17.3: App wish queues open build_app entry in agent_tasks', async () => {
    let hub = null;
    try {
      hub = await startHub();
      const { token: adminToken } = await hub.setup({ homestead_name: 'Wishlist Home' });

      const created = await hub.json('/v1/agent-tasks', {
        method: 'POST',
        token: adminToken,
        body: {
          kind: 'build_app',
          title: "Track our dog's meds",
          detail: "Track our dog's meds",
          context: { source: 'wizard' },
        },
      });
      assert.ok([200, 201].includes(created.status), created.text);
      assert.equal(created.data.kind, 'build_app');
      assert.equal(created.data.state, 'open');

      const list = await hub.json('/v1/agent-tasks', { token: adminToken });
      assert.equal(list.status, 200, list.text);
      const tasks = list.data.agent_tasks || list.data.results || [];
      assert.ok(
        tasks.some(
          (t) =>
            t.id === created.data.id &&
            t.kind === 'build_app' &&
            t.state === 'open' &&
            t.title === "Track our dog's meds",
        ),
        `expected app wish in ${list.text}`,
      );
    } finally {
      if (hub) await hub.stop();
    }
  });

  it('T1-17.4: Live console SPA & CSS satisfy theme, reordered wizard, wishlist, celebration polling cleanup, reduced-motion, and copy rules', async () => {
    let hub = null;
    try {
      hub = await startHub();
      await hub.setup({ homestead_name: 'Console Polish Home' });

      const jsRes = await hub.request('/console/app.js');
      assert.equal(jsRes.status, 200);
      const appJs = jsRes.text;

      const cssRes = await hub.request('/console/style.css');
      assert.equal(cssRes.status, 200);
      const styleCss = cssRes.text;

      // Strict copy & zero trust badges
      assert.deepEqual(findHubCopyViolations(appJs), []);
      assert.deepEqual(findTrustBadgeViolations(appJs), []);

      // Theme application, reordered wizard, wishlist, live celebration & cleanup, Appearance settings
      assert.ok(appJs.includes('--accent'), 'app.js must set --accent theme token');
      assert.ok(appJs.includes('accent_color'), 'app.js must read/write accent_color');
      assert.ok(appJs.includes('emblem'), 'app.js must read/write emblem');
      assert.match(appJs, /Make it yours/i);
      assert.match(appJs, /Pick your first apps/i);
      assert.match(appJs, /Safety Net/i);
      assert.match(appJs, /Wish for an app/i);
      assert.ok(appJs.includes('build_app'), 'app.js wishlist must queue build_app task');
      assert.ok(appJs.includes('onboarding-events'), 'app.js Step 3 must poll onboarding-events');
      assert.ok(appJs.includes('clearInterval'), 'app.js must clear polling interval on leave');
      assert.match(appJs, /Your phone is connected!/i);
      assert.match(appJs, /just joined/i);
      assert.match(appJs, /Appearance/);

      // CSS reduced-motion guard
      assert.match(styleCss, /@media\s*\(\s*prefers-reduced-motion:\s*no-preference\s*\)/);
    } finally {
      if (hub) await hub.stop();
    }
  });
});
