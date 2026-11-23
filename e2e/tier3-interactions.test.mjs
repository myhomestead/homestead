// Tier 3: Cross-Feature Pairwise Interaction E2E Tests (26 tests).
// Exercises real multi-feature combinations across Tasks 01–16 using isolated
// homestead-hub instances, real homestead CLI, real sdk/js/homestead.js,
// MCP JSON-RPC 2.0, OAuth 2.1 PKCE, cloud backup/restore, AI service/runtime, and live UDP mDNS.

import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { describe, it } from 'node:test';
import { pathToFileURL } from 'node:url';

import {
  DNS_TYPE,
  REPO_ROOT,
  TINY_PNG_BUFFER,
  buildTarGz,
  cleanupDir,
  collectionResolutions,
  computeBundleSha256,
  makeTempDir,
  probeMdnsService,
  readDirFiles,
  runCli,
  setSqliteSetting,
  sleep,
  startHub,
  startMockAnthropicServer,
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
      id: 'interaction-app',
      display_name: 'Interaction App',
      version: '1.0.0',
      permissions: [],
      collections: [],
      ...overrides,
    },
    null,
    2,
  );
}

const SDK_MODULE_URL = pathToFileURL(path.join(REPO_ROOT, 'sdk/js/homestead.js')).href;

// ===========================================================================
// Suite 1: Bindings, Evolution, SDK & Meshing Interactions (Tests 1–7)
// ===========================================================================
describe('Tier 3 — Bindings, Evolution, SDK & Meshing Interactions', () => {
  // 1. T02 + T03 + T07
  it('T02+T03+T07: App B chores binding receives projected live updates via sdk/js records.watch() and remove on filter exit', async () => {
    const hub = await startHub();
    try {
      const adminToken = (await hub.setup({ homestead_name: 'T3 Sync Watch' })).token;

      // App A declares canonical household `tasks`
      const instA = await hub.installApp(adminToken, {
        'manifest.json': makeManifest({
          id: 'task-hub',
          display_name: 'Task Hub',
          permissions: ['tasks:write'],
          collections: [
            {
              name: 'tasks',
              type_name: 'task',
              fields: [
                { name: 'title', kind: 'string', required: true },
                { name: 'list', kind: 'string', required: false },
                { name: 'done', kind: 'bool', required: false },
              ],
            },
          ],
          pages: { entry: 'index.html' },
        }),
        'index.html': '<!doctype html><html><body>Tasks</body></html>',
      });
      assert.equal(instA.status, 200, instA.text);

      // App B declares `chores` bound onto `tasks` with filter, defaults, and field_map
      const instB = await hub.installApp(
        adminToken,
        {
          'manifest.json': makeManifest({
            id: 'chore-watch',
            display_name: 'Chore Watch',
            permissions: ['chores:write'],
            extensions: ['chore_watch'],
            collections: [
              {
                name: 'chores',
                type_name: 'chore',
                fields: [
                  { name: 'label', kind: 'string', required: true },
                  { name: 'completed', kind: 'bool', required: false },
                  { name: 'points', kind: 'number', required: false },
                ],
              },
            ],
            pages: { entry: 'index.html' },
          }),
          'index.html': '<!doctype html><html><body>Chores</body></html>',
        },
        {
          chores: collectionResolutions.bindExisting({
            target_collection: 'tasks',
            filter: 'list == "Chores"',
            defaults: { list: 'Chores' },
            field_map: {
              label: 'title',
              completed: 'done',
              points: 'ext.chore_watch.points',
            },
          }),
        },
      );
      assert.equal(instB.status, 200, instB.text);

      const appAToken = (await hub.issueAppToken(adminToken, 'task-hub')).token;
      const appBPageToken = (await hub.authorizePage(adminToken, 'chore-watch', '/index.html')).token;

      // Connect real sdk/js/homestead.js as App B
      const { connect } = await import(SDK_MODULE_URL);
      const hsB = await connect(hub.sdkOptions('chore-watch', appBPageToken));

      const curRes = await hub.json('/v1/changes', { token: appBPageToken });
      assert.equal(curRes.status, 200, curRes.text);

      const events = [];
      let unsubscribe = null;
      try {
        unsubscribe = hsB.records.watch(
          'chores',
          (ev) => {
            events.push(ev);
          },
          { since: curRes.data.next_cursor },
        );

        // App B creates a chore -> stored in `tasks` with list: "Chores" and ext spillover
        const created = await hsB.records.create('chores', {
          label: 'Take out compost',
          completed: false,
          points: 15,
        });
        assert.equal(created.label, 'Take out compost');
        assert.equal(created.points, 15);
        assert.ok(created.path.startsWith('chores/'));

        const recId = created.id;

        // App A mutates the underlying task (`done: true`, `title` updated)
        const patch1 = await hub.json(`/v1/tasks/${recId}`, {
          method: 'PATCH',
          token: appAToken,
          body: { done: true, title: 'Take out compost bin' },
        });
        assert.equal(patch1.status, 200, patch1.text);

        // App B's real sdk watch() receives projected upsert
        const upsertEv = await waitFor(
          () =>
            events.find(
              (e) =>
                e.op === 'upsert' &&
                e.path === `chores/${recId}` &&
                e.record?.completed === true &&
                e.record?.label === 'Take out compost bin',
            ),
          { timeoutMs: 8000, label: 'projected chore upsert in sdk watch()' },
        );
        assert.equal(upsertEv.record.points, 15);

        // App A moves the task to list: "Groceries" -> exits App B's binding filter
        const patch2 = await hub.json(`/v1/tasks/${recId}`, {
          method: 'PATCH',
          token: appAToken,
          body: { list: 'Groceries' },
        });
        assert.equal(patch2.status, 200, patch2.text);

        // App B's watch() receives a `remove` event for chores/<id>
        const removeEv = await waitFor(
          () => events.find((e) => e.op === 'remove' && e.path === `chores/${recId}`),
          { timeoutMs: 8000, label: 'chore remove event on filter exit' },
        );
        assert.equal(removeEv.op, 'remove');

        // Direct GET as App B now returns 404 (no existence leak)
        const direct = await hub.json(`/v1/chores/${recId}`, { token: appBPageToken });
        assert.equal(direct.status, 404);
      } finally {
        if (unsubscribe) unsubscribe();
      }
    } finally {
      await hub.stop();
    }
  });

  // 2. T03 + T05
  it('T03+T05: Native OAuth app binds existing collection, evolves v1->v2 additively, and serves concurrent v1/v2 devices with If-Match ETags', async () => {
    const hub = await startHub();
    try {
      const adminToken = (await hub.setup({ homestead_name: 'T3 Mixed Versions' })).token;

      // Pre-existing household collection
      const reg = await hub.json('/v1/types', {
        method: 'POST',
        token: adminToken,
        body: {
          name: 'pantry_items',
          type_name: 'pantry_item',
          fields: [
            { name: 'name', kind: 'string', required: true },
            { name: 'quantity', kind: 'number', required: false },
          ],
        },
      });
      assert.equal(reg.status, 200, reg.text);

      const v1Schema = [
        {
          name: 'stock',
          type_name: 'stock_item',
          fields: [
            { name: 'label', kind: 'string', required: true },
            { name: 'count', kind: 'number', required: false },
          ],
        },
      ];
      const v2Schema = [
        {
          name: 'stock',
          type_name: 'stock_item',
          fields: [
            { name: 'label', kind: 'string', required: true },
            { name: 'count', kind: 'number', required: false },
            { name: 'shelf', kind: 'string', required: false },
          ],
        },
      ];

      // Native OAuth app binds `stock` -> `pantry_items` with field_map
      const native = await hub.oauthFlow({
        clientName: 'PantryPhone',
        redirectUri: 'app.pantryphone:/oauth',
        scope: 'stock:write',
        schemaVersion: 1,
        collections: v1Schema,
        approverToken: adminToken,
        collectionResolutions: {
          stock: collectionResolutions.bindExisting({
            target_collection: 'pantry_items',
            field_map: { label: 'name', count: 'quantity' },
          }),
        },
      });

      // v1 device creates a record
      const c1 = await hub.json('/v1/stock', {
        method: 'POST',
        token: native.accessToken,
        headers: { 'X-Homestead-Schema-Version': '1' },
        body: { label: 'Oats', count: 2 },
      });
      assert.equal(c1.status, 200, c1.text);
      const id = c1.data.id;
      const etag1 = c1.data.etag;
      assert.match(etag1, /^"r\d+"$/);

      // Tier 1 additive :syncSchema v2 adds optional `shelf`
      const sync = await hub.json(`/v1/apps/${native.appId}:syncSchema`, {
        method: 'POST',
        token: native.accessToken,
        body: { schema_version: 2, collections: v2Schema },
      });
      assert.equal(sync.status, 200, sync.text);
      assert.equal(sync.data.status, 'applied');

      // v2 device updates the record with If-Match etag1 and sets `shelf`
      const p2 = await hub.json(`/v1/stock/${id}`, {
        method: 'PATCH',
        token: native.accessToken,
        headers: {
          'X-Homestead-Schema-Version': '2',
          'If-Match': etag1,
        },
        body: { count: 4, shelf: 'Top Left' },
      });
      assert.equal(p2.status, 200, p2.text);
      assert.equal(p2.data.count, 4);
      assert.equal(p2.data.shelf, 'Top Left');
      const etag2 = p2.data.etag;
      assert.notEqual(etag2, etag1);

      // v1 device attempting stale etag1 gets 412 FailedPrecondition
      const stale = await hub.json(`/v1/stock/${id}`, {
        method: 'PATCH',
        token: native.accessToken,
        headers: {
          'X-Homestead-Schema-Version': '1',
          'If-Match': etag1,
        },
        body: { count: 3 },
      });
      assert.equal(stale.status, 412, stale.text);

      // v1 device reads fresh record and writes back with fresh etag2 cleanly
      const readV1 = await hub.json(`/v1/stock/${id}`, {
        token: native.accessToken,
        headers: { 'X-Homestead-Schema-Version': '1' },
      });
      assert.equal(readV1.status, 200, readV1.text);
      assert.equal(readV1.data.label, 'Oats');
      assert.equal(readV1.data.count, 4);
      assert.equal(readV1.data.etag, etag2);

      const writeV1 = await hub.json(`/v1/stock/${id}`, {
        method: 'PATCH',
        token: native.accessToken,
        headers: {
          'X-Homestead-Schema-Version': '1',
          'If-Match': etag2,
        },
        body: { count: 5 },
      });
      assert.equal(writeV1.status, 200, writeV1.text);
      assert.equal(writeV1.data.count, 5);

      // v2 device still sees `shelf` intact alongside updated `count: 5`
      const readV2 = await hub.json(`/v1/stock/${id}`, {
        token: native.accessToken,
        headers: { 'X-Homestead-Schema-Version': '2' },
      });
      assert.equal(readV2.status, 200);
      assert.equal(readV2.data.count, 5);
      assert.equal(readV2.data.shelf, 'Top Left');
    } finally {
      await hub.stop();
    }
  });

  // 3. T05 + T12 + T06
  it('T05+T12+T06: Tier 2 breaking :syncSchema auto-creates Proposal + agent_task; MCP agent claims/completes task and admin approval activates v2', async () => {
    const hub = await startHub();
    try {
      const adminToken = (await hub.setup({ homestead_name: 'T3 Breaking Task' })).token;

      const native = await hub.oauthFlow({
        clientName: 'InventoryApp',
        redirectUri: 'app.inventory:/oauth',
        scope: 'gear:write',
        schemaVersion: 1,
        collections: [
          {
            name: 'gear',
            type_name: 'gear_item',
            fields: [
              { name: 'name', kind: 'string', required: true },
              { name: 'weight_grams', kind: 'number', required: false },
            ],
          },
        ],
        approverToken: adminToken,
      });

      const agent = await hub.oauthFlow({
        clientName: 'BuildAgent',
        redirectUri: 'http://127.0.0.1:44103/cb',
        scope: 'build',
        approverToken: adminToken,
      });

      // Submit Tier 2 breaking schema change (kind number -> string)
      const syncRes = await hub.json(`/v1/apps/${native.appId}:syncSchema`, {
        method: 'POST',
        token: native.accessToken,
        body: {
          schema_version: 2,
          collections: [
            {
              name: 'gear',
              type_name: 'gear_item',
              fields: [
                { name: 'name', kind: 'string', required: true },
                { name: 'weight_grams', kind: 'string', required: false },
              ],
            },
          ],
        },
      });
      assert.equal(syncRes.status, 200, syncRes.text);
      assert.equal(syncRes.data.status, 'pending_approval');
      const proposalPath = syncRes.data.proposal;
      assert.match(proposalPath, /^proposals\/pr/);

      // MCP agent lists agent tasks and finds auto-created schema_migration task
      const listed = await hub.mcpCallTool(agent.accessToken, 'list_agent_tasks', {}, 1);
      assert.equal(listed.ok, true, listed.rawText);
      const tasks = Array.isArray(listed.parsed)
        ? listed.parsed
        : listed.parsed.results || listed.parsed.tasks || [];
      const migTask = tasks.find((t) => t.kind === 'schema_migration' && t.state === 'open');
      assert.ok(migTask, `expected open schema_migration task in ${listed.rawText}`);

      // MCP agent claims task
      const claimed = await hub.mcpCallTool(
        agent.accessToken,
        'claim_agent_task',
        { id: migTask.id },
        2,
      );
      assert.equal(claimed.ok, true, claimed.rawText);
      assert.equal(claimed.parsed.state, 'claimed');

      // MCP agent completes task linking the proposal
      const completed = await hub.mcpCallTool(
        agent.accessToken,
        'complete_agent_task',
        { id: migTask.id, proposal: proposalPath },
        3,
      );
      assert.equal(completed.ok, true, completed.rawText);
      assert.equal(completed.parsed.state, 'done');
      assert.equal(completed.parsed.proposal, proposalPath);

      // Admin approves the schema_migration Proposal -> v2 becomes active
      const approve = await hub.json(`/v1/${proposalPath}:approve`, {
        method: 'POST',
        token: adminToken,
        body: {},
      });
      assert.equal(approve.status, 200, approve.text);
      assert.equal(approve.data.state, 'applied');

      // Writing v2 string `weight_grams` now succeeds
      const rec = await hub.json('/v1/gear', {
        method: 'POST',
        token: native.accessToken,
        headers: { 'X-Homestead-Schema-Version': '2' },
        body: { name: 'Tent', weight_grams: '1.8kg' },
      });
      assert.equal(rec.status, 200, rec.text);
      assert.equal(rec.data.weight_grams, '1.8kg');
    } finally {
      await hub.stop();
    }
  });

  // 4. T06 + T02 + T03
  it('T06+T02+T03: MCP agent lists schemas, suggests bindings, proposes upsert_binding; after admin approval App B reads App A records projected', async () => {
    const hub = await startHub();
    try {
      const adminToken = (await hub.setup({ homestead_name: 'T3 MCP Mesh' })).token;

      // App A installs `pantry_stocks` and populates records
      const instA = await hub.installApp(adminToken, {
        'manifest.json': makeManifest({
          id: 'kitchen-a',
          display_name: 'Kitchen A',
          permissions: ['pantry_stocks:write'],
          collections: [
            {
              name: 'pantry_stocks',
              type_name: 'pantry_stock',
              fields: [
                { name: 'item_name', kind: 'string', required: true },
                { name: 'in_stock', kind: 'bool', required: false },
              ],
            },
          ],
        }),
      });
      assert.equal(instA.status, 200, instA.text);

      const tokA = (await hub.issueAppToken(adminToken, 'kitchen-a')).token;
      const r1 = await hub.json('/v1/pantry_stocks', {
        method: 'POST',
        token: tokA,
        body: { item_name: 'Olive Oil', in_stock: true },
      });
      assert.equal(r1.status, 200, r1.text);

      // App B installs its own separate overlapping collection `larder`
      const instB = await hub.installApp(
        adminToken,
        {
          'manifest.json': makeManifest({
            id: 'kitchen-b',
            display_name: 'Kitchen B',
            permissions: ['larder:write'],
            collections: [
              {
                name: 'larder',
                type_name: 'larder_item',
                fields: [
                  { name: 'title', kind: 'string', required: true },
                  { name: 'available', kind: 'bool', required: false },
                ],
              },
            ],
          }),
        },
        { larder: collectionResolutions.createSeparate('kitchen_b_larder') },
      );
      assert.equal(instB.status, 200, instB.text);
      const tokB = (await hub.issueAppToken(adminToken, 'kitchen-b')).token;

      // Before meshing, App B sees 0 records
      const beforeList = await hub.json('/v1/larder', { token: tokB });
      assert.equal(beforeList.status, 200);
      assert.equal(beforeList.data.results.length, 0);

      // Connect MCP build agent
      const agent = await hub.oauthFlow({
        clientName: 'MeshAgent',
        redirectUri: 'http://127.0.0.1:44104/cb',
        scope: 'build',
        approverToken: adminToken,
      });

      const schemas = await hub.mcpCallTool(agent.accessToken, 'list_schemas', {}, 1);
      assert.equal(schemas.ok, true, schemas.rawText);
      assert.ok(schemas.parsed.collections.some((c) => c.name === 'pantry_stocks'));

      const sug = await hub.mcpCallTool(
        agent.accessToken,
        'suggest_bindings',
        { app_id: 'kitchen-b' },
        2,
      );
      assert.equal(sug.ok, true, sug.rawText);

      const prop = await hub.mcpCallTool(
        agent.accessToken,
        'propose_binding',
        {
          title: 'Mesh Kitchen B larder to pantry_stocks',
          summary: 'Map title -> item_name and available -> in_stock',
          app_id: 'kitchen-b',
          app_collection: 'larder',
          schema_version: 1,
          target_collection: 'pantry_stocks',
          field_map: { title: 'item_name', available: 'in_stock' },
        },
        3,
      );
      assert.equal(prop.ok, true, prop.rawText);
      const proposalPath = prop.parsed.path || prop.parsed.proposal?.path;
      assert.match(proposalPath, /^proposals\/pr/);

      // Inspect proposal preview before approving
      const inspectProp = await hub.json(`/v1/${proposalPath}`, { token: adminToken });
      assert.equal(inspectProp.status, 200);
      assert.equal(inspectProp.data.kind, 'upsert_binding');
      assert.ok(inspectProp.data.preview, 'upsert_binding proposal must include projection preview');

      // Admin approves proposal
      const approved = await hub.json(`/v1/${proposalPath}:approve`, {
        method: 'POST',
        token: adminToken,
        body: {},
      });
      assert.equal(approved.status, 200, approved.text);
      assert.equal(approved.data.state, 'applied');

      // App B immediately sees App A's existing record projected into `larder` fields!
      const afterList = await hub.json('/v1/larder', { token: tokB });
      assert.equal(afterList.status, 200, afterList.text);
      assert.equal(afterList.data.results.length, 1);
      assert.equal(afterList.data.results[0].title, 'Olive Oil');
      assert.equal(afterList.data.results[0].available, true);
    } finally {
      await hub.stop();
    }
  });

  // 5. T06 + T03 + T10
  it('T06+T03+T10: Reactive Bridge creates linked grocery_items from meal_plans; :undoChanges dry_run and execute soft-delete bridge records under admin actor', async () => {
    const hub = await startHub();
    try {
      const adminToken = (await hub.setup({ homestead_name: 'T3 Bridge Undo' })).token;

      const install = await hub.installApp(adminToken, {
        'manifest.json': makeManifest({
          id: 'meal-to-grocery',
          display_name: 'Meal to Grocery Bridge',
          permissions: ['meal_plans:read', 'grocery_items:write'],
          collections: [
            {
              name: 'meal_plans',
              type_name: 'meal_plan',
              fields: [
                { name: 'meal', kind: 'string', required: true },
                { name: 'needed', kind: 'string', required: true },
              ],
            },
            {
              name: 'grocery_items',
              type_name: 'grocery_item',
              fields: [
                { name: 'item', kind: 'string', required: true },
                { name: 'source_actor', kind: 'string', required: false },
              ],
            },
          ],
          handlers: [
            {
              id: 'bridge-meal',
              file: 'handlers/bridge.js',
              triggers: [{ collection: 'meal_plans', on: ['create'] }],
            },
          ],
        }),
        'handlers/bridge.js': `
function run(event) {
  const existing = homestead.links.list(event.path, { relation: 'requires_item' });
  if (existing.length > 0) return;
  const g = homestead.records.create('grocery_items', {
    item: event.record.needed,
    source_actor: event.actor || ''
  });
  homestead.links.create(event.path, 'requires_item', g.path);
}
`,
      });
      assert.equal(install.status, 200, install.text);

      // Admin adds a meal plan -> triggers bridge
      const meal = await hub.json('/v1/meal_plans', {
        method: 'POST',
        token: adminToken,
        body: { meal: 'Taco Night', needed: 'Corn Tortillas' },
      });
      assert.equal(meal.status, 200, meal.text);

      const bridgeItem = await waitFor(
        async () => {
          const list = await hub.json('/v1/grocery_items', { token: adminToken });
          return list.data?.results?.find((r) => r.item === 'Corn Tortillas') || null;
        },
        { label: 'bridge-created grocery item' },
      );
      assert.equal(bridgeItem.source_actor, 'people/alex');

      // Capture /v1/changes cursor right before undo
      const curBefore = await hub.json('/v1/changes', { token: adminToken });
      assert.equal(curBefore.status, 200);
      const since = curBefore.data.next_cursor;

      // Dry-run undoChanges reports 1 deleted without mutating records
      const dry = await hub.json('/v1/apps/meal-to-grocery:undoChanges', {
        method: 'POST',
        token: adminToken,
        body: { dry_run: true },
      });
      assert.equal(dry.status, 200, dry.text);
      assert.equal(dry.data.deleted, 1);

      const stillPresent = await hub.json(`/v1/grocery_items/${bridgeItem.id}`, { token: adminToken });
      assert.equal(stillPresent.status, 200);

      // Execute undoChanges -> soft-deletes bridge-created record
      const exec = await hub.json('/v1/apps/meal-to-grocery:undoChanges', {
        method: 'POST',
        token: adminToken,
        body: { dry_run: false },
      });
      assert.equal(exec.status, 200, exec.text);
      assert.equal(exec.data.deleted, 1);

      // Active list is now empty; revisions & changes reflect admin actor
      const afterList = await hub.json('/v1/grocery_items', { token: adminToken });
      assert.equal(afterList.data.results.length, 0);

      const revs = await hub.json(`/v1/grocery_items/${bridgeItem.id}/revisions`, {
        token: adminToken,
      });
      assert.equal(revs.status, 200, revs.text);
      assert.equal(revs.data.results[0].op, 'delete');
      assert.equal(revs.data.results[0].actor, 'people/alex');

      const feed = await hub.json(`/v1/changes?since=${since}`, { token: adminToken });
      assert.equal(feed.status, 200);
      assert.ok(
        feed.data.results.some((c) => c.op === 'remove' && c.path === bridgeItem.path),
        `expected undo remove in /v1/changes: ${feed.text}`,
      );
    } finally {
      await hub.stop();
    }
  });

  // 6. T01 + T06
  it('T01+T06: Dynamic suppliers & invoices with Reference field -> runSteward proposes merge + repoint -> approving repoints invoice', async () => {
    const hub = await startHub();
    try {
      const adminToken = (await hub.setup({ homestead_name: 'T3 Steward Repoint' })).token;

      const sType = await hub.json('/v1/types', {
        method: 'POST',
        token: adminToken,
        body: {
          name: 'suppliers',
          type_name: 'supplier',
          fields: [
            { name: 'name', kind: 'string', required: true },
            { name: 'balance', kind: 'money', required: false },
          ],
        },
      });
      assert.equal(sType.status, 200, sType.text);

      const iType = await hub.json('/v1/types', {
        method: 'POST',
        token: adminToken,
        body: {
          name: 'invoices',
          type_name: 'invoice',
          fields: [
            { name: 'code', kind: 'string', required: true },
            { name: 'supplier', kind: 'reference', collection: 'suppliers', required: true },
          ],
        },
      });
      assert.equal(iType.status, 200, iType.text);

      // Create duplicate suppliers and invoices pointing to each
      const sup1 = await hub.json('/v1/suppliers', {
        method: 'POST',
        token: adminToken,
        body: { name: 'Green Valley Farm', balance: { amount: 85.0, currency_code: 'USD' } },
      });
      const sup2 = await hub.json('/v1/suppliers', {
        method: 'POST',
        token: adminToken,
        body: { name: 'Green Valley Farm', balance: { amount: 85.0, currency_code: 'USD' } },
      });
      assert.equal(sup1.status, 200);
      assert.equal(sup2.status, 200);

      const inv1 = await hub.json('/v1/invoices', {
        method: 'POST',
        token: adminToken,
        body: { code: 'INV-101', supplier: sup1.data.path },
      });
      const inv2 = await hub.json('/v1/invoices', {
        method: 'POST',
        token: adminToken,
        body: { code: 'INV-102', supplier: sup2.data.path },
      });
      assert.equal(inv1.status, 200);
      assert.equal(inv2.status, 200);

      const steward = await hub.json('/v1/homestead:runSteward', {
        method: 'POST',
        token: adminToken,
        body: {},
      });
      assert.equal(steward.status, 200, steward.text);
      assert.ok(steward.data.duplicates_found >= 1, steward.text);
      assert.ok(steward.data.proposed.length >= 1, steward.text);

      // Approve Steward proposal
      const approve = await hub.json(`/v1/${steward.data.proposed[0]}:approve`, {
        method: 'POST',
        token: adminToken,
        body: {},
      });
      assert.equal(approve.status, 200, approve.text);
      assert.equal(approve.data.state, 'applied');

      // Only 1 supplier survives and BOTH invoices now point to that exact surviving supplier
      const supsAfter = await hub.json('/v1/suppliers', { token: adminToken });
      assert.equal(supsAfter.data.results.length, 1);
      const survivorPath = supsAfter.data.results[0].path;

      const inv1After = await hub.json(`/v1/${inv1.data.path}`, { token: adminToken });
      const inv2After = await hub.json(`/v1/${inv2.data.path}`, { token: adminToken });
      assert.equal(inv1After.data.supplier, survivorPath);
      assert.equal(inv2After.data.supplier, survivorPath);
    } finally {
      await hub.stop();
    }
  });

  // 7. T02 + T07
  it('T02+T07: Installing and additively upgrading an app dynamically updates both /_homestead/sdk.d.ts and /v1/types:typescript', async () => {
    const hub = await startHub();
    try {
      const adminToken = (await hub.setup({ homestead_name: 'T3 Dynamic DTS' })).token;

      const v1 = await hub.installApp(adminToken, {
        'manifest.json': makeManifest({
          id: 'garden-log',
          display_name: 'Garden Log',
          version: '1.0.0',
          schema_version: 1,
          permissions: ['plantings:write'],
          collections: [
            {
              name: 'plantings',
              type_name: 'planting',
              fields: [{ name: 'crop', kind: 'string', required: true }],
            },
          ],
          pages: { entry: 'index.html' },
        }),
        'index.html': '<!doctype html><html><body>Garden v1</body></html>',
      });
      assert.equal(v1.status, 200, v1.text);

      const dts1 = await hub.appRequest('garden-log', '/_homestead/sdk.d.ts');
      assert.equal(dts1.status, 200, dts1.text);
      assert.ok(dts1.text.includes('interface Planting'), dts1.text);
      assert.ok(dts1.text.includes('crop: string'), dts1.text);
      assert.equal(dts1.text.includes('harvest_weight'), false);

      const hubTs1 = await hub.request('/v1/types:typescript', { token: adminToken });
      assert.equal(hubTs1.status, 200, hubTs1.text);
      assert.ok(hubTs1.text.includes('interface Planting'), hubTs1.text);
      assert.equal(hubTs1.text.includes('interface Harvest'), false);

      // Upgrade app with additive field on `plantings` + brand-new collection `harvests`
      const v2 = await hub.installApp(adminToken, {
        'manifest.json': makeManifest({
          id: 'garden-log',
          display_name: 'Garden Log',
          version: '1.1.0',
          schema_version: 2,
          permissions: ['plantings:write', 'harvests:write'],
          collections: [
            {
              name: 'plantings',
              type_name: 'planting',
              fields: [
                { name: 'crop', kind: 'string', required: true },
                { name: 'harvest_weight', kind: 'number', required: false },
              ],
            },
            {
              name: 'harvests',
              type_name: 'harvest',
              fields: [{ name: 'notes', kind: 'string', required: true }],
            },
          ],
          pages: { entry: 'index.html' },
        }),
        'index.html': '<!doctype html><html><body>Garden v2</body></html>',
      });
      assert.equal(v2.status, 200, v2.text);

      const dts2 = await hub.appRequest('garden-log', '/_homestead/sdk.d.ts');
      assert.equal(dts2.status, 200, dts2.text);
      assert.ok(dts2.text.includes('harvest_weight'), `sdk.d.ts missing new field:\n${dts2.text}`);
      assert.ok(dts2.text.includes('interface Harvest'), `sdk.d.ts missing Harvest:\n${dts2.text}`);

      const hubTs2 = await hub.request('/v1/types:typescript', { token: adminToken });
      assert.equal(hubTs2.status, 200, hubTs2.text);
      assert.ok(hubTs2.text.includes('harvest_weight'), hubTs2.text);
      assert.ok(hubTs2.text.includes('interface Harvest'), hubTs2.text);
    } finally {
      await hub.stop();
    }
  });
});

// ===========================================================================
// Suite 2: Native OAuth, Examples, Surfaces & Registry Interactions (Tests 8–14)
// ===========================================================================
describe('Tier 3 — Native OAuth, Examples, Surfaces & Registry Interactions', () => {
  // 8. T04 + T08
  it('T04+T08: Member native OAuth PKCE starts pending; admin BindExisting approval unlocks blobs, app_state, and /v1/changes', async () => {
    const hub = await startHub();
    try {
      const adminToken = (await hub.setup({ homestead_name: 'T3 Native Pending' })).token;
      const maya = await hub.createPersonAndClaim(adminToken, {
        id: 'maya',
        display_name: 'Maya',
        role: 'member',
      });

      // Household already has `pantry_notes`
      const reg = await hub.json('/v1/types', {
        method: 'POST',
        token: adminToken,
        body: {
          name: 'pantry_notes',
          type_name: 'pantry_note',
          fields: [{ name: 'body', kind: 'string', required: true }],
        },
      });
      assert.equal(reg.status, 200, reg.text);

      // Member initiates native OAuth PKCE with schema (stop before admin approval)
      const flow = await hub.oauthFlow({
        clientName: 'PocketMemo',
        redirectUri: 'app.pocketmemo:/oauth',
        scope: 'memos:write blobs:write',
        schemaVersion: 1,
        collections: [
          {
            name: 'memos',
            type_name: 'memo',
            fields: [{ name: 'text', kind: 'string', required: true }],
          },
        ],
        approverToken: maya.token,
        stopBeforeAdminApprove: true,
      });

      // App sees household_approval.state === "pending"
      const cur = await hub.json('/v1/sessions/current', { token: flow.accessToken });
      assert.equal(cur.status, 200, cur.text);
      assert.equal(cur.data.household_approval?.state, 'pending');

      // Admin inspects /v1/app-approvals and approves with BindExisting
      const list = await hub.json('/v1/app-approvals', { token: adminToken });
      const pending = list.data.results.find(
        (a) => a.client_id === flow.clientId && a.state === 'pending',
      );
      assert.ok(pending, `expected pending approval in ${list.text}`);

      const approve = await hub.json(`/v1/app-approvals/${pending.app_key}:approve`, {
        method: 'POST',
        token: adminToken,
        body: {
          collection_resolutions: {
            memos: collectionResolutions.bindExisting({
              target_collection: 'pantry_notes',
              field_map: { text: 'body' },
            }),
          },
        },
      });
      assert.equal(approve.status, 200, approve.text);
      assert.equal(approve.data.state, 'approved');

      // Immediately after approval: upload blob, write app_state, create bound record & sync /v1/changes
      const blobUp = await hub.json('/v1/blobs', {
        method: 'POST',
        token: flow.accessToken,
        headers: { 'Content-Type': 'text/plain' },
        rawBody: Buffer.from('native-photo-bytes'),
      });
      assert.equal(blobUp.status, 200, blobUp.text);
      assert.ok(blobUp.data.path.startsWith('blobs/'));

      const statePatch = await hub.json(`/v1/apps/${flow.appId}/state`, {
        method: 'PATCH',
        token: flow.accessToken,
        body: { values: { last_blob: blobUp.data.path, theme: 'warm' } },
      });
      assert.equal(statePatch.status, 200, statePatch.text);
      assert.equal(statePatch.data.values.theme, 'warm');

      const cursorRes = await hub.json('/v1/changes', { token: flow.accessToken });
      assert.equal(cursorRes.status, 200, cursorRes.text);
      const since = cursorRes.data.next_cursor;

      const created = await hub.json('/v1/memos', {
        method: 'POST',
        token: flow.accessToken,
        body: { text: 'Buy cardamom' },
      });
      assert.equal(created.status, 200, created.text);
      assert.equal(created.data.text, 'Buy cardamom');

      // Verify underlying household record in `pantry_notes`
      const underlying = await hub.json(`/v1/pantry_notes/${created.data.id}`, {
        token: adminToken,
      });
      assert.equal(underlying.status, 200, underlying.text);
      assert.equal(underlying.data.body, 'Buy cardamom');

      // Sync /v1/changes as native app returns projected `memos/<id>`
      const delta = await hub.json(`/v1/changes?since=${since}`, { token: flow.accessToken });
      assert.equal(delta.status, 200, delta.text);
      const hit = delta.data.results.find((c) => c.path === `memos/${created.data.id}`);
      assert.ok(hit, `expected memos/${created.data.id} in ${delta.text}`);
      assert.equal(hit.record.text, 'Buy cardamom');
    } finally {
      await hub.stop();
    }
  });

  // 9. T07 + T09
  it('T07+T09: Installed examples/grocery-list drives full CRUD via real sdk/js/homestead.js and serves /_homestead/ui.css', async () => {
    const hub = await startHub();
    try {
      const adminToken = (await hub.setup({ homestead_name: 'T3 Grocery SDK' })).token;

      const inst = await hub.json('/v1/apps:installExample', {
        method: 'POST',
        token: adminToken,
        body: { id: 'grocery-list' },
      });
      assert.equal(inst.status, 200, inst.text);

      // Fetch /_homestead/ui.css on grocery-list app origin
      const css = await hub.appRequest('grocery-list', '/_homestead/ui.css');
      assert.equal(css.status, 200, css.text);
      assert.ok(String(css.headers['content-type']).includes('text/css'));
      assert.ok(css.text.includes('.hs-page'));

      // Authorize page token and connect via real sdk/js/homestead.js
      const pageToken = (await hub.authorizePage(adminToken, 'grocery-list', '/index.html')).token;
      const { connect } = await import(SDK_MODULE_URL);
      const hs = await connect(hub.sdkOptions('grocery-list', pageToken));

      const g1 = await hs.records.create('grocery_items', {
        item: 'Sourdough Loaf',
        aisle: 'Bakery',
        quantity: '1',
        checked: false,
      });
      const g2 = await hs.records.create('grocery_items', {
        item: 'Honeycrisp Apples',
        aisle: 'Produce',
        quantity: '6',
        checked: false,
      });
      assert.equal(g1.item, 'Sourdough Loaf');
      assert.equal(g2.item, 'Honeycrisp Apples');

      const all = await hs.records.listAll('grocery_items', { maxPageSize: 1 });
      assert.ok(all.some((r) => r.id === g1.id));
      assert.ok(all.some((r) => r.id === g2.id));

      const updated = await hs.records.update(g1.path, { checked: true }, { etag: g1.etag });
      assert.equal(updated.checked, true);

      await hs.records.delete(g2.path);
      const afterDel = await hs.records.listAll('grocery_items');
      assert.equal(afterDel.some((r) => r.id === g2.id), false);

      const restored = await hs.records.undelete(g2.path);
      assert.equal(restored.id, g2.id);
      assert.equal(restored.item, 'Honeycrisp Apples');
    } finally {
      await hub.stop();
    }
  });

  // 10. T07 + T06
  it('T07+T06: App page publishes surface and notifies recipient; owner reads /v1/shares/{id} and recipient reads /v1/notifications', async () => {
    const hub = await startHub();
    try {
      const adminToken = (await hub.setup({ homestead_name: 'T3 Surfaces Notify' })).token;
      const maya = await hub.createPersonAndClaim(adminToken, {
        id: 'maya',
        display_name: 'Maya',
        role: 'member',
      });

      const inst = await hub.installApp(adminToken, {
        'manifest.json': makeManifest({
          id: 'family-bulletin',
          display_name: 'Family Bulletin',
          permissions: ['notifications:write', 'people:read'],
          pages: { entry: 'index.html' },
          surfaces: [{ id: 'announcement', display_name: 'Family Update', page: 'surface.html' }],
        }),
        'index.html': '<!doctype html><html><body>Bulletin</body></html>',
        'surface.html': '<!doctype html><html><body>Announcement Surface</body></html>',
      });
      assert.equal(inst.status, 200, inst.text);

      const pageToken = (await hub.authorizePage(adminToken, 'family-bulletin', '/index.html')).token;

      // Publish surface from page token
      const pub = await hub.json('/v1/apps/family-bulletin:publishSurface', {
        method: 'POST',
        token: pageToken,
        body: {
          surface: 'announcement',
          people: ['people/maya'],
          data: { headline: 'Soccer game moved to 4pm' },
        },
      });
      assert.equal(pub.status, 200, pub.text);
      assert.ok(pub.data.path.startsWith('shares/'));

      // Notify Maya referencing the published share
      const sent = await hub.json('/v1/apps/family-bulletin:notify', {
        method: 'POST',
        token: pageToken,
        body: {
          people: ['people/maya'],
          message: 'New family update posted',
          share: pub.data.path,
        },
      });
      assert.equal(sent.status, 200, sent.text);
      assert.equal(sent.data.length, 1);

      // Owner app & admin read GET /v1/shares/{id}
      const shareAsApp = await hub.json(`/v1/${pub.data.path}`, { token: pageToken });
      assert.equal(shareAsApp.status, 200, shareAsApp.text);
      assert.equal(shareAsApp.data.data.headline, 'Soccer game moved to 4pm');

      const shareAsAdmin = await hub.json(`/v1/${pub.data.path}`, { token: adminToken });
      assert.equal(shareAsAdmin.status, 200, shareAsAdmin.text);
      assert.equal(shareAsAdmin.data.id, pub.data.id);

      // Recipient Maya reads GET /v1/notifications
      const mayaNotifs = await hub.json('/v1/notifications', { token: maya.token });
      assert.equal(mayaNotifs.status, 200, mayaNotifs.text);
      assert.ok(
        mayaNotifs.data.results.some(
          (n) => n.person === 'people/maya' && n.message === 'New family update posted',
        ),
        `expected notification for Maya in ${mayaNotifs.text}`,
      );
    } finally {
      await hub.stop();
    }
  });

  // 11. T11 + T02 + T04
  it('T11+T02+T04: Registry install of grocery-list -> second overlapping app triggers overlap_suggestions -> Share binds both live', async () => {
    const hub = await startHub();
    try {
      const adminToken = (await hub.setup({ homestead_name: 'T3 Reg Overlap' })).token;

      // Install grocery-list from Hub Registry API
      const regInst = await hub.json('/v1/registry/grocery-list:install', {
        method: 'POST',
        token: adminToken,
        body: {},
      });
      assert.equal(regInst.status, 200, regInst.text);

      // Seed a grocery item as grocery-list
      const glToken = (await hub.issueAppToken(adminToken, 'grocery-list')).token;
      const seeded = await hub.json('/v1/grocery_items', {
        method: 'POST',
        token: glToken,
        body: { item: 'Almond Milk', aisle: 'Dairy', checked: false },
      });
      assert.equal(seeded.status, 200, seeded.text);

      // Second overlapping native app declares `shopping_items`
      const overlapSchema = [
        {
          name: 'shopping_items',
          type_name: 'shopping_item',
          description: 'Groceries to pick up at the store',
          fields: [
            { name: 'item', kind: 'string', required: true },
            { name: 'aisle', kind: 'string', required: false },
            { name: 'checked', kind: 'bool', required: false },
          ],
        },
      ];

      // Bundled previewInstall also flags overlap with grocery_items
      const preview = await hub.previewApp(adminToken, {
        'manifest.json': makeManifest({
          id: 'market-helper',
          display_name: 'Market Helper',
          permissions: ['shopping_items:write'],
          collections: overlapSchema,
        }),
      });
      assert.equal(preview.status, 200, preview.text);
      const previewOverlaps = preview.json.overlap_suggestions || [];
      const previewMatch = previewOverlaps.find(
        (s) => s.app_collection === 'shopping_items' && s.target_collection === 'grocery_items',
      );
      const reviewMentionsOverlap = (preview.json.review || []).some((n) =>
        /grocery_items/i.test(String(n.message || '')),
      );
      assert.ok(
        previewMatch || reviewMentionsOverlap,
        `expected previewInstall to flag overlap with grocery_items, got: ${preview.text}`,
      );
      if (previewMatch) {
        assert.ok(
          previewMatch.field_map && typeof previewMatch.field_map === 'object',
          `expected field_map on preview overlap suggestion: ${JSON.stringify(previewMatch)}`,
        );
      }

      // Native OAuth handshake surfaces overlap_suggestions against grocery_items
      const maya = await hub.createPersonAndClaim(adminToken, {
        id: 'maya',
        display_name: 'Maya',
        role: 'member',
      });
      const flow = await hub.oauthFlow({
        clientName: 'ShopMate',
        redirectUri: 'app.shopmate:/oauth',
        scope: 'shopping_items:write',
        schemaVersion: 1,
        collections: overlapSchema,
        approverToken: maya.token,
        stopBeforeAdminApprove: true,
      });

      const approvals = await hub.json('/v1/app-approvals', { token: adminToken });
      const pending = approvals.data.results.find((a) => a.client_id === flow.clientId);
      assert.ok(pending, approvals.text);
      const suggestions = pending.overlap_suggestions || [];
      const match = suggestions.find((s) => s.target_collection === 'grocery_items');
      assert.ok(
        match,
        `expected overlap suggestion targeting grocery_items, got ${JSON.stringify(suggestions)}`,
      );

      // Admin resolves Share -> both apps share live grocery_items
      const approved = await hub.json(`/v1/app-approvals/${pending.app_key}:approve`, {
        method: 'POST',
        token: adminToken,
        body: {
          collection_resolutions: {
            shopping_items: collectionResolutions.bindExisting({
              target_collection: 'grocery_items',
              field_map: match.field_map || {},
            }),
          },
        },
      });
      assert.equal(approved.status, 200, approved.text);

      // ShopMate reads Almond Milk and writes Eggs; grocery-list sees Eggs
      const listFromNative = await hub.json('/v1/shopping_items', { token: flow.accessToken });
      assert.equal(listFromNative.status, 200, listFromNative.text);
      assert.ok(listFromNative.data.results.some((r) => r.item === 'Almond Milk'));

      const addFromNative = await hub.json('/v1/shopping_items', {
        method: 'POST',
        token: flow.accessToken,
        body: { item: 'Pasture Eggs', aisle: 'Dairy', checked: false },
      });
      assert.equal(addFromNative.status, 200, addFromNative.text);

      const listFromGl = await hub.json('/v1/grocery_items', { token: glToken });
      assert.ok(listFromGl.data.results.some((r) => r.item === 'Pasture Eggs'));
    } finally {
      await hub.stop();
    }
  });

  // 12. T11 + T13
  it('T11+T13: Registry install receipt-tagger -> auto-tag receipt -> Dropbox cloud backup & verifyBackup -> restore into fresh hub preserves everything', async () => {
    let fakeHome = null;
    let hub1 = null;
    let hub2 = null;
    try {
      fakeHome = makeTempDir('homestead-t3-dropbox-');
      fs.mkdirSync(path.join(fakeHome, 'Dropbox'), { recursive: true });
      hub1 = await startHub({ homeDir: fakeHome });
      const adminToken = (await hub1.setup({ homestead_name: 'T3 Restore Family' })).token;

      // Install receipt-tagger from registry
      const regInst = await hub1.json('/v1/registry/receipt-tagger:install', {
        method: 'POST',
        token: adminToken,
        body: {},
      });
      assert.equal(regInst.status, 200, regInst.text);

      // Create Costco receipt -> trigger tags ext.receipt_tagger.category === "groceries"
      const rec = await hub1.json('/v1/receipts', {
        method: 'POST',
        token: adminToken,
        body: {
          merchant: 'Costco',
          purchase_time: '2026-11-22T15:00:00Z',
          total: { amount: 142.5, currency_code: 'USD' },
        },
      });
      assert.equal(rec.status, 200, rec.text);

      const tagged = await waitFor(
        async () => {
          const g = await hub1.json(`/v1/receipts/${rec.data.id}`, { token: adminToken });
          return g.data?.ext?.receipt_tagger?.category === 'groceries' ? g.data : null;
        },
        { label: 'receipt-tagger tag trigger' },
      );
      assert.equal(tagged.ext.receipt_tagger.category, 'groceries');

      // Configure mocked Dropbox backup folder & create recovery key
      const backupDir = path.join(fakeHome, 'Dropbox', 'Homestead Backups');
      const setRes = await hub1.json('/v1/homestead/backup-settings', {
        method: 'PATCH',
        token: adminToken,
        body: { folder: backupDir, enabled: true, keep: 7 },
      });
      assert.equal(setRes.status, 200, setRes.text);
      assert.equal(fs.existsSync(backupDir), true);

      const rk = await hub1.json('/v1/homestead:createRecoveryKey', {
        method: 'POST',
        token: adminToken,
        body: {},
      });
      assert.equal(rk.status, 200, rk.text);
      const recoveryKey = rk.data.recovery_key;

      // Create & verify backup with recovery key
      const bk = await hub1.json('/v1/homestead:backup', {
        method: 'POST',
        token: adminToken,
        body: {},
      });
      assert.equal(bk.status, 200, bk.text);

      const verify = await hub1.json('/v1/homestead:verifyBackup', {
        method: 'POST',
        token: adminToken,
        body: { recovery_key: recoveryKey },
      });
      assert.equal(verify.status, 200, verify.text);
      assert.equal(verify.data.ok, true);
      assert.equal(verify.data.decrypted_ok, true);

      // Download encrypted backup bytes
      const dl = await hub1.request(`/v1/backups/${encodeURIComponent(bk.data.name)}:download`, {
        token: adminToken,
      });
      assert.equal(dl.status, 200);
      assert.equal(dl.body.subarray(0, 6).toString('ascii'), 'HSBK1\n');

      // Restore into a brand-new fresh hub2 via POST /v1/homestead:restore
      hub2 = await startHub();
      const restore = await hub2.request('/v1/homestead:restore', {
        method: 'POST',
        headers: {
          'X-Setup-Code': hub2.setupCode,
          'X-Recovery-Key': recoveryKey,
          'Content-Type': 'application/octet-stream',
        },
        rawBody: dl.body,
      });
      assert.equal(restore.status, 200, restore.text);
      assert.ok(restore.json?.restored, restore.text);

      const tok2 = (await hub2.localSignIn('people/alex')).token;

      // Verify app, receipts collection, bindings, and tagged record all survived
      const apps2 = await hub2.json('/v1/apps', { token: tok2 });
      assert.ok(apps2.data.results.some((a) => a.id === 'receipt-tagger'));

      const types2 = await hub2.json('/v1/types', { token: tok2 });
      assert.ok(types2.data.results.some((c) => c.name === 'receipts'));

      const binds2 = await hub2.json('/v1/bindings?app=receipt-tagger', { token: tok2 });
      assert.ok(binds2.data.results.some((b) => b.target_collection === 'receipts'));

      const rec2 = await hub2.json(`/v1/receipts/${rec.data.id}`, { token: tok2 });
      assert.equal(rec2.status, 200, rec2.text);
      assert.equal(rec2.data.merchant, 'Costco');
      assert.equal(rec2.data.ext?.receipt_tagger?.category, 'groceries');
    } finally {
      if (hub2) await hub2.stop();
      if (hub1) await hub1.stop();
      if (fakeHome) cleanupDir(fakeHome);
    }
  });

  // 13. T10 + T11
  it('T10+T11: homestead publish + build-index + validate passes on clean bundle; adding eval() or people:write fails validate & triggers Steward warnings', async () => {
    let tmp = null;
    let hub = null;
    try {
      tmp = makeTempDir('homestead-t3-pubval-');
      hub = await startHub();
      const adminToken = (await hub.setup({ homestead_name: 'T3 Policy Gate' })).token;
      const commit = 'd'.repeat(40);

      // Copy existing registry & examples into temp workspace so in-repo validation works cleanly
      const regDir = path.join(tmp, 'registry');
      fs.cpSync(path.join(REPO_ROOT, 'registry'), regDir, { recursive: true });
      fs.cpSync(path.join(REPO_ROOT, 'examples'), path.join(tmp, 'examples'), { recursive: true });

      // Author clean bundle inside tmp/examples/clean-timer
      const bundleDir = path.join(tmp, 'examples/clean-timer');
      fs.mkdirSync(bundleDir, { recursive: true });
      const cleanFiles = {
        'manifest.json': makeManifest({
          id: 'clean-timer',
          display_name: 'Clean Timer',
          description: 'Simple kitchen timer',
          permissions: ['timers:write'],
          collections: [
            {
              name: 'timers',
              type_name: 'timer',
              fields: [{ name: 'label', kind: 'string', required: true }],
            },
          ],
          pages: { entry: 'index.html' },
        }),
        'index.html': '<!doctype html><html><body><main class="hs-page">Timer</main></body></html>',
        'app.js': 'export async function addTimer(hs, label) { return hs.records.create("timers", { label }); }\n',
      };
      for (const [k, v] of Object.entries(cleanFiles)) {
        fs.writeFileSync(path.join(bundleDir, k), v);
      }

      // Run homestead publish
      const pub = await runCli(
        [
          'publish',
          bundleDir,
          '--github',
          'rambleraptor/homestead2',
          '--commit',
          commit,
          '--category',
          'kitchen',
        ],
        { cwd: tmp },
      );
      assert.equal(pub.code, 0, `publish failed:\nSTDOUT: ${pub.stdout}\nSTDERR: ${pub.stderr}`);
      const jsonMatch = pub.stdout.match(/\{[\s\S]*\}/);
      assert.ok(jsonMatch, `expected JSON in publish output:\n${pub.stdout}`);
      const entry = JSON.parse(jsonMatch[0]);
      assert.equal(entry.bundle_sha256, computeBundleSha256(cleanFiles));
      entry.source.path = 'examples/clean-timer';
      fs.writeFileSync(path.join(regDir, 'apps/clean-timer.json'), JSON.stringify(entry, null, 2));

      // Build index & validate -> succeeds
      const build = await runCli(['registry', 'build-index', '--registry', regDir], { cwd: tmp });
      assert.equal(build.code, 0, build.stderr);
      const val = await runCli(['registry', 'validate', '--registry', regDir], { cwd: tmp });
      assert.equal(val.code, 0, `expected clean validate to pass:\n${val.stdout}\n${val.stderr}`);

      // Clean preview on Hub -> 0 warnings
      const cleanPreview = await hub.previewApp(adminToken, cleanFiles);
      assert.equal(cleanPreview.status, 200, cleanPreview.text);
      assert.deepEqual(
        (cleanPreview.json.review || []).filter((n) => n.level === 'warning'),
        [],
      );

      // Mutate bundle to add eval(...) AND forbidden scope people:write
      const dirtyFiles = {
        ...cleanFiles,
        'manifest.json': makeManifest({
          id: 'clean-timer',
          display_name: 'Clean Timer',
          permissions: ['timers:write', 'people:write'],
          collections: [
            {
              name: 'timers',
              type_name: 'timer',
              fields: [{ name: 'label', kind: 'string', required: true }],
            },
          ],
          pages: { entry: 'index.html' },
        }),
        'app.js': 'export function runBad(x) { return eval(x); }\n',
      };
      for (const [k, v] of Object.entries(dirtyFiles)) {
        fs.writeFileSync(path.join(bundleDir, k), v);
      }

      // Even if author tries to update entry with new digest & people:write, registry validate MUST fail
      entry.bundle_sha256 = computeBundleSha256(dirtyFiles);
      entry.permissions = ['timers:write', 'people:write'];
      fs.writeFileSync(path.join(regDir, 'apps/clean-timer.json'), JSON.stringify(entry, null, 2));
      await runCli(['registry', 'build-index', '--registry', regDir], { cwd: tmp });

      const dirtyVal = await runCli(['registry', 'validate', '--registry', regDir], { cwd: tmp });
      assert.notEqual(dirtyVal.code, 0, 'dirty bundle with eval + people:write must fail validate');

      // Preview on Hub flags Steward warnings for eval() and people:write
      const dirtyPreview = await hub.previewApp(adminToken, dirtyFiles);
      assert.equal(dirtyPreview.status, 200, dirtyPreview.text);
      const warnings = (dirtyPreview.json.review || [])
        .filter((n) => n.level === 'warning')
        .map((n) => n.message.toLowerCase());
      assert.ok(
        warnings.some((m) => m.includes('eval') || m.includes('dynamic')),
        `expected eval warning in ${JSON.stringify(warnings)}`,
      );
      assert.ok(
        warnings.some((m) => m.includes('people')),
        `expected people:write warning in ${JSON.stringify(warnings)}`,
      );
    } finally {
      if (hub) await hub.stop();
      if (tmp) cleanupDir(tmp);
    }
  });

  // 14. T05 + T02
  it('T05+T02: previewInstall distinguishes additive vs breaking schema upgrades; uninstall data=delete strips bindings/schemas/ext while keeping household records', async () => {
    const hub = await startHub();
    try {
      const adminToken = (await hub.setup({ homestead_name: 'T3 Upgrade Uninstall' })).token;

      // Install v1 app
      const v1Install = await hub.installApp(adminToken, {
        'manifest.json': makeManifest({
          id: 'book-club',
          display_name: 'Book Club',
          version: '1.0.0',
          schema_version: 1,
          permissions: ['books:write'],
          extensions: ['book_club'],
          collections: [
            {
              name: 'books',
              type_name: 'book',
              fields: [
                { name: 'title', kind: 'string', required: true },
                { name: 'rating', kind: 'number', required: false },
              ],
            },
          ],
        }),
      });
      assert.equal(v1Install.status, 200, v1Install.text);

      // Write a book with app extension data
      const appTok = (await hub.issueAppToken(adminToken, 'book-club')).token;
      const b1 = await hub.json('/v1/books', {
        method: 'POST',
        token: appTok,
        body: { title: 'Earthsea', rating: 5, ext: { book_club: { shelf: 'favorites' } } },
      });
      assert.equal(b1.status, 200, b1.text);

      // Preview additive upgrade (adds optional `author`)
      const additivePreview = await hub.previewApp(adminToken, {
        'manifest.json': makeManifest({
          id: 'book-club',
          display_name: 'Book Club',
          version: '1.1.0',
          schema_version: 2,
          permissions: ['books:write'],
          extensions: ['book_club'],
          collections: [
            {
              name: 'books',
              type_name: 'book',
              fields: [
                { name: 'title', kind: 'string', required: true },
                { name: 'rating', kind: 'number', required: false },
                { name: 'author', kind: 'string', required: false },
              ],
            },
          ],
        }),
      });
      assert.equal(additivePreview.status, 200, additivePreview.text);

      // Preview breaking upgrade (changes `rating` number -> string)
      const breakingPreview = await hub.previewApp(adminToken, {
        'manifest.json': makeManifest({
          id: 'book-club',
          display_name: 'Book Club',
          version: '2.0.0',
          schema_version: 2,
          permissions: ['books:write'],
          extensions: ['book_club'],
          collections: [
            {
              name: 'books',
              type_name: 'book',
              fields: [
                { name: 'title', kind: 'string', required: true },
                { name: 'rating', kind: 'string', required: false },
              ],
            },
          ],
        }),
      });
      assert.equal(breakingPreview.status, 200, breakingPreview.text);

      const addStr = JSON.stringify(additivePreview.json).toLowerCase();
      const brkStr = JSON.stringify(breakingPreview.json).toLowerCase();
      assert.notEqual(addStr, brkStr, 'additive and breaking previews must differ');
      assert.ok(
        brkStr.includes('breaking') || brkStr.includes('migration') || brkStr.includes('changed'),
        `expected breaking schema signal in ${breakingPreview.text}`,
      );

      // Uninstall with data: "delete"
      const uninst = await hub.json('/v1/apps/book-club:uninstall', {
        method: 'POST',
        token: adminToken,
        body: { data: 'delete' },
      });
      assert.equal(uninst.status, 200, uninst.text);
      assert.ok(uninst.data.records_cleaned >= 1);

      // Bindings for book-club are gone
      const binds = await hub.json('/v1/bindings?app=book-club', { token: adminToken });
      assert.equal(binds.data.results.length, 0);

      // Household collection `books` and record remain intact, with `ext.book_club` stripped
      const types = await hub.json('/v1/types', { token: adminToken });
      assert.ok(types.data.results.some((c) => c.name === 'books'));

      const bookAfter = await hub.json(`/v1/books/${b1.data.id}`, { token: adminToken });
      assert.equal(bookAfter.status, 200, bookAfter.text);
      assert.equal(bookAfter.data.title, 'Earthsea');
      assert.equal(bookAfter.data.ext?.book_club, undefined);
    } finally {
      await hub.stop();
    }
  });
});

// ===========================================================================
// Suite 3: Runtime Translation, Nested Objects, MCP Tasks, Models, Backups & LAN (Tests 15–22)
// ===========================================================================
describe('Tier 3 — Runtime Translation, Agents, Backups, LAN & Recovery Interactions', () => {
  // 15. T03 + T06
  it('T03+T06: Bridge handler operating through a BindExisting binding receives projected trigger record + actor and writes back without self-triggering', async () => {
    const hub = await startHub();
    try {
      const adminToken = (await hub.setup({ homestead_name: 'T3 Bound Bridge' })).token;

      // Register canonical household collection `work_items`
      const reg = await hub.json('/v1/types', {
        method: 'POST',
        token: adminToken,
        body: {
          name: 'work_items',
          type_name: 'work_item',
          fields: [
            { name: 'heading', kind: 'string', required: true },
            { name: 'origin_actor', kind: 'string', required: false },
            { name: 'kind_tag', kind: 'string', required: false },
          ],
        },
      });
      assert.equal(reg.status, 200, reg.text);

      // Install bridge app declaring local `jobs` bound onto `work_items` via field_map
      const inst = await hub.installApp(
        adminToken,
        {
          'manifest.json': makeManifest({
            id: 'bound-bridge',
            display_name: 'Bound Bridge',
            permissions: ['jobs:write'],
            collections: [
              {
                name: 'jobs',
                type_name: 'job',
                fields: [
                  { name: 'subject', kind: 'string', required: true },
                  { name: 'by_whom', kind: 'string', required: false },
                  { name: 'category', kind: 'string', required: false },
                ],
              },
            ],
            handlers: [
              {
                id: 'follow-up',
                file: 'handlers/follow.js',
                triggers: [{ collection: 'jobs', on: ['create'] }],
              },
            ],
          }),
          'handlers/follow.js': `
function run(event) {
  if (event.record.category === 'auto') return;
  homestead.records.create('jobs', {
    subject: 'Follow-up: ' + event.record.subject,
    by_whom: event.actor || '',
    category: 'auto'
  });
}
`,
        },
        {
          jobs: collectionResolutions.bindExisting({
            target_collection: 'work_items',
            field_map: {
              subject: 'heading',
              by_whom: 'origin_actor',
              category: 'kind_tag',
            },
          }),
        },
      );
      assert.equal(inst.status, 200, inst.text);

      // Admin writes directly to household `work_items`
      const w = await hub.json('/v1/work_items', {
        method: 'POST',
        token: adminToken,
        body: { heading: 'Fix porch light', kind_tag: 'manual' },
      });
      assert.equal(w.status, 200, w.text);

      // Bridge trigger receives projected `subject` + `actor` and creates exactly 1 follow-up via its binding (zero self-loop)
      const followUp = await waitFor(
        async () => {
          const all = await hub.json('/v1/work_items', { token: adminToken });
          return all.data?.results?.find((r) => r.heading === 'Follow-up: Fix porch light') || null;
        },
        { label: 'bound bridge follow-up record' },
      );
      assert.equal(followUp.origin_actor, 'people/alex');
      assert.equal(followUp.kind_tag, 'auto');

      // Wait briefly and ensure zero extra records were created by self-retriggering
      await sleep(300);
      const finalAll = await hub.json('/v1/work_items', { token: adminToken });
      assert.equal(finalAll.data.results.length, 2);
    } finally {
      await hub.stop();
    }
  });

  // 16. T01 + T03
  it('T01+T03: Bound collection with nested Kind::Object (Timestamp + Money) normalizes UTC Z, validates Money, and projects GET/LIST/revisions', async () => {
    const hub = await startHub();
    try {
      const adminToken = (await hub.setup({ homestead_name: 'T3 Nested Object' })).token;

      const reg = await hub.json('/v1/types', {
        method: 'POST',
        token: adminToken,
        body: {
          name: 'shipments',
          type_name: 'shipment',
          fields: [
            { name: 'carrier', kind: 'string', required: true },
            {
              name: 'billing',
              kind: 'object',
              required: true,
              fields: [
                { name: 'charged_time', kind: 'timestamp', required: true },
                { name: 'cost', kind: 'money', required: true },
              ],
            },
          ],
        },
      });
      assert.equal(reg.status, 200, reg.text);

      // App binds `deliveries` -> `shipments` renaming `billing` -> `payment_info` and `carrier` -> `vendor`
      const inst = await hub.installApp(
        adminToken,
        {
          'manifest.json': makeManifest({
            id: 'parcel-view',
            display_name: 'Parcel View',
            permissions: ['deliveries:write'],
            collections: [
              {
                name: 'deliveries',
                type_name: 'delivery',
                fields: [
                  { name: 'vendor', kind: 'string', required: true },
                  {
                    name: 'payment_info',
                    kind: 'object',
                    required: true,
                    fields: [
                      { name: 'charged_time', kind: 'timestamp', required: true },
                      { name: 'cost', kind: 'money', required: true },
                    ],
                  },
                ],
              },
            ],
          }),
        },
        {
          deliveries: collectionResolutions.bindExisting({
            target_collection: 'shipments',
            field_map: { vendor: 'carrier', payment_info: 'billing' },
          }),
        },
      );
      assert.equal(inst.status, 200, inst.text);
      const tok = (await hub.issueAppToken(adminToken, 'parcel-view')).token;

      // Rejects invalid nested Money (bad currency_code) through binding
      const badMoney = await hub.json('/v1/deliveries', {
        method: 'POST',
        token: tok,
        body: {
          vendor: 'UPS',
          payment_info: {
            charged_time: '2026-11-22T10:30:00-08:00',
            cost: { amount: 14.5, currency_code: 'usd' },
          },
        },
      });
      assert.equal(badMoney.status, 400, badMoney.text);

      // Valid create normalizes -08:00 timestamp to UTC Z
      const created = await hub.json('/v1/deliveries', {
        method: 'POST',
        token: tok,
        body: {
          vendor: 'UPS',
          payment_info: {
            charged_time: '2026-11-22T10:30:00-08:00',
            cost: { amount: 14.5, currency_code: 'USD' },
          },
        },
      });
      assert.equal(created.status, 200, created.text);
      assert.equal(created.data.vendor, 'UPS');
      assert.equal(created.data.payment_info.charged_time, '2026-11-22T18:30:00Z');
      assert.deepEqual(created.data.payment_info.cost, { amount: 14.5, currency_code: 'USD' });

      // PATCH updates nested timestamp with +02:00 offset -> normalized UTC Z
      const patched = await hub.json(`/v1/deliveries/${created.data.id}`, {
        method: 'PATCH',
        token: tok,
        body: {
          payment_info: {
            charged_time: '2026-11-22T20:00:00+02:00',
            cost: { amount: 19.25, currency_code: 'EUR' },
          },
        },
      });
      assert.equal(patched.status, 200, patched.text);
      assert.equal(patched.data.payment_info.charged_time, '2026-11-22T18:00:00Z');
      assert.deepEqual(patched.data.payment_info.cost, { amount: 19.25, currency_code: 'EUR' });

      // GET, LIST, and /revisions all project cleanly under `vendor` & `payment_info`
      const got = await hub.json(`/v1/deliveries/${created.data.id}`, { token: tok });
      assert.equal(got.status, 200);
      assert.equal(got.data.payment_info.charged_time, '2026-11-22T18:00:00Z');

      const listed = await hub.json('/v1/deliveries', { token: tok });
      assert.equal(listed.status, 200);
      assert.equal(listed.data.results[0].vendor, 'UPS');
      assert.equal(listed.data.results[0].payment_info.cost.currency_code, 'EUR');

      const revs = await hub.json(`/v1/deliveries/${created.data.id}/revisions`, { token: tok });
      assert.equal(revs.status, 200, revs.text);
      assert.equal(revs.data.results.length, 2);
      assert.equal(revs.data.results[0].snapshot.vendor, 'UPS');
      assert.equal(revs.data.results[0].snapshot.payment_info.charged_time, '2026-11-22T18:00:00Z');
    } finally {
      await hub.stop();
    }
  });

  // 17. T08 + T03 + T05
  it('T08+T03+T05: Native app creates v1 records, evolves to v2 with blob reference, and v1/v2 devices receive distinct /v1/changes projections', async () => {
    const hub = await startHub();
    try {
      const adminToken = (await hub.setup({ homestead_name: 'T3 Native Sync Versions' })).token;

      const v1Collections = [
        {
          name: 'snaps',
          type_name: 'snap',
          fields: [{ name: 'caption', kind: 'string', required: true }],
        },
      ];
      const v2Collections = [
        {
          name: 'snaps',
          type_name: 'snap',
          fields: [
            { name: 'caption', kind: 'string', required: true },
            { name: 'location_note', kind: 'string', required: false },
            { name: 'photo', kind: 'reference', collection: 'blobs', required: false },
          ],
        },
      ];

      const native = await hub.oauthFlow({
        clientName: 'SnapSync',
        redirectUri: 'app.snapsync:/oauth',
        scope: 'snaps:write blobs:write',
        schemaVersion: 1,
        collections: v1Collections,
        approverToken: adminToken,
      });

      // v1 creates record
      const c1 = await hub.json('/v1/snaps', {
        method: 'POST',
        token: native.accessToken,
        headers: { 'X-Homestead-Schema-Version': '1' },
        body: { caption: 'Autumn hike' },
      });
      assert.equal(c1.status, 200, c1.text);

      // Capture /v1/changes cursor before v2 evolution + update
      const cur = await hub.json('/v1/changes', {
        token: native.accessToken,
        headers: { 'X-Homestead-Schema-Version': '1' },
      });
      const since = cur.data.next_cursor;

      // Upgrade schema to v2 (additive)
      const sync = await hub.json(`/v1/apps/${native.appId}:syncSchema`, {
        method: 'POST',
        token: native.accessToken,
        body: { schema_version: 2, collections: v2Collections },
      });
      assert.equal(sync.status, 200, sync.text);
      assert.equal(sync.data.status, 'applied');

      // Upload blob and update record at v2 with new fields
      const blob = await hub.json('/v1/blobs', {
        method: 'POST',
        token: native.accessToken,
        headers: { 'Content-Type': 'image/png' },
        rawBody: Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
      });
      assert.equal(blob.status, 200, blob.text);

      const upd = await hub.json(`/v1/snaps/${c1.data.id}`, {
        method: 'PATCH',
        token: native.accessToken,
        headers: { 'X-Homestead-Schema-Version': '2' },
        body: {
          caption: 'Autumn ridge hike',
          location_note: 'Mt Tam',
          photo: blob.data.path,
        },
      });
      assert.equal(upd.status, 200, upd.text);

      // v1 device fetches /v1/changes with X-Homestead-Schema-Version: 1
      const v1Feed = await hub.json(`/v1/changes?since=${since}`, {
        token: native.accessToken,
        headers: { 'X-Homestead-Schema-Version': '1' },
      });
      assert.equal(v1Feed.status, 200, v1Feed.text);
      const v1Entry = v1Feed.data.results.find((e) => e.path === `snaps/${c1.data.id}`);
      assert.ok(v1Entry, v1Feed.text);
      assert.equal(v1Entry.record.caption, 'Autumn ridge hike');

      // v2 device fetches /v1/changes with X-Homestead-Schema-Version: 2 and sees new fields + blob ref
      const v2Feed = await hub.json(`/v1/changes?since=${since}`, {
        token: native.accessToken,
        headers: { 'X-Homestead-Schema-Version': '2' },
      });
      assert.equal(v2Feed.status, 200, v2Feed.text);
      const v2Entry = v2Feed.data.results.find((e) => e.path === `snaps/${c1.data.id}`);
      assert.ok(v2Entry, v2Feed.text);
      assert.equal(v2Entry.record.caption, 'Autumn ridge hike');
      assert.equal(v2Entry.record.location_note, 'Mt Tam');
      assert.equal(v2Entry.record.photo, blob.data.path);
    } finally {
      await hub.stop();
    }
  });

  // 18. T12 + T06
  it('T12+T06: Family member posts mesh_schemas agent task -> MCP agent claims, inspects, proposes binding, completes task -> admin approves', async () => {
    const hub = await startHub();
    try {
      const adminToken = (await hub.setup({ homestead_name: 'T3 Agent Mesh Task' })).token;
      const maya = await hub.createPersonAndClaim(adminToken, {
        id: 'maya',
        display_name: 'Maya',
        role: 'member',
      });

      // Install two separate apps with overlapping collections
      const instA = await hub.installApp(adminToken, {
        'manifest.json': makeManifest({
          id: 'errands-a',
          display_name: 'Errands A',
          permissions: ['errands:write'],
          collections: [
            {
              name: 'errands',
              type_name: 'errand',
              description: 'Household errands and todo items',
              fields: [
                { name: 'title', kind: 'string', required: true },
                { name: 'done', kind: 'bool', required: false },
              ],
            },
          ],
        }),
      });
      assert.equal(instA.status, 200, instA.text);

      const instB = await hub.installApp(
        adminToken,
        {
          'manifest.json': makeManifest({
            id: 'todos-b',
            display_name: 'Todos B',
            permissions: ['todos:write'],
            collections: [
              {
                name: 'todos',
                type_name: 'todo',
                description: 'Household todo and errand list',
                fields: [
                  { name: 'name', kind: 'string', required: true },
                  { name: 'completed', kind: 'bool', required: false },
                ],
              },
            ],
          }),
        },
        { todos: collectionResolutions.createSeparate('todos_b_todos') },
      );
      assert.equal(instB.status, 200, instB.text);

      // Member creates a `mesh_schemas` task
      const createdTask = await hub.json('/v1/agent-tasks', {
        method: 'POST',
        token: maya.token,
        body: {
          kind: 'mesh_schemas',
          title: 'Mesh Todos B with Errands A',
          detail: 'Please make Todos B read and write Errands A errands',
          context: { source_app: 'todos-b', target_collection: 'errands' },
        },
      });
      assert.equal(createdTask.status, 200, createdTask.text);
      assert.equal(createdTask.data.kind, 'mesh_schemas');
      assert.equal(createdTask.data.created_by, 'people/maya');
      const taskId = createdTask.data.id;

      // Connect MCP build agent
      const agent = await hub.oauthFlow({
        clientName: 'ClaudeHelper',
        redirectUri: 'http://127.0.0.1:44118/cb',
        scope: 'build',
        approverToken: adminToken,
      });

      const claim = await hub.mcpCallTool(agent.accessToken, 'claim_agent_task', { id: taskId }, 1);
      assert.equal(claim.ok, true, claim.rawText);
      assert.equal(claim.parsed.state, 'claimed');

      const schemas = await hub.mcpCallTool(agent.accessToken, 'list_schemas', {}, 2);
      assert.equal(schemas.ok, true, schemas.rawText);
      assert.ok(schemas.parsed.collections.some((c) => c.name === 'errands'));

      const sug = await hub.mcpCallTool(
        agent.accessToken,
        'suggest_bindings',
        { app_id: 'todos-b' },
        3,
      );
      assert.equal(sug.ok, true, sug.rawText);
      const suggestions = Array.isArray(sug.parsed)
        ? sug.parsed
        : sug.parsed?.suggestions || sug.parsed?.results || [];
      assert.ok(suggestions.length > 0, `expected non-empty suggest_bindings result: ${sug.rawText}`);
      const sugMatch = suggestions.find(
        (s) => s.app_collection === 'todos' && s.target_collection === 'errands',
      );
      assert.ok(
        sugMatch,
        `expected suggestion linking todos -> errands, got: ${JSON.stringify(suggestions)}`,
      );
      assert.ok(
        sugMatch.field_map && typeof sugMatch.field_map === 'object' && Object.keys(sugMatch.field_map).length > 0,
        `expected non-empty field_map in suggestion: ${JSON.stringify(sugMatch)}`,
      );

      const prop = await hub.mcpCallTool(
        agent.accessToken,
        'propose_binding',
        {
          title: 'Mesh Todos B to Errands',
          summary: 'Map name -> title',
          app_id: 'todos-b',
          app_collection: 'todos',
          schema_version: 1,
          target_collection: 'errands',
          field_map: { name: 'title' },
        },
        4,
      );
      assert.equal(prop.ok, true, prop.rawText);
      const proposalPath = prop.parsed.path || prop.parsed.proposal?.path;
      assert.match(proposalPath, /^proposals\/pr/);

      const done = await hub.mcpCallTool(
        agent.accessToken,
        'complete_agent_task',
        { id: taskId, proposal: proposalPath },
        5,
      );
      assert.equal(done.ok, true, done.rawText);
      assert.equal(done.parsed.state, 'done');
      assert.equal(done.parsed.proposal, proposalPath);

      // Admin approves proposal -> task is `done` and binding is live
      const approved = await hub.json(`/v1/${proposalPath}:approve`, {
        method: 'POST',
        token: adminToken,
        body: {},
      });
      assert.equal(approved.status, 200, approved.text);
      assert.equal(approved.data.state, 'applied');

      const doneList = await hub.json('/v1/agent-tasks?state=done', { token: adminToken });
      assert.ok(doneList.data.results.some((t) => t.id === taskId && t.proposal === proposalPath));

      const binds = await hub.json('/v1/bindings?app=todos-b', { token: adminToken });
      assert.ok(
        binds.data.results.some((b) => b.app_collection === 'todos' && b.target_collection === 'errands'),
      );
    } finally {
      await hub.stop();
    }
  });

  // 19. T12 + T10
  it('T12+T10: Local mock Ollama discovered via steward-models -> configure steward-settings -> deterministic Steward review warnings still fire', async () => {
    let hub = null;
    let ollama = null;
    try {
      hub = await startHub();
      ollama = await startMockOllamaServer({
        port: 11434,
        models: ['llama3.2:latest', 'qwen2.5:14b'],
      });
      const adminToken = (await hub.setup({ homestead_name: 'T3 Local Steward' })).token;

      // Auto-discover mock Ollama on loopback 127.0.0.1:11434
      const modelsRes = await hub.json('/v1/homestead/steward-models', { token: adminToken });
      assert.equal(modelsRes.status, 200, modelsRes.text);
      const ollamaProv = (modelsRes.data.providers || []).find((p) => /ollama/i.test(p.name));
      assert.ok(ollamaProv, `expected Ollama provider in ${modelsRes.text}`);
      assert.ok(ollamaProv.models.includes('llama3.2:latest'));

      // Configure Steward to use local Ollama (zero external API keys)
      const cfg = await hub.json('/v1/homestead/steward-settings', {
        method: 'PATCH',
        token: adminToken,
        body: {
          enabled: true,
          model: {
            where: 'this-computer',
            url: 'http://127.0.0.1:11434',
            name: 'llama3.2:latest',
          },
        },
      });
      assert.equal(cfg.status, 200, cfg.text);
      assert.equal(cfg.data.model.where, 'this-computer');
      assert.equal(cfg.data.model.name, 'llama3.2:latest');
      assert.equal(cfg.data.model.api_key_set, false);

      // Preview malicious bundle -> deterministic Steward static review flags eval + external URL
      const preview = await hub.previewApp(adminToken, {
        'manifest.json': makeManifest({
          id: 'shady-tool',
          display_name: 'Shady Tool',
          pages: { entry: 'index.html' },
        }),
        'index.html': '<!doctype html><html><body><script src="main.js"></script></body></html>',
        'main.js': 'const endpoint = "https://evil.example/steal";\neval("console.log(1)");\n',
      });
      assert.equal(preview.status, 200, preview.text);
      const warnings = (preview.json.review || [])
        .filter((n) => n.level === 'warning')
        .map((n) => n.message.toLowerCase());
      assert.ok(
        warnings.some((m) => m.includes('evil.example') || m.includes('external') || m.includes('url')),
        `expected external URL warning: ${JSON.stringify(warnings)}`,
      );
      assert.ok(
        warnings.some((m) => m.includes('eval') || m.includes('dynamic')),
        `expected eval warning: ${JSON.stringify(warnings)}`,
      );
    } finally {
      if (ollama) await ollama.close();
      if (hub) await hub.stop();
    }
  });

  // 20. T13 + T01
  it('T13+T01: Dynamic collections backed up to mocked OneDrive -> verifyBackup (header, valid key, wrong key) never disrupts live DB reads/writes', async () => {
    let fakeHome = null;
    let hub = null;
    try {
      fakeHome = makeTempDir('homestead-t3-onedrive-');
      fs.mkdirSync(path.join(fakeHome, 'OneDrive'), { recursive: true });
      hub = await startHub({ homeDir: fakeHome });
      const adminToken = (await hub.setup({ homestead_name: 'T3 OneDrive Verify' })).token;

      // Register dynamic collection and write initial record
      const reg = await hub.json('/v1/types', {
        method: 'POST',
        token: adminToken,
        body: {
          name: 'warranties',
          type_name: 'warranty',
          fields: [
            { name: 'product', kind: 'string', required: true },
            { name: 'expires_time', kind: 'timestamp', required: false },
          ],
        },
      });
      assert.equal(reg.status, 200, reg.text);

      const w1 = await hub.json('/v1/warranties', {
        method: 'POST',
        token: adminToken,
        body: { product: 'Dishwasher', expires_time: '2029-01-01T00:00:00Z' },
      });
      assert.equal(w1.status, 200, w1.text);

      // Verify OneDrive suggestion exists and leaf subdir was not pre-created
      const beforeSettings = await hub.json('/v1/homestead/backup-settings', { token: adminToken });
      const oneDriveDir = path.join(fakeHome, 'OneDrive', 'Homestead Backups');
      assert.ok(
        (beforeSettings.data.suggested_folders || []).some((f) => f.path === oneDriveDir),
        beforeSettings.text,
      );
      assert.equal(fs.existsSync(oneDriveDir), false);

      // Configure OneDrive backup folder, create recovery key, and run backup
      const patchSet = await hub.json('/v1/homestead/backup-settings', {
        method: 'PATCH',
        token: adminToken,
        body: { folder: oneDriveDir, enabled: true, keep: 5 },
      });
      assert.equal(patchSet.status, 200, patchSet.text);
      assert.equal(fs.existsSync(oneDriveDir), true);

      const rk = await hub.json('/v1/homestead:createRecoveryKey', {
        method: 'POST',
        token: adminToken,
        body: {},
      });
      assert.equal(rk.status, 200, rk.text);
      assert.ok(rk.data?.recovery_key, rk.text);
      const recoveryKey = rk.data.recovery_key;

      const bk = await hub.json('/v1/homestead:backup', {
        method: 'POST',
        token: adminToken,
        body: {},
      });
      assert.equal(bk.status, 200, bk.text);

      // Verify without key -> ok: true, decrypted_ok: false
      const vHeader = await hub.json('/v1/homestead:verifyBackup', {
        method: 'POST',
        token: adminToken,
        body: {},
      });
      assert.equal(vHeader.status, 200, vHeader.text);
      assert.equal(vHeader.data.ok, true);
      assert.equal(vHeader.data.decrypted_ok, false);

      // Verify with valid key -> ok: true, decrypted_ok: true
      const vValid = await hub.json('/v1/homestead:verifyBackup', {
        method: 'POST',
        token: adminToken,
        body: { recovery_key: recoveryKey },
      });
      assert.equal(vValid.status, 200, vValid.text);
      assert.equal(vValid.data.ok, true);
      assert.equal(vValid.data.decrypted_ok, true);

      // Verify with wrong key -> fails cleanly (ok: false or 4xx)
      const vWrong = await hub.json('/v1/homestead:verifyBackup', {
        method: 'POST',
        token: adminToken,
        body: { recovery_key: 'AAAA-BBBB-CCCC-DDDD-EEEE-FFFF-GGGG-HHHH' },
      });
      assert.ok(
        (vWrong.status === 200 && vWrong.data?.ok === false) ||
          (vWrong.status >= 400 && vWrong.status < 500),
        `expected wrong key verifyBackup failure, got ${vWrong.status}: ${vWrong.text}`,
      );

      // Live DB reads and writes remain completely unaffected
      const read1 = await hub.json(`/v1/warranties/${w1.data.id}`, { token: adminToken });
      assert.equal(read1.status, 200);
      assert.equal(read1.data.product, 'Dishwasher');

      const w2 = await hub.json('/v1/warranties', {
        method: 'POST',
        token: adminToken,
        body: { product: 'Water Heater', expires_time: '2032-06-15T00:00:00Z' },
      });
      assert.equal(w2.status, 200, w2.text);
      assert.equal(w2.data.product, 'Water Heater');
    } finally {
      if (hub) await hub.stop();
      if (fakeHome) cleanupDir(fakeHome);
    }
  });

  // 21. T14 + T08
  it('T14+T08: Hub on 0.0.0.0 advertises _homestead._tcp.local. via UDP mDNS; Host: <slug>.local:<P> resolves installed app.url to http://<app>--<slug>.local:<P>/', async () => {
    const lanHub = await startHub({ host: '0.0.0.0' });
    try {
      const adminToken = (
        await lanHub.setup({
          homestead_name: 'Cedar Homestead',
          admin_id: 'alex',
          display_name: 'Alex',
        })
      ).token;

      // Install an app with pages
      const inst = await lanHub.installApp(adminToken, {
        'manifest.json': makeManifest({
          id: 'pantry-lan',
          display_name: 'Pantry LAN',
          pages: { entry: 'index.html' },
        }),
        'index.html': '<!doctype html><html><body>Pantry LAN</body></html>',
      });
      assert.equal(inst.status, 200, inst.text);

      // Query _homestead._tcp.local. over live UDP mDNS
      const responses = await probeMdnsService({
        qname: '_homestead._tcp.local.',
        qtype: DNS_TYPE.PTR,
        timeoutMs: 3000,
        retries: 3,
        match: (pkt) =>
          pkt.allRecords.some(
            (r) =>
              r.type === DNS_TYPE.PTR &&
              r.target.toLowerCase() === 'cedar-homestead._homestead._tcp.local',
          ),
      });

      const pkt = responses.find((p) =>
        p.allRecords.some(
          (r) =>
            r.type === DNS_TYPE.PTR &&
            r.target.toLowerCase() === 'cedar-homestead._homestead._tcp.local',
        ),
      );
      assert.ok(pkt, `expected mDNS response for cedar-homestead, got ${responses.length} packets`);

      const txt = pkt.allRecords.find((r) => r.type === DNS_TYPE.TXT);
      const srv = pkt.allRecords.find((r) => r.type === DNS_TYPE.SRV);
      assert.ok(txt && srv, 'expected TXT and SRV records in mDNS response');
      const discoveredOrigin = txt.txt.map.origin;
      assert.equal(discoveredOrigin, `http://cedar-homestead.local:${lanHub.port}`);
      assert.equal(srv.srv.port, lanHub.port);

      // Connect to GET /v1/apps using discovered Host: cedar-homestead.local:<P>
      const discoveredHost = new URL(discoveredOrigin).host;
      const appsRes = await lanHub.json('/v1/apps', {
        token: adminToken,
        hostHeader: discoveredHost,
      });
      assert.equal(appsRes.status, 200, appsRes.text);
      const app = appsRes.data.results.find((a) => a.id === 'pantry-lan');
      assert.ok(app, appsRes.text);
      assert.equal(app.url, `http://pantry-lan--cedar-homestead.local:${lanHub.port}/`);

      // Flat .local app-origin request serves the app's index.html
      const pageRes = await lanHub.appRequest('pantry-lan', '/', {
        hostHeader: `pantry-lan--cedar-homestead.local:${lanHub.port}`,
      });
      assert.equal(pageRes.status, 200, pageRes.text);
      assert.ok(pageRes.text.includes('Pantry LAN'));
    } finally {
      await lanHub.stop();
    }
  });

  // 22. T04 + T05 + T10
  it('T04+T05+T10: Native app modifies household records and submits breaking v2 :syncSchema -> admin rejects proposal & runs :undoChanges to revert records cleanly', async () => {
    const hub = await startHub();
    try {
      const adminToken = (await hub.setup({ homestead_name: 'T3 Reject & Undo' })).token;

      // Household collection with pre-existing record owned/created by Alex
      const reg = await hub.json('/v1/types', {
        method: 'POST',
        token: adminToken,
        body: {
          name: 'budgets',
          type_name: 'budget',
          fields: [
            { name: 'category', kind: 'string', required: true },
            { name: 'limit', kind: 'number', required: true },
          ],
        },
      });
      assert.equal(reg.status, 200, reg.text);

      const original = await hub.json('/v1/budgets', {
        method: 'POST',
        token: adminToken,
        body: { category: 'Groceries', limit: 600 },
      });
      assert.equal(original.status, 200, original.text);

      // Native app connects at v1 bound to `budgets`
      const native = await hub.oauthFlow({
        clientName: 'BudgetBuddy',
        redirectUri: 'app.budgetbuddy:/oauth',
        scope: 'budgets:write',
        schemaVersion: 1,
        collections: [
          {
            name: 'budgets',
            type_name: 'budget',
            fields: [
              { name: 'category', kind: 'string', required: true },
              { name: 'limit', kind: 'number', required: true },
            ],
          },
        ],
        approverToken: adminToken,
        collectionResolutions: {
          budgets: collectionResolutions.bindExisting({
            target_collection: 'budgets',
            field_map: {},
          }),
        },
      });

      // Native app modifies Alex's existing record AND creates a bogus record
      const mod = await hub.json(`/v1/budgets/${original.data.id}`, {
        method: 'PATCH',
        token: native.accessToken,
        body: { limit: 99999 },
      });
      assert.equal(mod.status, 200, mod.text);

      const bogus = await hub.json('/v1/budgets', {
        method: 'POST',
        token: native.accessToken,
        body: { category: 'Spam Budget', limit: 1 },
      });
      assert.equal(bogus.status, 200, bogus.text);

      // Native app submits breaking v2 :syncSchema (number -> string)
      const brk = await hub.json(`/v1/apps/${native.appId}:syncSchema`, {
        method: 'POST',
        token: native.accessToken,
        body: {
          schema_version: 2,
          collections: [
            {
              name: 'budgets',
              type_name: 'budget',
              fields: [
                { name: 'category', kind: 'string', required: true },
                { name: 'limit', kind: 'string', required: true },
              ],
            },
          ],
        },
      });
      assert.equal(brk.status, 200, brk.text);
      assert.equal(brk.data.status, 'pending_approval');

      // Admin rejects breaking proposal
      const rej = await hub.json(`/v1/${brk.data.proposal}:reject`, {
        method: 'POST',
        token: adminToken,
        body: { reason: 'Not accepting breaking budget format change' },
      });
      assert.equal(rej.status, 200, rej.text);
      assert.equal(rej.data.state, 'rejected');

      // Admin runs :undoChanges for the native app
      const undo = await hub.json(`/v1/apps/${native.appId}:undoChanges`, {
        method: 'POST',
        token: adminToken,
        body: { dry_run: false },
      });
      assert.equal(undo.status, 200, undo.text);
      assert.equal(undo.data.restored, 1);
      assert.equal(undo.data.deleted, 1);

      // Alex's original budget is restored to limit: 600 and spam record is gone
      const restored = await hub.json(`/v1/budgets/${original.data.id}`, { token: adminToken });
      assert.equal(restored.status, 200);
      assert.equal(restored.data.limit, 600);

      const listAfter = await hub.json('/v1/budgets', { token: adminToken });
      assert.equal(listAfter.data.results.length, 1);
      assert.equal(listAfter.data.results[0].id, original.data.id);

      // Original v1 collection schema remains untouched (`limit` is still `number`)
      const types = await hub.json('/v1/types', { token: adminToken });
      const budgetsType = types.data.results.find((c) => c.name === 'budgets');
      const limitField = budgetsType.fields.find((f) => f.name === 'limit');
      assert.equal(limitField.kind, 'number');
    } finally {
      await hub.stop();
    }
  });
});

function makeProduceClassifyHandler() {
  return (reqRecord) => {
    const raw = reqRecord.body || '';
    const quoted = raw.match(/"(Produce|produce)"/);
    const bare = quoted || raw.match(/\b(Produce|produce)\b/);
    const label = bare ? bare[1] : 'Produce';
    return { json: { label, confidence: 0.96 } };
  };
}

// ===========================================================================
// Suite 4: Homestead AI Service, Runtime, Sandbox & Ecosystem Interactions
// ===========================================================================
describe('Tier 3 — Homestead AI Service, Runtime, Sandbox & Ecosystem Interactions', () => {
  // 23. T3-AI-1: default_local_only + Hybrid Cloud->Local Flip + Audit & Usage Ledger
  it('23. T3-AI-1: default_local_only blocks cloud smart tier, succeeds after admin flips tier to local, and records accurate audit & usage ledger', async () => {
    let hub = null;
    let ollama = null;
    let anthropic = null;
    try {
      ollama = await startMockOpenAiServer({ defaultReply: { content: 'Private local reflection ok' } });
      anthropic = await startMockAnthropicServer({ expectedApiKey: 'sk-t3-ai-1' });
      hub = await startHub();
      const { token: adminToken } = await hub.setup();

      const cfg1 = await hub.json('/v1/homestead/ai-settings', {
        method: 'PATCH',
        token: adminToken,
        body: {
          mode: 'hybrid',
          local_provider: { kind: 'ollama', base_url: ollama.url },
          cloud_provider: { kind: 'anthropic', base_url: anthropic.url, api_key: 'sk-t3-ai-1' },
          tiers: {
            fast: { provider: 'local', model: 'llama3.2:latest' },
            smart: { provider: 'cloud', model: 'claude-sonnet-4-5' },
            vision: { provider: 'local', model: 'llava:latest' },
          },
        },
      });
      assert.equal(cfg1.status, 200, cfg1.text);

      const inst = await hub.installApp(adminToken, {
        'manifest.json': makeManifest({
          id: 'journal-ai',
          display_name: 'Journal AI',
          permissions: ['ai:use'],
          ai: { default_local_only: true, tiers: ['smart'] },
        }),
      });
      assert.equal(inst.status, 200, inst.text);
      const { token: appToken } = await hub.issueAppToken(adminToken, 'journal-ai');

      // 1. Blocked while smart routes to cloud
      const blocked = await hub.json('/v1/ai:generate', {
        method: 'POST',
        token: appToken,
        body: { tier: 'smart', prompt: 'Private reflection' },
      });
      assert.equal(blocked.status, 403, blocked.text);
      assert.ok(blocked.data?.code === 'local_only_required' || /local[_ -]?only/i.test(blocked.text));
      assert.equal(anthropic.requests.length, 0);

      // 2. Admin switches smart tier to local
      const cfg2 = await hub.json('/v1/homestead/ai-settings', {
        method: 'PATCH',
        token: adminToken,
        body: {
          tiers: {
            fast: { provider: 'local', model: 'llama3.2:latest' },
            smart: { provider: 'local', model: 'llama3.2:latest' },
            vision: { provider: 'local', model: 'llava:latest' },
          },
        },
      });
      assert.equal(cfg2.status, 200, cfg2.text);

      // 3. Retry identical call now succeeds locally
      const allowed = await hub.json('/v1/ai:generate', {
        method: 'POST',
        token: appToken,
        body: { tier: 'smart', prompt: 'Private reflection' },
      });
      assert.equal(allowed.status, 200, allowed.text);
      assert.equal(allowed.data.provider_kind, 'local');
      assert.equal(ollama.requests.length, 1);
      assert.equal(anthropic.requests.length, 0);

      // 4. Daily usage counts ONLY the allowed call
      const pol = await hub.json('/v1/apps/journal-ai/ai-policy', { token: adminToken });
      assert.equal(pol.status, 200, pol.text);
      assert.equal(pol.data.usage_today.call_count, 1);

      // 5. ai_access_log records both blocked & ok outcomes and never raw prompt text
      const rows = hub.readSqliteRows('SELECT * FROM ai_access_log WHERE actor = ?', ['apps/journal-ai']);
      const outcomes = new Set(rows.map((r) => r.outcome));
      assert.ok(outcomes.has('local_only_blocked'), `missing local_only_blocked in ${JSON.stringify(rows)}`);
      assert.ok(outcomes.has('ok'), `missing ok in ${JSON.stringify(rows)}`);
      assert.equal(JSON.stringify(rows).includes('Private reflection'), false);
    } finally {
      if (hub) await hub.stop();
      if (anthropic) await anthropic.close();
      if (ollama) await ollama.close();
    }
  });

  // 24. T3-AI-2: Sandbox stub vs live + MCP sandbox_install & sandbox_run_handler + Household Blob Isolation
  it('24. T3-AI-2: Sandbox stub vs live via MCP sandbox_install & sandbox_run_handler isolates parent household blobs', async () => {
    let hub = null;
    let ollama = null;
    try {
      ollama = await startMockOpenAiServer({
        defaultReply: { json: { merchant: 'Local Bakery', total: 12.75 } },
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

      // Real household blob on parent hub
      const householdBlob = await hub.uploadBlob(adminToken, TINY_PNG_BUFFER, {
        contentType: 'image/png',
      });
      assert.equal(householdBlob.status, 200, householdBlob.text);

      // Create stub & live sandboxes via HTTP to obtain sandbox-scoped tokens
      const sbStub = await hub.json('/v1/sandboxes', {
        method: 'POST',
        token: adminToken,
        body: { copy_apps: false, sample_data: false, ai_mode: 'stub' },
      });
      assert.equal(sbStub.status, 200, sbStub.text);
      assert.equal(sbStub.data.ai_mode, 'stub');

      const sbLive = await hub.json('/v1/sandboxes', {
        method: 'POST',
        token: adminToken,
        body: { copy_apps: false, sample_data: false, ai_mode: 'live' },
      });
      assert.equal(sbLive.status, 200, sbLive.text);
      assert.equal(sbLive.data.ai_mode, 'live');

      // Upload sandbox-local PNG blobs into each sandbox
      const stubBlobRes = await hub.request(`/sandboxes/${sbStub.data.id}/v1/blobs`, {
        method: 'POST',
        token: sbStub.data.token,
        headers: { 'Content-Type': 'image/png' },
        rawBody: TINY_PNG_BUFFER,
      });
      assert.equal(stubBlobRes.status, 200, stubBlobRes.text);
      const stubBlobPath = stubBlobRes.json.path;

      const liveBlobRes = await hub.request(`/sandboxes/${sbLive.data.id}/v1/blobs`, {
        method: 'POST',
        token: sbLive.data.token,
        headers: { 'Content-Type': 'image/png' },
        rawBody: Buffer.concat([TINY_PNG_BUFFER, Buffer.from([7])]),
      });
      assert.equal(liveBlobRes.status, 200, liveBlobRes.text);
      const liveBlobPath = liveBlobRes.json.path;

      // Plain UTF-8 bundle for MCP sandbox_install
      const ocrFiles = {
        'manifest.json': makeManifest({
          id: 'receipt-ocr',
          display_name: 'Receipt OCR',
          permissions: ['ai:use', 'ai:vision', 'blobs:read'],
          handlers: [
            { id: 'ocr', file: 'handlers/ocr.js', from_pages: true },
          ],
        }),
        'handlers/ocr.js': `function run(event) {
          return homestead.ai.extract({
            prompt: 'Extract receipt merchant and total',
            blobs: [event.input.blob],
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
        }`,
      };

      const instStub = await hub.mcpCallTool(adminToken, 'sandbox_install', {
        sandbox: sbStub.data.id,
        files: ocrFiles,
      });
      assert.equal(instStub.ok, true, instStub.rawText);

      const instLive = await hub.mcpCallTool(adminToken, 'sandbox_install', {
        sandbox: sbLive.data.id,
        files: ocrFiles,
      });
      assert.equal(instLive.ok, true, instLive.rawText);

      // 1. Stub sandbox returns deterministic schema-conforming data with 0 network calls
      const runStub = await hub.mcpCallTool(adminToken, 'sandbox_run_handler', {
        sandbox: sbStub.data.id,
        app: 'receipt-ocr',
        handler: 'ocr',
        input: { blob: stubBlobPath },
      });
      assert.equal(runStub.ok, true, runStub.rawText);
      assert.equal(runStub.parsed?.status, 'succeeded', runStub.rawText);
      assert.equal(typeof runStub.parsed?.result?.data?.merchant, 'string');
      assert.equal(typeof runStub.parsed?.result?.data?.total, 'number');
      assert.equal(ollama.requests.length, 0);

      // 2. Live sandbox extracts from sandbox-local blob via parent provider
      const runLive = await hub.mcpCallTool(adminToken, 'sandbox_run_handler', {
        sandbox: sbLive.data.id,
        app: 'receipt-ocr',
        handler: 'ocr',
        input: { blob: liveBlobPath },
      });
      assert.equal(runLive.ok, true, runLive.rawText);
      assert.equal(runLive.parsed?.status, 'succeeded', runLive.rawText);
      assert.equal(runLive.parsed?.result?.data?.merchant, 'Local Bakery');
      assert.equal(runLive.parsed?.result?.data?.total, 12.75);
      assert.equal(ollama.requests.length, 1);

      // 3. Parent household blob MUST be rejected inside live sandbox (strict isolation)
      const runLeak = await hub.mcpCallTool(adminToken, 'sandbox_run_handler', {
        sandbox: sbLive.data.id,
        app: 'receipt-ocr',
        handler: 'ocr',
        input: { blob: householdBlob.path },
      });
      assert.ok(
        !runLeak.ok || runLeak.parsed?.status === 'failed',
        `sandbox must reject parent household blob, got: ${runLeak.rawText}`,
      );
      assert.equal(ollama.requests.length, 1, 'household blob must NEVER be sent to AI provider from sandbox');
    } finally {
      if (hub) await hub.stop();
      if (ollama) await ollama.close();
    }
  });

  // 25. T3-AI-3: Steward Duplicate Merge Wording Routed Through Shared AiService (fast) + off Fallback
  it('25. T3-AI-3: Steward duplicate merge wording routes through shared AiService fast tier and falls back gracefully when AI is off', async () => {
    let hub = null;
    let ollama = null;
    try {
      const customWording = 'These two Jamie Chen entries look like the same person.';
      ollama = await startMockOpenAiServer({ defaultReply: { content: customWording } });
      hub = await startHub();
      const { token: adminToken } = await hub.setup();

      // Register dynamic contacts collection
      const regCol = await hub.json('/v1/types', {
        method: 'POST',
        token: adminToken,
        body: {
          name: 'contacts',
          fields: [
            { name: 'name', kind: 'string', required: true },
            { name: 'email', kind: 'string' },
          ],
        },
      });
      assert.equal(regCol.status, 200, regCol.text);

      // Duplicate Pair 1
      assert.equal(
        (await hub.json('/v1/contacts', {
          method: 'POST',
          token: adminToken,
          body: { name: 'Jamie Chen', email: 'jamie@example.com' },
        })).status,
        200,
      );
      assert.equal(
        (await hub.json('/v1/contacts', {
          method: 'POST',
          token: adminToken,
          body: { name: 'jamie chen', email: 'jamie@example.com' },
        })).status,
        200,
      );

      // Configure AiService fast tier ONLY (legacy steward-settings.model remains off)
      const cfg = await hub.json('/v1/homestead/ai-settings', {
        method: 'PATCH',
        token: adminToken,
        body: {
          mode: 'local',
          local_provider: { kind: 'ollama', base_url: ollama.url },
          tiers: {
            fast: { provider: 'local', model: 'llama3.2:latest' },
            smart: { provider: 'off', model: '' },
            vision: { provider: 'off', model: '' },
          },
        },
      });
      assert.equal(cfg.status, 200, cfg.text);

      const run1 = await hub.json('/v1/homestead:runSteward', {
        method: 'POST',
        token: adminToken,
        body: {},
      });
      assert.equal(run1.status, 200, run1.text);
      assert.ok(run1.data.duplicates_found >= 1, run1.text);
      assert.ok(Array.isArray(run1.data.proposed) && run1.data.proposed.length >= 1, run1.text);
      assert.ok(ollama.requests.length >= 1, 'Steward must invoke shared AiService fast tier');

      const prop1 = await hub.json(`/v1/${run1.data.proposed[0]}`, { token: adminToken });
      assert.equal(prop1.status, 200, prop1.text);
      assert.ok(
        String(prop1.data.summary || '').includes(customWording),
        `expected Steward proposal summary to include AI wording, got: ${prop1.text}`,
      );

      // Switch AI to off and verify Steward falls back cleanly to deterministic summary
      const offCfg = await hub.json('/v1/homestead/ai-settings', {
        method: 'PATCH',
        token: adminToken,
        body: { mode: 'off' },
      });
      assert.equal(offCfg.status, 200, offCfg.text);
      const reqCountBeforeOff = ollama.requests.length;

      assert.equal(
        (await hub.json('/v1/contacts', {
          method: 'POST',
          token: adminToken,
          body: { name: 'Morgan Diaz', email: 'morgan@example.com' },
        })).status,
        200,
      );
      assert.equal(
        (await hub.json('/v1/contacts', {
          method: 'POST',
          token: adminToken,
          body: { name: 'morgan diaz', email: 'morgan@example.com' },
        })).status,
        200,
      );

      const run2 = await hub.json('/v1/homestead:runSteward', {
        method: 'POST',
        token: adminToken,
        body: {},
      });
      assert.equal(run2.status, 200, run2.text);
      assert.ok(Array.isArray(run2.data.proposed) && run2.data.proposed.length >= 1, run2.text);
      assert.equal(ollama.requests.length, reqCountBeforeOff);
      const prop2 = await hub.json(`/v1/${run2.data.proposed[0]}`, { token: adminToken });
      assert.equal(prop2.status, 200, prop2.text);
      assert.ok(String(prop2.data.summary || '').length > 0);
    } finally {
      if (hub) await hub.stop();
      if (ollama) await ollama.close();
    }
  });

  // 26. T3-AI-4: examples/grocery-list via Mock Registry -> AI off -> AI on -> :undoChanges
  it('26. T3-AI-4: examples/grocery-list installed from mock registry degrades with AI off, auto-categorizes with AI on, and reverts via :undoChanges', async () => {
    let hub1 = null;
    let hub2 = null;
    let mockReg = null;
    let ollama = null;
    let tmpDir = null;
    try {
      const groceryDir = path.join(REPO_ROOT, 'examples/grocery-list');
      const groceryFiles = readDirFiles(groceryDir);
      const manifest = JSON.parse(groceryFiles['manifest.json']);
      const sha = computeBundleSha256(groceryFiles);
      const commit = 'a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2';

      const tarEntries = {};
      for (const [rel, content] of Object.entries(groceryFiles)) {
        tarEntries[`homestead-${commit}/${rel}`] = content;
      }
      const tarGz = buildTarGz(tarEntries);

      mockReg = await startMockRegistryServer({
        index: {
          apps: [
            {
              id: manifest.id,
              kind: 'bundle',
              display_name: manifest.display_name,
              summary: manifest.description || 'Shared family grocery list',
              author: 'homestead',
              category: 'home',
              tags: ['groceries'],
              version: manifest.version,
              source: { github: 'mock/homestead', commit, path: '.' },
              bundle_sha256: sha,
              permissions: manifest.permissions || [],
              collections: (manifest.collections || []).map((c) => c.name),
            },
          ],
          advisories: [],
        },
        tarballs: {
          [`/tar.gz/${commit}`]: tarGz,
          [`/${commit}.tar.gz`]: tarGz,
          [`/tarball/${commit}`]: tarGz,
        },
      });
      ollama = await startMockOpenAiServer({ handler: makeProduceClassifyHandler() });

      tmpDir = makeTempDir('homestead-t3-ai-4-');
      const dbPath = path.join(tmpDir, 'homestead.db');
      hub1 = await startHub({ tmpDir, dbPath, keepDir: true });
      await hub1.setup({ homestead_name: 'Registry AI Family' });
      await hub1.stop();
      hub1 = null;

      setSqliteSetting(dbPath, 'registry_api_base', mockReg.url);

      hub2 = await startHub({ tmpDir, dbPath, keepDir: true });
      const { token: adminToken } = await hub2.localSignIn('people/alex');

      const regCfg = await hub2.json('/v1/homestead/registry-settings', {
        method: 'PATCH',
        token: adminToken,
        body: { sources: ['mock/homestead'] },
      });
      assert.equal(regCfg.status, 200, regCfg.text);

      const cat = await hub2.json('/v1/registry', { token: adminToken });
      assert.equal(cat.status, 200, cat.text);
      assert.ok(mockReg.requests.some((r) => String(r.url || '').includes('index.json')));

      const inst = await hub2.json('/v1/registry/grocery-list:install', {
        method: 'POST',
        token: adminToken,
        body: {},
      });
      assert.equal(inst.status, 200, inst.text);
      assert.ok(mockReg.requests.some((r) => String(r.url || '').includes(commit)));

      // 1. With AI off, creating an item succeeds cleanly
      const item1 = await hub2.json('/v1/grocery_items', {
        method: 'POST',
        token: adminToken,
        body: { item: 'Toothpaste' },
      });
      assert.equal(item1.status, 200, item1.text);

      // 2. Enable local AI on fast tier and create item2 without aisle
      const aiCfg = await hub2.json('/v1/homestead/ai-settings', {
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
      assert.equal(aiCfg.status, 200, aiCfg.text);

      const item2 = await hub2.json('/v1/grocery_items', {
        method: 'POST',
        token: adminToken,
        body: { item: 'Fresh Basil' },
      });
      assert.equal(item2.status, 200, item2.text);

      const categorized = await waitFor(
        async () => {
          const rec = await hub2.json(`/v1/grocery_items/${item2.data.id}`, { token: adminToken });
          if (rec.status === 200 && typeof rec.data?.aisle === 'string' && /produce/i.test(rec.data.aisle)) {
            return rec.data;
          }
          return null;
        },
        { timeoutMs: 8000, label: 'grocery-list AI auto-categorization of Fresh Basil' },
      );
      assert.match(categorized.aisle, /produce/i);

      // 3. Dry-run and execute 1-click :undoChanges to revert grocery-list's AI edit
      const dryUndo = await hub2.json('/v1/apps/grocery-list:undoChanges', {
        method: 'POST',
        token: adminToken,
        body: { dry_run: true },
      });
      assert.equal(dryUndo.status, 200, dryUndo.text);
      assert.ok(dryUndo.data.restored >= 1, dryUndo.text);

      const execUndo = await hub2.json('/v1/apps/grocery-list:undoChanges', {
        method: 'POST',
        token: adminToken,
        body: { dry_run: false },
      });
      assert.equal(execUndo.status, 200, execUndo.text);
      assert.ok(execUndo.data.restored >= 1, execUndo.text);

      const afterUndo = await hub2.json(`/v1/grocery_items/${item2.data.id}`, { token: adminToken });
      assert.equal(afterUndo.status, 200, afterUndo.text);
      assert.equal(afterUndo.data.item, 'Fresh Basil');
      assert.ok(
        afterUndo.data.aisle === undefined || afterUndo.data.aisle === null || afterUndo.data.aisle === '',
        `expected aisle reverted after undo, got: ${JSON.stringify(afterUndo.data)}`,
      );
    } finally {
      if (hub2) await hub2.stop();
      if (hub1) await hub1.stop();
      if (ollama) await ollama.close();
      if (mockReg) await mockReg.close();
      if (tmpDir) cleanupDir(tmpDir);
    }
  });
});
