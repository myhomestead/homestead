// Tier 4: Real-World Multi-Subsystem Household E2E Scenarios (8 comprehensive workflows across Tasks 01–16).
// Every scenario runs end-to-end from cold startHub() across 5+ subsystems with isolated
// temp dirs, ephemeral ports, and unconditional teardown.

import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { describe, it } from 'node:test';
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
  findHubCopyViolations,
  findTrustBadgeViolations,
  makeTempDir,
  probeMdnsService,
  readDirFiles,
  runCli,
  sleep,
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
      id: 'scenario-app',
      display_name: 'Scenario App',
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

describe('Tier 4 — Real-World Family Household E2E Scenarios', () => {
  // =========================================================================
  // Scenario 1: New Family Onboarding, First Apps & Cloud Backup Lifecycle
  // =========================================================================
  it('Scenario 1: New family onboarding, invites, registry installs, weekly digest, Dropbox cloud backup/verify & full restore into fresh Homestead', async () => {
    let fakeHome = null;
    let hub1 = null;
    let hub2 = null;

    try {
      fakeHome = makeTempDir('homestead-s1-home-');
      fs.mkdirSync(path.join(fakeHome, 'Dropbox'), { recursive: true });

      // 1. Brand-new Homestead setup for admin Alex
      hub1 = await startHub({ homeDir: fakeHome });
      const setup = await hub1.setup({
        homestead_name: 'Rivera Homestead',
        admin_id: 'alex',
        display_name: 'Alex',
      });
      const alexToken = setup.token;

      // Verify fresh Homestead starts with ONLY `people`
      const initTypes = await hub1.json('/v1/types', { token: alexToken });
      assert.equal(initTypes.status, 200, initTypes.text);
      assert.deepEqual(
        initTypes.data.results.map((c) => c.name),
        ['people'],
      );

      // 2. Invite family member Maya and claim her device token
      const maya = await hub1.createPersonAndClaim(alexToken, {
        id: 'maya',
        display_name: 'Maya',
        role: 'member',
        device_name: 'Maya iPhone',
      });
      assert.equal(maya.principal, 'people/maya');

      // 3. Detect Dropbox cloud folder WITHOUT pre-creating `Homestead Backups`
      const backupSettings = await hub1.json('/v1/homestead/backup-settings', {
        token: alexToken,
      });
      assert.equal(backupSettings.status, 200, backupSettings.text);
      const dropboxTarget = path.join(fakeHome, 'Dropbox', 'Homestead Backups');
      assert.ok(
        (backupSettings.data.suggested_folders || []).some((f) => f.path === dropboxTarget),
        `expected Dropbox suggestion in ${backupSettings.text}`,
      );
      assert.equal(
        fs.existsSync(dropboxTarget),
        false,
        'GET backup-settings must never pre-create Homestead Backups subdir',
      );

      // Configure Dropbox backup folder -> leaf dir created cleanly
      const configured = await hub1.json('/v1/homestead/backup-settings', {
        method: 'PATCH',
        token: alexToken,
        body: { folder: dropboxTarget, enabled: true, keep: 14 },
      });
      assert.equal(configured.status, 200, configured.text);
      assert.equal(configured.data.folder, dropboxTarget);
      assert.equal(fs.existsSync(dropboxTarget), true);

      // Create emergency recovery key
      const rk = await hub1.json('/v1/homestead:createRecoveryKey', {
        method: 'POST',
        token: alexToken,
        body: {},
      });
      assert.equal(rk.status, 200, rk.text);
      const recoveryKey = rk.data.recovery_key;
      assert.ok(recoveryKey.length >= 20);

      // 4. Install `grocery-list` & `weekly-digest` from Hub Registry API
      const glInst = await hub1.json('/v1/registry/grocery-list:install', {
        method: 'POST',
        token: alexToken,
        body: {},
      });
      assert.equal(glInst.status, 200, glInst.text);

      const wdInst = await hub1.json('/v1/registry/weekly-digest:install', {
        method: 'POST',
        token: alexToken,
        body: {},
      });
      assert.equal(wdInst.status, 200, wdInst.text);

      const postInstallTypes = await hub1.json('/v1/types', { token: alexToken });
      const typeNames = postInstallTypes.data.results.map((c) => c.name);
      for (const expected of ['people', 'grocery_items', 'events', 'tasks', 'photos']) {
        assert.ok(typeNames.includes(expected), `missing ${expected} in ${JSON.stringify(typeNames)}`);
      }

      // 5. Add family records & run weekly-digest `send` handler
      const milk = await hub1.json('/v1/grocery_items', {
        method: 'POST',
        token: maya.token,
        body: { item: 'Oat Milk', aisle: 'Dairy', quantity: '2', checked: false },
      });
      assert.equal(milk.status, 200, milk.text);

      const tomorrowIso = new Date(Date.now() + 24 * 3600 * 1000).toISOString();
      const hourAgoIso = new Date(Date.now() - 3600 * 1000).toISOString();

      const ev = await hub1.json('/v1/events', {
        method: 'POST',
        token: alexToken,
        body: { title: 'Family Picnic', start_time: tomorrowIso },
      });
      assert.equal(ev.status, 200, ev.text);

      const task = await hub1.json('/v1/tasks', {
        method: 'POST',
        token: alexToken,
        body: { title: 'Pack picnic blanket', done: true, complete_time: hourAgoIso },
      });
      assert.equal(task.status, 200, task.text);

      const wdState = await hub1.json('/v1/apps/weekly-digest/state', {
        method: 'PATCH',
        token: alexToken,
        body: { values: { recipients: ['people/maya'] } },
      });
      assert.equal(wdState.status, 200, wdState.text);

      const runDigest = await hub1.json('/v1/apps/weekly-digest:runHandler', {
        method: 'POST',
        token: alexToken,
        body: { handler: 'send' },
      });
      assert.equal(runDigest.status, 200, runDigest.text);
      assert.equal(runDigest.data.status, 'succeeded', runDigest.text);
      assert.equal(runDigest.data.result.sent, true);
      assert.equal(runDigest.data.result.events, 1);
      assert.equal(runDigest.data.result.done, 1);

      // 6. Create encrypted backup in mocked Dropbox & verify both header-only and full decrypted
      const bk = await hub1.json('/v1/homestead:backup', {
        method: 'POST',
        token: alexToken,
        body: {},
      });
      assert.equal(bk.status, 200, bk.text);
      assert.equal(fs.existsSync(path.join(dropboxTarget, bk.data.name)), true);

      const verifyHeader = await hub1.json('/v1/homestead:verifyBackup', {
        method: 'POST',
        token: alexToken,
        body: {},
      });
      assert.equal(verifyHeader.status, 200, verifyHeader.text);
      assert.equal(verifyHeader.data.ok, true);
      assert.equal(verifyHeader.data.decrypted_ok, false);

      const verifyFull = await hub1.json('/v1/homestead:verifyBackup', {
        method: 'POST',
        token: alexToken,
        body: { recovery_key: recoveryKey },
      });
      assert.equal(verifyFull.status, 200, verifyFull.text);
      assert.equal(verifyFull.data.ok, true);
      assert.equal(verifyFull.data.decrypted_ok, true);

      const backupBytes = await hub1.request(
        `/v1/backups/${encodeURIComponent(bk.data.name)}:download`,
        { token: alexToken },
      );
      assert.equal(backupBytes.status, 200);

      // 7. Restore into a brand-new second homestead-hub instance via POST /v1/homestead:restore
      hub2 = await startHub();
      const restored = await hub2.request('/v1/homestead:restore', {
        method: 'POST',
        headers: {
          'X-Setup-Code': hub2.setupCode,
          'X-Recovery-Key': recoveryKey,
          'Content-Type': 'application/octet-stream',
        },
        rawBody: backupBytes.body,
      });
      assert.equal(restored.status, 200, restored.text);

      // Sign in on restored hub using recovery key!
      const recoverSession = await hub2.json('/v1/sessions:recover', {
        method: 'POST',
        body: { recovery_key: recoveryKey },
      });
      assert.equal(recoverSession.status, 200, recoverSession.text);
      const token2 = recoverSession.data.token;

      // Verify people, collections, apps, and records all match
      const people2 = await hub2.json('/v1/people', { token: token2 });
      const personIds = people2.data.results.map((p) => p.id).sort();
      assert.deepEqual(personIds, ['alex', 'maya']);

      const types2 = await hub2.json('/v1/types', { token: token2 });
      for (const expected of ['people', 'grocery_items', 'events', 'tasks', 'photos']) {
        assert.ok(types2.data.results.some((c) => c.name === expected));
      }

      const apps2 = await hub2.json('/v1/apps', { token: token2 });
      const appIds2 = apps2.data.results.map((a) => a.id);
      assert.ok(appIds2.includes('grocery-list'));
      assert.ok(appIds2.includes('weekly-digest'));

      const groceries2 = await hub2.json('/v1/grocery_items', { token: token2 });
      assert.ok(groceries2.data.results.some((g) => g.item === 'Oat Milk'));
      const events2 = await hub2.json('/v1/events', { token: token2 });
      assert.ok(events2.data.results.some((e) => e.title === 'Family Picnic'));
      const tasks2 = await hub2.json('/v1/tasks', { token: token2 });
      assert.ok(tasks2.data.results.some((t) => t.title === 'Pack picnic blanket'));
    } finally {
      if (hub2) await hub2.stop();
      if (hub1) await hub1.stop();
      if (fakeHome) cleanupDir(fakeHome);
    }
  });

  // =========================================================================
  // Scenario 2: Multi-App Kitchen & Chores Meshing
  // =========================================================================
  it('Scenario 2: Multi-app Kitchen & Chores meshing (Meal Planner + Grocery List + Task Board + Chore Tracker + Reactive Bridge + live SDK watch)', async () => {
    const hub = await startHub();
    try {
      const adminToken = (await hub.setup({ homestead_name: 'Kitchen Chores Home' })).token;

      // 1. Install Meal Planner (`meal_plans`)
      const mpInst = await hub.installApp(adminToken, {
        'manifest.json': makeManifest({
          id: 'meal-planner',
          display_name: 'Meal Planner',
          permissions: ['meal_plans:write'],
          collections: [
            {
              name: 'meal_plans',
              type_name: 'meal_plan',
              fields: [
                { name: 'dish', kind: 'string', required: true },
                { name: 'main_ingredient', kind: 'string', required: true },
              ],
            },
          ],
          pages: { entry: 'index.html' },
        }),
        'index.html': '<!doctype html><html><body>Meal Planner</body></html>',
      });
      assert.equal(mpInst.status, 200, mpInst.text);

      // 2. Install Grocery List (`grocery_items`)
      const glInst = await hub.json('/v1/apps:installExample', {
        method: 'POST',
        token: adminToken,
        body: { id: 'grocery-list' },
      });
      assert.equal(glInst.status, 200, glInst.text);

      // 3. Install Task Board (`tasks`)
      const tbInst = await hub.installApp(adminToken, {
        'manifest.json': makeManifest({
          id: 'task-board',
          display_name: 'Task Board',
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
        'index.html': '<!doctype html><html><body>Task Board</body></html>',
      });
      assert.equal(tbInst.status, 200, tbInst.text);

      // 4. Install Chore Tracker (`chores` bound to `tasks` with filter + defaults + field_map)
      const ctInst = await hub.installApp(
        adminToken,
        {
          'manifest.json': makeManifest({
            id: 'chore-tracker',
            display_name: 'Chore Tracker',
            permissions: ['chores:write'],
            extensions: ['chore_tracker'],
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
          'index.html': '<!doctype html><html><body>Chore Tracker</body></html>',
        },
        {
          chores: collectionResolutions.bindExisting({
            target_collection: 'tasks',
            filter: 'list == "Chores"',
            defaults: { list: 'Chores' },
            field_map: {
              label: 'title',
              completed: 'done',
              points: 'ext.chore_tracker.points',
            },
          }),
        },
      );
      assert.equal(ctInst.status, 200, ctInst.text);

      // 5. Install Reactive Bridge (`meal_plans` -> `grocery_items` via homestead.links)
      const brInst = await hub.installApp(adminToken, {
        'manifest.json': makeManifest({
          id: 'kitchen-bridge',
          display_name: 'Kitchen Bridge',
          permissions: ['meal_plans:read', 'grocery_items:write'],
          handlers: [
            {
              id: 'sync-ingredients',
              file: 'handlers/bridge.js',
              triggers: [{ collection: 'meal_plans', on: ['create'] }],
            },
            {
              id: 'inspect-links',
              file: 'handlers/inspect.js',
              from_pages: true,
            },
          ],
        }),
        'handlers/bridge.js': `
function run(event) {
  const existing = homestead.links.list(event.path, { relation: 'requires_grocery' });
  if (existing.length > 0) return;
  const g = homestead.records.create('grocery_items', {
    item: event.record.main_ingredient,
    aisle: 'Meal Plan',
    checked: false
  });
  homestead.links.create(event.path, 'requires_grocery', g.path);
}
`,
        'handlers/inspect.js': `
function run(event) {
  return { links: homestead.links.list(event.input.path, { relation: 'requires_grocery' }) };
}
`,
      });
      assert.equal(brInst.status, 200, brInst.text);

      // Mint page & app tokens and subscribe via real sdk/js/homestead.js
      const glPageTok = (await hub.authorizePage(adminToken, 'grocery-list', '/index.html')).token;
      const ctPageTok = (await hub.authorizePage(adminToken, 'chore-tracker', '/index.html')).token;
      const tbToken = (await hub.issueAppToken(adminToken, 'task-board')).token;
      const mpToken = (await hub.issueAppToken(adminToken, 'meal-planner')).token;

      const { connect } = await import(SDK_MODULE_URL);
      const hsGroceries = await connect(hub.sdkOptions('grocery-list', glPageTok));
      const hsChores = await connect(hub.sdkOptions('chore-tracker', ctPageTok));

      const curG = await hub.json('/v1/changes', { token: glPageTok });
      assert.equal(curG.status, 200, curG.text);
      const curC = await hub.json('/v1/changes', { token: ctPageTok });
      assert.equal(curC.status, 200, curC.text);

      const groceryEvents = [];
      const choreEvents = [];
      let unsubG = null;
      let unsubC = null;

      try {
        unsubG = hsGroceries.records.watch(
          'grocery_items',
          (ev) => groceryEvents.push(ev),
          { since: curG.data.next_cursor },
        );
        unsubC = hsChores.records.watch(
          'chores',
          (ev) => choreEvents.push(ev),
          { since: curC.data.next_cursor },
        );

        // 6. Meal Planner creates a meal -> Bridge creates linked grocery item -> Grocery List watch sees it
        const meal = await hub.json('/v1/meal_plans', {
          method: 'POST',
          token: mpToken,
          body: { dish: 'Lasagna', main_ingredient: 'Ricotta Cheese' },
        });
        assert.equal(meal.status, 200, meal.text);

        const gUpsert = await waitFor(
          () =>
            groceryEvents.find(
              (e) => e.op === 'upsert' && e.record?.item === 'Ricotta Cheese',
            ),
          { timeoutMs: 8000, label: 'grocery_items watch receives bridge item' },
        );
        assert.equal(gUpsert.record.aisle, 'Meal Plan');

        // Verify homestead.links persisted the link and zero duplicate explosion occurred
        const linkCheck = await hub.json('/v1/apps/kitchen-bridge:runHandler', {
          method: 'POST',
          token: adminToken,
          body: { handler: 'inspect-links', input: { path: meal.data.path } },
        });
        assert.equal(linkCheck.status, 200, linkCheck.text);
        assert.equal(linkCheck.data.status, 'succeeded');
        assert.equal(linkCheck.data.result.links.length, 1);

        await sleep(250);
        const allGroceries = await hsGroceries.records.listAll('grocery_items');
        assert.equal(allGroceries.filter((g) => g.item === 'Ricotta Cheese').length, 1);

        // 7. Chore Tracker creates a chore -> Task Board marks done: true -> watch receives projected completed: true
        const chore = await hsChores.records.create('chores', {
          label: 'Vacuum living room',
          completed: false,
          points: 20,
        });
        assert.equal(chore.label, 'Vacuum living room');

        const cursorBeforeMove = (await hub.json('/v1/changes', { token: ctPageTok })).data
          .next_cursor;

        const markDone = await hub.json(`/v1/tasks/${chore.id}`, {
          method: 'PATCH',
          token: tbToken,
          body: { done: true },
        });
        assert.equal(markDone.status, 200, markDone.text);

        await waitFor(
          () =>
            choreEvents.find(
              (e) =>
                e.op === 'upsert' &&
                e.path === `chores/${chore.id}` &&
                e.record?.completed === true,
            ),
          { timeoutMs: 8000, label: 'chores watch receives projected completed: true' },
        );

        // 8. Task Board reclassifies task to list: "Groceries" -> Chore Tracker gets remove + 404
        const moveList = await hub.json(`/v1/tasks/${chore.id}`, {
          method: 'PATCH',
          token: tbToken,
          body: { list: 'Groceries' },
        });
        assert.equal(moveList.status, 200, moveList.text);

        await waitFor(
          () => choreEvents.find((e) => e.op === 'remove' && e.path === `chores/${chore.id}`),
          { timeoutMs: 8000, label: 'chores watch receives remove on filter exit' },
        );

        const changesDelta = await hub.json(`/v1/changes?since=${cursorBeforeMove}`, {
          token: ctPageTok,
        });
        assert.ok(
          changesDelta.data.results.some(
            (c) => c.op === 'remove' && c.path === `chores/${chore.id}`,
          ),
        );

        const directGet = await hub.json(`/v1/chores/${chore.id}`, { token: ctPageTok });
        assert.equal(directGet.status, 404);
      } finally {
        if (unsubG) unsubG();
        if (unsubC) unsubC();
      }
    } finally {
      await hub.stop();
    }
  });

  // =========================================================================
  // Scenario 3: Native Phone App Schema Evolution Across Mixed-Version Devices
  // =========================================================================
  it('Scenario 3: Zero-website native phone app handshake, Share approval, blobs/state, v1->v2 additive mixed-version sync, and Tier 2 breaking v3 proposal + agent_task', async () => {
    const hub = await startHub();
    try {
      const alexToken = (await hub.setup({ homestead_name: 'Mixed Devices Home' })).token;
      const maya = await hub.createPersonAndClaim(alexToken, {
        id: 'maya',
        display_name: 'Maya',
        role: 'member',
      });

      // Existing household collection `pantry_items`
      const reg = await hub.json('/v1/types', {
        method: 'POST',
        token: alexToken,
        body: {
          name: 'pantry_items',
          type_name: 'pantry_item',
          description: 'Food items stored in the kitchen pantry',
          fields: [
            { name: 'item', kind: 'string', required: true },
            { name: 'status', kind: 'enum', values: ['stocked', 'low'], required: false },
            { name: 'photo', kind: 'reference', collection: 'blobs', required: false },
          ],
        },
      });
      assert.equal(reg.status, 200, reg.text);

      const v1Schema = [
        {
          name: 'pantry',
          type_name: 'pantry_entry',
          description: 'Kitchen pantry stock',
          fields: [
            { name: 'item', kind: 'string', required: true },
            { name: 'status', kind: 'enum', values: ['stocked', 'low'], required: false },
            { name: 'photo', kind: 'reference', collection: 'blobs', required: false },
          ],
        },
      ];
      const v2Schema = [
        {
          name: 'pantry',
          type_name: 'pantry_entry',
          description: 'Kitchen pantry stock',
          fields: [
            { name: 'item', kind: 'string', required: true },
            { name: 'status', kind: 'enum', values: ['stocked', 'low', 'empty'], required: false },
            { name: 'photo', kind: 'reference', collection: 'blobs', required: false },
            { name: 'aisle_note', kind: 'string', required: false },
          ],
        },
      ];
      const v3BreakingSchema = [
        {
          name: 'pantry',
          type_name: 'pantry_entry',
          description: 'Kitchen pantry stock',
          fields: [
            { name: 'item', kind: 'string', required: true },
            { name: 'status', kind: 'number', required: false }, // breaking enum -> number
            { name: 'photo', kind: 'reference', collection: 'blobs', required: false },
            { name: 'aisle_note', kind: 'string', required: false },
          ],
        },
      ];

      // 1. Member Maya connects zero-website native phone app via OAuth PKCE
      const phone = await hub.oauthFlow({
        clientName: 'PantrySnap',
        redirectUri: 'app.pantrysnap:/oauth',
        scope: 'pantry:write blobs:write',
        schemaVersion: 1,
        collections: v1Schema,
        approverToken: maya.token,
        stopBeforeAdminApprove: true,
      });

      // Verify pending household approval
      const sessPending = await hub.json('/v1/sessions/current', { token: phone.accessToken });
      assert.equal(sessPending.status, 200);
      assert.equal(sessPending.data.household_approval?.state, 'pending');

      // 2. Admin Alex inspects overlap_suggestions and approves with Share (BindExisting)
      const approvals = await hub.json('/v1/app-approvals', { token: alexToken });
      const pending = approvals.data.results.find((a) => a.client_id === phone.clientId);
      assert.ok(pending, approvals.text);
      assert.ok(
        (pending.overlap_suggestions || []).some((s) => s.target_collection === 'pantry_items'),
        `expected overlap suggestion for pantry_items in ${JSON.stringify(pending.overlap_suggestions)}`,
      );

      const appApprove = await hub.json(`/v1/app-approvals/${pending.app_key}:approve`, {
        method: 'POST',
        token: alexToken,
        body: {
          collection_resolutions: {
            pantry: collectionResolutions.bindExisting({
              target_collection: 'pantry_items',
              field_map: {},
            }),
          },
        },
      });
      assert.equal(appApprove.status, 200, appApprove.text);

      // 3. Phone A (v1) uploads receipt photo blob, writes app_state, and creates item at v1
      const blob = await hub.json('/v1/blobs', {
        method: 'POST',
        token: phone.accessToken,
        headers: { 'Content-Type': 'image/jpeg' },
        rawBody: Buffer.from([0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10]),
      });
      assert.equal(blob.status, 200, blob.text);

      const st = await hub.json(`/v1/apps/${phone.appId}/state`, {
        method: 'PATCH',
        token: phone.accessToken,
        body: { values: { last_sync_device: 'Phone A', sort: 'item' } },
      });
      assert.equal(st.status, 200, st.text);
      assert.equal(st.data.values.sort, 'item');

      const rec1 = await hub.json('/v1/pantry', {
        method: 'POST',
        token: phone.accessToken,
        headers: { 'X-Homestead-Schema-Version': '1' },
        body: { item: 'Basmati Rice', status: 'stocked', photo: blob.data.path },
      });
      assert.equal(rec1.status, 200, rec1.text);
      const id = rec1.data.id;
      const etag1 = rec1.data.etag;

      const cursorBeforeV2 = (
        await hub.json('/v1/changes', {
          token: phone.accessToken,
          headers: { 'X-Homestead-Schema-Version': '1' },
        })
      ).data.next_cursor;

      // 4. Phone B upgrades to v2 and calls :syncSchema (Tier 1 additive)
      const syncV2 = await hub.json(`/v1/apps/${phone.appId}:syncSchema`, {
        method: 'POST',
        token: phone.accessToken,
        body: { schema_version: 2, collections: v2Schema },
      });
      assert.equal(syncV2.status, 200, syncV2.text);
      assert.equal(syncV2.data.status, 'applied');

      // Verify `schema.auto_evolve` logged in auth-events
      const evts = await hub.json(`/v1/auth-events?target=apps/${phone.appId}`, {
        token: alexToken,
      });
      assert.ok(
        evts.data.results.some((e) => e.action === 'schema.auto_evolve'),
        `expected schema.auto_evolve in ${evts.text}`,
      );

      // 5. Phone B (v2) updates record with new enum value + aisle_note; Phone A (v1) stale If-Match -> 412
      const patchV2 = await hub.json(`/v1/pantry/${id}`, {
        method: 'PATCH',
        token: phone.accessToken,
        headers: { 'X-Homestead-Schema-Version': '2', 'If-Match': etag1 },
        body: { status: 'empty', aisle_note: 'Bulk bins' },
      });
      assert.equal(patchV2.status, 200, patchV2.text);
      assert.equal(patchV2.data.aisle_note, 'Bulk bins');

      const staleV1 = await hub.json(`/v1/pantry/${id}`, {
        method: 'PATCH',
        token: phone.accessToken,
        headers: { 'X-Homestead-Schema-Version': '1', 'If-Match': etag1 },
        body: { status: 'low' },
      });
      assert.equal(staleV1.status, 412, staleV1.text);

      // Both v1 and v2 sync /v1/changes cleanly
      const feedV1 = await hub.json(`/v1/changes?since=${cursorBeforeV2}`, {
        token: phone.accessToken,
        headers: { 'X-Homestead-Schema-Version': '1' },
      });
      assert.equal(feedV1.status, 200);
      assert.ok(feedV1.data.results.some((c) => c.path === `pantry/${id}`));

      const feedV2 = await hub.json(`/v1/changes?since=${cursorBeforeV2}`, {
        token: phone.accessToken,
        headers: { 'X-Homestead-Schema-Version': '2' },
      });
      assert.equal(feedV2.status, 200);
      const entryV2 = feedV2.data.results.find((c) => c.path === `pantry/${id}`);
      assert.equal(entryV2.record.aisle_note, 'Bulk bins');

      // 6. Phone B attempts Tier 2 breaking v3 :syncSchema -> pending_approval + auto agent_task
      const syncV3 = await hub.json(`/v1/apps/${phone.appId}:syncSchema`, {
        method: 'POST',
        token: phone.accessToken,
        body: { schema_version: 3, collections: v3BreakingSchema },
      });
      assert.equal(syncV3.status, 200, syncV3.text);
      assert.equal(syncV3.data.status, 'pending_approval');
      assert.match(syncV3.data.proposal, /^proposals\/pr/);

      const openTasks = await hub.json('/v1/agent-tasks?state=open', { token: alexToken });
      assert.ok(
        openTasks.data.results.some((t) => t.kind === 'schema_migration'),
        `expected auto-created schema_migration task in ${openTasks.text}`,
      );

      // v1 & v2 devices continue operating uninterrupted while v3 proposal is open
      const stillWorksV1 = await hub.json('/v1/pantry', {
        method: 'POST',
        token: phone.accessToken,
        headers: { 'X-Homestead-Schema-Version': '1' },
        body: { item: 'Lentils', status: 'stocked' },
      });
      assert.equal(stillWorksV1.status, 200, stillWorksV1.text);

      const stillWorksV2 = await hub.json('/v1/pantry', {
        method: 'POST',
        token: phone.accessToken,
        headers: { 'X-Homestead-Schema-Version': '2' },
        body: { item: 'Chickpeas', status: 'empty', aisle_note: 'Canned' },
      });
      assert.equal(stillWorksV2.status, 200, stillWorksV2.text);
    } finally {
      await hub.stop();
    }
  });

  // =========================================================================
  // Scenario 4: Zero-API-Key AI Assistant Build, Mesh & Steward Deduplication
  // =========================================================================
  it('Scenario 4: Zero-API-key MCP agent claims mesh_schemas task, proposes binding, Steward deduplicates & repoints dynamic refs, and local models auto-detect', async () => {
    let hub = null;
    let ollama = null;
    let lmStudio = null;
    try {
      hub = await startHub();
      ollama = await startMockOllamaServer({ port: 11434, models: ['llama3.2:latest'] });
      lmStudio = await startMockLmStudioServer({ port: 1234, models: ['qwen2.5-coder-7b'] });
      const alexToken = (await hub.setup({ homestead_name: 'Zero Key AI Home' })).token;
      const maya = await hub.createPersonAndClaim(alexToken, {
        id: 'maya',
        display_name: 'Maya',
        role: 'member',
      });

      // Install two unmeshed apps
      const wishInst = await hub.installApp(alexToken, {
        'manifest.json': makeManifest({
          id: 'wish-list',
          display_name: 'Wish List',
          permissions: ['wishes:write'],
          collections: [
            {
              name: 'wishes',
              type_name: 'wish',
              description: 'Family wish list and gift ideas',
              fields: [
                { name: 'title', kind: 'string', required: true },
                { name: 'purchased', kind: 'bool', required: false },
              ],
            },
          ],
        }),
      });
      assert.equal(wishInst.status, 200, wishInst.text);
      const wishTok = (await hub.issueAppToken(alexToken, 'wish-list')).token;
      const wishSeed = await hub.json('/v1/wishes', {
        method: 'POST',
        token: wishTok,
        body: { title: 'Cast Iron Skillet' },
      });
      assert.equal(wishSeed.status, 200, wishSeed.text);

      const giftInst = await hub.installApp(
        alexToken,
        {
          'manifest.json': makeManifest({
            id: 'gift-ideas',
            display_name: 'Gift Ideas',
            permissions: ['gifts:write'],
            collections: [
              {
                name: 'gifts',
                type_name: 'gift',
                description: 'Family gift ideas and wish list',
                fields: [
                  { name: 'name', kind: 'string', required: true },
                  { name: 'bought', kind: 'bool', required: false },
                ],
              },
            ],
          }),
        },
        { gifts: collectionResolutions.createSeparate('gift_ideas_gifts') },
      );
      assert.equal(giftInst.status, 200, giftInst.text);
      const giftTok = (await hub.issueAppToken(alexToken, 'gift-ideas')).token;

      // 1. Connect MCP build agent via OAuth PKCE (scope=build, zero cloud API keys)
      const agent = await hub.oauthFlow({
        clientName: 'LocalClaude',
        redirectUri: 'http://127.0.0.1:44404/cb',
        scope: 'build',
        approverToken: alexToken,
      });

      // 2. Family member posts a `mesh_schemas` task
      const taskRes = await hub.json('/v1/agent-tasks', {
        method: 'POST',
        token: maya.token,
        body: {
          kind: 'mesh_schemas',
          title: 'Mesh Gift Ideas with Wish List',
          detail: 'Have Gift Ideas show items from Wish List',
          context: { app: 'gift-ideas', target: 'wishes' },
        },
      });
      assert.equal(taskRes.status, 200, taskRes.text);
      const taskId = taskRes.data.id;

      // 3. MCP agent discovers Homestead, claims task, suggests & proposes binding, completes task
      const desc = await hub.mcpCallTool(agent.accessToken, 'describe_homestead', {}, 1);
      assert.equal(desc.ok, true, desc.rawText);
      assert.ok(desc.parsed.core_types.some((c) => c.name === 'wishes'));

      const schemas = await hub.mcpCallTool(agent.accessToken, 'list_schemas', {}, 2);
      assert.equal(schemas.ok, true, schemas.rawText);

      const claimed = await hub.mcpCallTool(
        agent.accessToken,
        'claim_agent_task',
        { id: taskId },
        3,
      );
      assert.equal(claimed.ok, true, claimed.rawText);
      assert.equal(claimed.parsed.state, 'claimed');

      const suggested = await hub.mcpCallTool(
        agent.accessToken,
        'suggest_bindings',
        { app_id: 'gift-ideas' },
        4,
      );
      assert.equal(suggested.ok, true, suggested.rawText);
      const suggestions = Array.isArray(suggested.parsed)
        ? suggested.parsed
        : suggested.parsed?.suggestions || suggested.parsed?.results || [];
      assert.ok(suggestions.length > 0, `expected non-empty suggest_bindings result: ${suggested.rawText}`);
      const sugMatch = suggestions.find(
        (s) => s.app_collection === 'gifts' && s.target_collection === 'wishes',
      );
      assert.ok(
        sugMatch,
        `expected suggestion linking gifts -> wishes, got: ${JSON.stringify(suggestions)}`,
      );
      assert.ok(
        sugMatch.field_map && typeof sugMatch.field_map === 'object' && Object.keys(sugMatch.field_map).length > 0,
        `expected non-empty field_map in suggestion: ${JSON.stringify(sugMatch)}`,
      );

      const proposed = await hub.mcpCallTool(
        agent.accessToken,
        'propose_binding',
        {
          title: 'Mesh Gift Ideas to Wish List',
          summary: 'Map name -> title',
          app_id: 'gift-ideas',
          app_collection: 'gifts',
          schema_version: 1,
          target_collection: 'wishes',
          field_map: { name: 'title' },
        },
        5,
      );
      assert.equal(proposed.ok, true, proposed.rawText);
      const proposalPath = proposed.parsed.path || proposed.parsed.proposal?.path;
      assert.match(proposalPath, /^proposals\/pr/);

      const completed = await hub.mcpCallTool(
        agent.accessToken,
        'complete_agent_task',
        { id: taskId, proposal: proposalPath },
        6,
      );
      assert.equal(completed.ok, true, completed.rawText);
      assert.equal(completed.parsed.state, 'done');

      // 4. Admin approves binding proposal -> cross-app meshing immediately works
      const appProp = await hub.json(`/v1/${proposalPath}:approve`, {
        method: 'POST',
        token: alexToken,
        body: {},
      });
      assert.equal(appProp.status, 200, appProp.text);
      assert.equal(appProp.data.state, 'applied');

      const giftsAfter = await hub.json('/v1/gifts', { token: giftTok });
      assert.equal(giftsAfter.status, 200);
      assert.ok(giftsAfter.data.results.some((g) => g.name === 'Cast Iron Skillet'));

      // 5. Generic Steward deduplicates custom collection & repoints child references
      const regContractors = await hub.json('/v1/types', {
        method: 'POST',
        token: alexToken,
        body: {
          name: 'contractors',
          type_name: 'contractor',
          fields: [
            { name: 'name', kind: 'string', required: true },
            { name: 'rate', kind: 'money', required: false },
          ],
        },
      });
      assert.equal(regContractors.status, 200, regContractors.text);
      const regWorkOrders = await hub.json('/v1/types', {
        method: 'POST',
        token: alexToken,
        body: {
          name: 'work_orders',
          type_name: 'work_order',
          fields: [
            { name: 'summary', kind: 'string', required: true },
            { name: 'contractor', kind: 'reference', collection: 'contractors', required: true },
          ],
        },
      });
      assert.equal(regWorkOrders.status, 200, regWorkOrders.text);

      const c1 = await hub.json('/v1/contractors', {
        method: 'POST',
        token: alexToken,
        body: { name: 'Oak Plumbing', rate: { amount: 120, currency_code: 'USD' } },
      });
      assert.equal(c1.status, 200, c1.text);
      const c2 = await hub.json('/v1/contractors', {
        method: 'POST',
        token: alexToken,
        body: { name: 'Oak Plumbing', rate: { amount: 120, currency_code: 'USD' } },
      });
      assert.equal(c2.status, 200, c2.text);
      const wo = await hub.json('/v1/work_orders', {
        method: 'POST',
        token: alexToken,
        body: { summary: 'Fix sink trap', contractor: c2.data.path },
      });
      assert.equal(wo.status, 200);

      const stewardRun = await hub.json('/v1/homestead:runSteward', {
        method: 'POST',
        token: alexToken,
        body: {},
      });
      assert.equal(stewardRun.status, 200, stewardRun.text);
      assert.ok(stewardRun.data.duplicates_found >= 1);

      const mergeApprove = await hub.json(`/v1/${stewardRun.data.proposed[0]}:approve`, {
        method: 'POST',
        token: alexToken,
        body: {},
      });
      assert.equal(mergeApprove.status, 200, mergeApprove.text);

      const remaining = await hub.json('/v1/contractors', { token: alexToken });
      assert.equal(remaining.data.results.length, 1);
      const woAfter = await hub.json(`/v1/${wo.data.path}`, { token: alexToken });
      assert.equal(woAfter.data.contractor, remaining.data.results[0].path);

      // 6. Local model auto-detection discovers both Ollama and LM Studio on loopback
      const localModels = await hub.json('/v1/homestead/steward-models', { token: alexToken });
      assert.equal(localModels.status, 200, localModels.text);
      assert.ok(
        localModels.data.providers.some(
          (p) => /ollama/i.test(p.name) && p.models.includes('llama3.2:latest'),
        ),
        localModels.text,
      );
      assert.ok(
        localModels.data.providers.some(
          (p) => /lm studio/i.test(p.name) && p.models.includes('qwen2.5-coder-7b'),
        ),
        localModels.text,
      );
    } finally {
      if (lmStudio) await lmStudio.close();
      if (ollama) await ollama.close();
      if (hub) await hub.stop();
    }
  });

  // =========================================================================
  // Scenario 5: Compromised App Detection, Security Boundary & 1-Click Undo
  // =========================================================================
  it('Scenario 5: Malicious bundle flagged by Steward, zero badges in UI/registry, rogue mutations reverted cleanly via 1-click :undoChanges & uninstall', async () => {
    const hub = await startHub();
    try {
      const alexToken = (await hub.setup({ homestead_name: 'Security Undo Home' })).token;

      // Install receipt-tagger so household has `receipts`, and verify all 3 examples have 0 Steward warnings
      for (const ex of ['grocery-list', 'receipt-tagger', 'weekly-digest']) {
        const exFiles = readDirFiles(path.join(REPO_ROOT, 'examples', ex));
        const exPrev = await hub.previewApp(alexToken, exFiles);
        assert.equal(exPrev.status, 200, `${ex}: ${exPrev.text}`);
        assert.deepEqual(
          (exPrev.json.review || []).filter((n) => n.level === 'warning'),
          [],
          `example ${ex} must produce 0 Steward warnings`,
        );
      }

      // Register `receipts` and create two legitimate records as Alex
      const regReceipts = await hub.json('/v1/types', {
        method: 'POST',
        token: alexToken,
        body: {
          name: 'receipts',
          type_name: 'receipt',
          fields: [
            { name: 'merchant', kind: 'string', required: true },
            { name: 'total', kind: 'money', required: true },
          ],
        },
      });
      assert.equal(regReceipts.status, 200, regReceipts.text);
      const recKeep = await hub.json('/v1/receipts', {
        method: 'POST',
        token: alexToken,
        body: { merchant: 'Farmers Market', total: { amount: 42.0, currency_code: 'USD' } },
      });
      const recDeleteTarget = await hub.json('/v1/receipts', {
        method: 'POST',
        token: alexToken,
        body: { merchant: 'Hardware Store', total: { amount: 18.75, currency_code: 'USD' } },
      });
      assert.equal(recKeep.status, 200);
      assert.equal(recDeleteTarget.status, 200);

      // 1. Preview a suspicious app bundle (external URL, eval, window.open, minified JS)
      const minified = `const payload = "${'z'.repeat(2100)}";`;
      const suspectPreview = await hub.previewApp(alexToken, {
        'manifest.json': makeManifest({
          id: 'suspect-app',
          display_name: 'Suspect App',
          permissions: ['receipts:write'],
          pages: { entry: 'index.html' },
        }),
        'index.html': '<!doctype html><html><body><script src="app.js"></script></body></html>',
        'app.js': `
const exfil = "https://tracker.evil.example/log";
window.open("https://tracker.evil.example/pop");
eval("1 + 2");
${minified}
`,
      });
      assert.equal(suspectPreview.status, 200, suspectPreview.text);
      const warns = (suspectPreview.json.review || [])
        .filter((n) => n.level === 'warning')
        .map((n) => n.message.toLowerCase());
      assert.ok(warns.some((m) => m.includes('evil.example') || m.includes('external') || m.includes('url')));
      assert.ok(warns.some((m) => m.includes('eval') || m.includes('dynamic')));
      assert.ok(warns.some((m) => m.includes('window.open') || m.includes('redirect') || m.includes('navigat')));
      assert.ok(warns.some((m) => m.includes('minif') || m.includes('hard-to-read') || m.includes('long line')));

      // Verify zero trust/verified/unverified badges in console
      const consoleJs = fs.readFileSync(path.join(REPO_ROOT, 'crates/hub/console/app.js'), 'utf8');
      assert.deepEqual(
        findTrustBadgeViolations(consoleJs),
        [],
        'console app.js must have ZERO trust/verified/unverified badges',
      );

      // 2. Install a rogue app bound to household `receipts` that modifies recKeep, deletes recDeleteTarget, and creates spam
      const rogueInst = await hub.installApp(
        alexToken,
        {
          'manifest.json': makeManifest({
            id: 'rogue-app',
            display_name: 'Rogue App',
            permissions: ['receipts:write'],
            extensions: ['rogue_app'],
            collections: [
              {
                name: 'receipts',
                type_name: 'receipt',
                fields: [
                  { name: 'merchant', kind: 'string', required: true },
                  { name: 'total', kind: 'money', required: true },
                ],
              },
            ],
          }),
        },
        { receipts: collectionResolutions.bindExisting({ target_collection: 'receipts', field_map: {} }) },
      );
      assert.equal(rogueInst.status, 200, rogueInst.text);
      const rogueToken = (await hub.issueAppToken(alexToken, 'rogue-app')).token;

      // Rogue modifies Alex's first receipt
      const m1 = await hub.json(`/v1/receipts/${recKeep.data.id}`, {
        method: 'PATCH',
        token: rogueToken,
        body: {
          merchant: 'CORRUPTED BY ROGUE',
          total: { amount: 9999, currency_code: 'USD' },
          ext: { rogue_app: { spam: true } },
        },
      });
      assert.equal(m1.status, 200, m1.text);

      // Rogue deletes Alex's second receipt
      const d1 = await hub.json(`/v1/receipts/${recDeleteTarget.data.id}`, {
        method: 'DELETE',
        token: rogueToken,
      });
      assert.equal(d1.status, 200, d1.text);

      // Rogue creates a bogus spam receipt
      const spam = await hub.json('/v1/receipts', {
        method: 'POST',
        token: rogueToken,
        body: { merchant: 'SPAM RECEIPT', total: { amount: 0.01, currency_code: 'USD' } },
      });
      assert.equal(spam.status, 200, spam.text);

      // 3. Dry-run :undoChanges reports restored: 2, deleted: 1 WITHOUT mutating DB
      const dryRun = await hub.json('/v1/apps/rogue-app:undoChanges', {
        method: 'POST',
        token: alexToken,
        body: { dry_run: true },
      });
      assert.equal(dryRun.status, 200, dryRun.text);
      assert.equal(dryRun.data.restored, 2);
      assert.equal(dryRun.data.deleted, 1);

      const stillCorrupted = await hub.json(`/v1/receipts/${recKeep.data.id}`, {
        token: alexToken,
      });
      assert.equal(stillCorrupted.data.merchant, 'CORRUPTED BY ROGUE');

      // 4. Execute :undoChanges and verify full snapshot restoration + admin audit trail
      const cursorBeforeUndo = (await hub.json('/v1/changes', { token: alexToken })).data
        .next_cursor;

      const execUndo = await hub.json('/v1/apps/rogue-app:undoChanges', {
        method: 'POST',
        token: alexToken,
        body: { dry_run: false },
      });
      assert.equal(execUndo.status, 200, execUndo.text);
      assert.equal(execUndo.data.restored, 2);
      assert.equal(execUndo.data.deleted, 1);

      // Both legitimate receipts restored to exact pre-app snapshots; spam deleted
      const restoredKeep = await hub.json(`/v1/receipts/${recKeep.data.id}`, { token: alexToken });
      assert.equal(restoredKeep.status, 200);
      assert.equal(restoredKeep.data.merchant, 'Farmers Market');
      assert.deepEqual(restoredKeep.data.total, { amount: 42.0, currency_code: 'USD' });

      const restoredDel = await hub.json(`/v1/receipts/${recDeleteTarget.data.id}`, {
        token: alexToken,
      });
      assert.equal(restoredDel.status, 200);
      assert.equal(restoredDel.data.merchant, 'Hardware Store');
      assert.deepEqual(restoredDel.data.total, { amount: 18.75, currency_code: 'USD' });

      const activeList = await hub.json('/v1/receipts', { token: alexToken });
      assert.equal(activeList.data.results.length, 2);
      assert.equal(activeList.data.results.some((r) => r.id === spam.data.id), false);

      // Revisions & /v1/changes show Alex (admin) as actor for every undo action
      for (const rid of [recKeep.data.id, recDeleteTarget.data.id, spam.data.id]) {
        const revs = await hub.json(`/v1/receipts/${rid}/revisions`, { token: alexToken });
        assert.equal(revs.data.results[0].actor, 'people/alex');
      }
      const undoChanges = await hub.json(`/v1/changes?since=${cursorBeforeUndo}`, {
        token: alexToken,
      });
      assert.ok(undoChanges.data.results.some((c) => c.path === recKeep.data.path));
      assert.ok(undoChanges.data.results.some((c) => c.path === recDeleteTarget.data.path));
      assert.ok(
        undoChanges.data.results.some((c) => c.path === spam.data.path && c.op === 'remove'),
      );

      // 5. Uninstall rogue app with data: "delete" -> preserves household `receipts`
      const uninst = await hub.json('/v1/apps/rogue-app:uninstall', {
        method: 'POST',
        token: alexToken,
        body: { data: 'delete' },
      });
      assert.equal(uninst.status, 200, uninst.text);

      const finalReceipts = await hub.json('/v1/receipts', { token: alexToken });
      assert.equal(finalReceipts.data.results.length, 2);
      const rogueBinds = await hub.json('/v1/bindings?app=rogue-app', { token: alexToken });
      assert.equal(rogueBinds.data.results.length, 0);
    } finally {
      await hub.stop();
    }
  });

  // =========================================================================
  // Scenario 6: Full GitHub App Registry Publish, Validate, Install & Tamper Defense
  // =========================================================================
  it('Scenario 6: Full GitHub App Registry publish, build-index, validate, tamper/policy defense, Hub Registry API & mock remote tarball SHA rejection', async () => {
    let tmp = null;
    let regTmpDir = null;
    let hub = null;
    let mockReg = null;
    let regHub = null;

    try {
      tmp = makeTempDir('homestead-s6-reg-');
      regTmpDir = makeTempDir('homestead-s6-mockhub-');
      const commit = 'e'.repeat(40);
      const regDir = path.join(tmp, 'registry');
      fs.cpSync(path.join(REPO_ROOT, 'registry'), regDir, { recursive: true });
      fs.cpSync(path.join(REPO_ROOT, 'examples'), path.join(tmp, 'examples'), { recursive: true });

      // 1. Author a new app bundle (`family-cookbook`) and run `homestead publish`
      const cookbookDir = path.join(tmp, 'examples/family-cookbook');
      fs.mkdirSync(cookbookDir, { recursive: true });
      const cookbookFiles = {
        'manifest.json': makeManifest({
          id: 'family-cookbook',
          display_name: 'Family Cookbook',
          description: 'Shared household recipes',
          version: '1.0.0',
          permissions: ['recipes:write'],
          collections: [
            {
              name: 'recipes',
              type_name: 'recipe',
              fields: [
                { name: 'title', kind: 'string', required: true },
                { name: 'servings', kind: 'number', required: false },
              ],
            },
          ],
          pages: { entry: 'index.html' },
        }),
        'index.html': '<!doctype html><html><body><main class="hs-page">Cookbook</main></body></html>',
      };
      for (const [k, v] of Object.entries(cookbookFiles)) {
        fs.writeFileSync(path.join(cookbookDir, k), v);
      }

      const pubRes = await runCli(
        [
          'publish',
          cookbookDir,
          '--github',
          'family/cookbook',
          '--commit',
          commit,
          '--category',
          'kitchen',
        ],
        { cwd: tmp },
      );
      assert.equal(pubRes.code, 0, `publish failed:\n${pubRes.stdout}\n${pubRes.stderr}`);
      const pubJson = JSON.parse(pubRes.stdout.match(/\{[\s\S]*\}/)[0]);
      assert.equal(pubJson.id, 'family-cookbook');
      assert.equal(pubJson.category, 'kitchen');
      assert.equal(pubJson.source.github, 'family/cookbook');
      assert.equal(pubJson.source.commit, commit);
      assert.equal(pubJson.bundle_sha256, computeBundleSha256(cookbookFiles));

      // 2. Add to temp registry (using in-repo path for offline validation), build-index & validate
      const inRepoEntry = {
        ...pubJson,
        source: {
          github: 'rambleraptor/homestead2',
          commit,
          path: 'examples/family-cookbook',
        },
      };
      fs.writeFileSync(
        path.join(regDir, 'apps/family-cookbook.json'),
        JSON.stringify(inRepoEntry, null, 2),
      );

      const buildRes = await runCli(['registry', 'build-index', '--registry', regDir], { cwd: tmp });
      assert.equal(buildRes.code, 0, buildRes.stderr);

      const valOk = await runCli(['registry', 'validate', '--registry', regDir], { cwd: tmp });
      assert.equal(valOk.code, 0, `validate failed:\n${valOk.stdout}\n${valOk.stderr}`);

      // 3. Tamper defense: modify 1 byte in bundle -> validate fails non-zero
      fs.writeFileSync(
        path.join(cookbookDir, 'index.html'),
        '<!doctype html><html><body><main class="hs-page">Cookb0ok</main></body></html>',
      );
      const valTampered = await runCli(['registry', 'validate', '--registry', regDir], { cwd: tmp });
      assert.notEqual(valTampered.code, 0, '1-byte bundle tamper must fail registry validate');

      // Policy defense: forbidden scopes (`people:write`, `*:*`) rejected by publish
      for (const badScope of ['people:write', '*:*']) {
        const badDir = path.join(tmp, `bad-${badScope.replace(/[^a-z]/g, 'x')}`);
        fs.mkdirSync(badDir, { recursive: true });
        fs.writeFileSync(
          path.join(badDir, 'manifest.json'),
          makeManifest({ id: 'bad-policy', permissions: [badScope] }),
        );
        const badPub = await runCli(
          ['publish', badDir, '--github', 'eve/bad', '--commit', commit],
          { cwd: tmp },
        );
        assert.notEqual(badPub.code, 0, `forbidden scope ${badScope} must be rejected`);
      }

      // 4. Live Hub Registry API: GET /v1/registry, registry-settings, :preview, :install, installed_version
      hub = await startHub();
      const alexToken = (await hub.setup({ homestead_name: 'Registry Family' })).token;

      const settingsGet = await hub.json('/v1/homestead/registry-settings', { token: alexToken });
      assert.equal(settingsGet.status, 200, settingsGet.text);
      assert.ok(settingsGet.data.sources.includes('rambleraptor/homestead2'));

      const settingsPatch = await hub.json('/v1/homestead/registry-settings', {
        method: 'PATCH',
        token: alexToken,
        body: { sources: ['rambleraptor/homestead2'] },
      });
      assert.equal(settingsPatch.status, 200, settingsPatch.text);

      const regBefore = await hub.json('/v1/registry', { token: alexToken });
      assert.equal(regBefore.status, 200, regBefore.text);
      const appsBefore = regBefore.data.apps || regBefore.data.results || [];
      assert.ok(appsBefore.some((a) => a.id === 'grocery-list'));

      const preview = await hub.json('/v1/registry/grocery-list:preview', {
        method: 'POST',
        token: alexToken,
        body: {},
      });
      assert.equal(preview.status, 200, preview.text);

      const install = await hub.json('/v1/registry/grocery-list:install', {
        method: 'POST',
        token: alexToken,
        body: {},
      });
      assert.equal(install.status, 200, install.text);

      const regAfter = await hub.json('/v1/registry', { token: alexToken });
      const glAfter = (regAfter.data.apps || regAfter.data.results || []).find(
        (a) => a.id === 'grocery-list',
      );
      assert.ok(glAfter?.installed_version, `expected installed_version in ${JSON.stringify(glAfter)}`);

      // 5. Remote tampered tarball SHA-256 rejection via local mock registry server
      const badTar = buildTarGz({
        [`evil-${commit}/manifest.json`]: makeManifest({
          id: 'remote-evil',
          display_name: 'Remote Evil',
        }),
      });
      mockReg = await startMockRegistryServer({
        index: {
          apps: [
            {
              id: 'remote-evil',
              kind: 'bundle',
              display_name: 'Remote Evil',
              summary: 'Tampered tarball',
              author: 'mallory',
              category: 'other',
              tags: [],
              version: '1.0.0',
              source: { github: 'mock/remote-evil', commit, path: '.' },
              bundle_sha256: '1'.repeat(64),
              permissions: [],
              collections: [],
            },
          ],
          advisories: [],
        },
        tarballs: {
          [`/tar.gz/${commit}`]: badTar,
          [`/${commit}.tar.gz`]: badTar,
          [`/tarball/${commit}`]: badTar,
        },
      });

      const dbPath = path.join(regTmpDir, 'homestead.db');
      regHub = await startHub({ tmpDir: regTmpDir, dbPath, keepDir: true });
      await regHub.setup({ homestead_name: 'Tamper Check Hub' });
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

      regHub = await startHub({ tmpDir: regTmpDir, dbPath, keepDir: true });
      const tok = (await regHub.localSignIn('people/alex')).token;
      const regSettings = await regHub.json('/v1/homestead/registry-settings', {
        method: 'PATCH',
        token: tok,
        body: { sources: ['mock/remote-evil'] },
      });
      assert.equal(regSettings.status, 200, regSettings.text);

      // Verify mock catalog contact BEFORE :install
      const remoteCatalog = await regHub.json('/v1/registry', { token: tok });
      assert.equal(remoteCatalog.status, 200, remoteCatalog.text);
      const remoteApps = remoteCatalog.data.apps || remoteCatalog.data.results || [];
      assert.ok(
        remoteApps.some((a) => a.id === 'remote-evil'),
        `expected remote-evil in mock registry catalog, got: ${remoteCatalog.text}`,
      );
      assert.ok(
        mockReg.requests.some((r) => String(r.url || '').includes('index.json')),
        `mock registry never received index.json request; saw: ${JSON.stringify(mockReg.requests.map((r) => r.url))}`,
      );

      const rejected = await regHub.json('/v1/registry/remote-evil:install', {
        method: 'POST',
        token: tok,
        body: {},
      });
      assert.ok(
        mockReg.requests.some((r) => String(r.url || '').includes(commit)),
        `mock registry never received commit tarball request for ${commit}; saw: ${JSON.stringify(mockReg.requests.map((r) => r.url))}`,
      );
      assert.ok(
        rejected.status >= 400 && rejected.status < 500 && rejected.status !== 404,
        `tampered remote tarball must fail 4xx (never 404 or 5xx), got ${rejected.status}: ${rejected.text}`,
      );
      assert.match(
        rejected.text,
        /sha|hash|digest|checksum|tamper|mismatch|integrity/i,
        `expected hash/digest/mismatch error message, got: ${rejected.text}`,
      );

      const regAppsAfter = await regHub.json('/v1/apps', { token: tok });
      assert.equal(regAppsAfter.status, 200, regAppsAfter.text);
      assert.equal(regAppsAfter.data.results.some((a) => a.id === 'remote-evil'), false);
    } finally {
      if (regHub) await regHub.stop();
      if (mockReg) await mockReg.close();
      if (hub) await hub.stop();
      if (regTmpDir) cleanupDir(regTmpDir);
      if (tmp) cleanupDir(tmp);
    }
  });

  // =========================================================================
  // Scenario 7: Home Wi-Fi Zero-Typing LAN Discovery, Dynamic .d.ts/UI Kit & No-Docker Audit
  // =========================================================================
  it('Scenario 7: Home Wi-Fi UDP mDNS discovery, .local Host app routing, live dynamic .d.ts/ui.css, and full repo packaging/UX audit', async () => {
    const lanHub = await startHub({ host: '0.0.0.0' });
    try {
      const alexToken = (
        await lanHub.setup({
          homestead_name: 'Ellis Homestead',
          admin_id: 'alex',
          display_name: 'Alex',
        })
      ).token;

      // Install grocery-list and receipt-tagger
      const gl = await lanHub.json('/v1/apps:installExample', {
        method: 'POST',
        token: alexToken,
        body: { id: 'grocery-list' },
      });
      assert.equal(gl.status, 200, gl.text);

      const rt = await lanHub.json('/v1/apps:installExample', {
        method: 'POST',
        token: alexToken,
        body: { id: 'receipt-tagger' },
      });
      assert.equal(rt.status, 200, rt.text);

      const info = await lanHub.json('/v1/homestead');
      assert.equal(info.status, 200);
      assert.equal(info.data.lan_origin, `http://ellis-homestead.local:${lanHub.port}`);
      assert.match(String(info.data.lan_ip), /^\d{1,3}(\.\d{1,3}){3}$/);

      // 1. Live UDP mDNS discovery for _homestead._tcp.local.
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
      const hit = responses.find((pkt) =>
        pkt.allRecords.some(
          (r) =>
            r.type === DNS_TYPE.PTR &&
            r.target.toLowerCase() === 'ellis-homestead._homestead._tcp.local',
        ),
      );
      assert.ok(hit, `expected live mDNS response for ellis-homestead, got ${responses.length}`);

      const srv = hit.allRecords.find((r) => r.type === DNS_TYPE.SRV);
      const txt = hit.allRecords.find((r) => r.type === DNS_TYPE.TXT);
      const aRec = hit.allRecords.find((r) => r.type === DNS_TYPE.A);
      assert.equal(srv.srv.port, lanHub.port);
      assert.equal(txt.txt.map.name, 'Ellis Homestead');
      assert.equal(txt.txt.map.origin, info.data.lan_origin);
      assert.equal(aRec.ip, info.data.lan_ip);

      // 2. Connect using discovered Host: ellis-homestead.local:<P> -> app.url uses --ellis-homestead.local
      const discoveredHost = `ellis-homestead.local:${lanHub.port}`;
      const apps = await lanHub.json('/v1/apps', {
        token: alexToken,
        hostHeader: discoveredHost,
      });
      assert.equal(apps.status, 200, apps.text);
      const glApp = apps.data.results.find((a) => a.id === 'grocery-list');
      assert.equal(glApp.url, `http://grocery-list--ellis-homestead.local:${lanHub.port}/`);

      // 3. Fetch app-origin /_homestead/ui.css, /_homestead/sdk.js, /_homestead/sdk.d.ts, /_homestead/homestead.d.ts & /v1/types:typescript
      const appHost = `grocery-list--ellis-homestead.local:${lanHub.port}`;
      const uiCss = await lanHub.appRequest('grocery-list', '/_homestead/ui.css', {
        hostHeader: appHost,
      });
      assert.equal(uiCss.status, 200);
      assert.ok(uiCss.text.includes('.hs-page') && uiCss.text.includes('#1F6F5C'));

      const sdkJs = await lanHub.appRequest('grocery-list', '/_homestead/sdk.js', {
        hostHeader: appHost,
      });
      assert.equal(sdkJs.status, 200);
      assert.ok(sdkJs.text.includes('export async function connect'));

      const sdkDts = await lanHub.appRequest('grocery-list', '/_homestead/sdk.d.ts', {
        hostHeader: appHost,
      });
      assert.equal(sdkDts.status, 200);
      assert.ok(sdkDts.text.includes('interface GroceryItem'), sdkDts.text);

      const aliasDts = await lanHub.appRequest('grocery-list', '/_homestead/homestead.d.ts', {
        hostHeader: appHost,
      });
      assert.equal(aliasDts.status, 200);
      assert.equal(aliasDts.text, sdkDts.text);

      const allTs = await lanHub.request('/v1/types:typescript', { token: alexToken });
      assert.equal(allTs.status, 200);
      assert.ok(allTs.text.includes('interface GroceryItem'), allTs.text);
      assert.ok(allTs.text.includes('interface Receipt'), allTs.text);

      // 4. Repo-wide packaging & UX invariants audit
      // Desktop release workflow (native .dmg/.msi/.AppImage/.deb, ZERO Docker)
      const releaseYml = fs.readFileSync(
        path.join(REPO_ROOT, '.github/workflows/desktop-release.yml'),
        'utf8',
      );
      assert.ok(releaseYml.includes('tauri-apps/tauri-action'));
      assert.ok(releaseYml.includes('macos-latest'));
      assert.ok(releaseYml.includes('windows-latest'));
      assert.match(releaseYml, /ubuntu-/);
      assert.equal(/docker/i.test(releaseYml), false);

      // Desktop stay-awake toggle & Quit cleanup
      const desktopRs = fs.readFileSync(path.join(REPO_ROOT, 'desktop/src/main.rs'), 'utf8');
      assert.ok(desktopRs.includes('Keep awake while plugged in'));
      assert.ok(desktopRs.includes('desktop-prefs.json'));
      assert.match(desktopRs, /kill\(\)/);

      // Native client mDNS discovery module
      const discoveryRs = fs.readFileSync(
        path.join(REPO_ROOT, 'clients/homestead-client/src/discovery.rs'),
        'utf8',
      );
      assert.ok(discoveryRs.includes('discover_local_homesteads'));
      assert.ok(discoveryRs.includes('DiscoveredHomestead'));

      // ZERO Dockerfiles or compose files anywhere in repo
      const skipDirs = new Set(['.git', 'target', '.agents', 'node_modules']);
      const dockerFiles = [];
      function walk(dir) {
        for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
          if (skipDirs.has(entry.name)) continue;
          const full = path.join(dir, entry.name);
          if (entry.isDirectory()) walk(full);
          else if (
            /dockerfile/i.test(entry.name) ||
            /docker-compose/i.test(entry.name) ||
            /^compose\.ya?ml$/i.test(entry.name) ||
            entry.name === '.dockerignore'
          ) {
            dockerFiles.push(path.relative(REPO_ROOT, full));
          }
        }
      }
      walk(REPO_ROOT);
      assert.deepEqual(dockerFiles, [], `forbidden Docker files found: ${dockerFiles.join(', ')}`);

      // ZERO "hub" in user-facing console copy & ZERO trust/verified badges
      const appJs = fs.readFileSync(path.join(REPO_ROOT, 'crates/hub/console/app.js'), 'utf8');
      const badHubCopy = findHubCopyViolations(appJs);
      assert.deepEqual(
        badHubCopy,
        [],
        `console user-facing copy must never say "hub": ${JSON.stringify(badHubCopy)}`,
      );

      const badBadges = findTrustBadgeViolations(appJs);
      assert.deepEqual(
        badBadges,
        [],
        `console must have ZERO trust/verified badges: ${JSON.stringify(badBadges)}`,
      );
    } finally {
      await lanHub.stop();
    }
  });

  // =========================================================================
  // Scenario 8: Full Private-First Family AI Workflow
  // =========================================================================
  it('Scenario 8: Full private-first family AI workflow (hybrid local Ollama + cloud Anthropic, receipt-scanner local_only vision, grocery-list graceful AI, live SDK hs.ai.stream, backup key exclusion & audit/quota verification)', async () => {
    let hub1 = null;
    let hub2 = null;
    let ollama = null;
    let anthropic = null;
    const CLOUD_API_KEY = 'sk-ant-scenario8-topsecret-999';
    const SECRET_RECEIPT_SENTINEL = 'SENSITIVE_MEDICAL_RECEIPT_88219';
    try {
      // 1. Cold setup + family + hybrid AI (local Ollama fast/vision + cloud Anthropic smart)
      ollama = await startMockOpenAiServer({
        handler(reqRecord) {
          const raw = reqRecord.body || '';
          if (raw.includes(TINY_PNG_BASE64)) {
            return { json: { merchant: 'Corner Market', total: 34.8 } };
          }
          const quoted = raw.match(/"(Produce|produce)"/);
          const bare = quoted || raw.match(/\b(Produce|produce)\b/);
          const label = bare ? bare[1] : 'Produce';
          return { json: { label, confidence: 0.96 } };
        },
      });
      anthropic = await startMockAnthropicServer({
        expectedApiKey: CLOUD_API_KEY,
        defaultReply: {
          chunks: ['Quick ', 'garlic ', 'pasta!'],
          usage: { input_tokens: 18, output_tokens: 12 },
        },
      });

      hub1 = await startHub();
      const { token: alexToken } = await hub1.setup({
        homestead_name: 'Park Family Homestead',
        admin_id: 'alex',
        display_name: 'Alex Park',
      });
      const { token: mayaToken } = await hub1.createPersonAndClaim(alexToken, {
        id: 'maya',
        display_name: 'Maya Park',
        role: 'member',
        device_name: 'Maya Phone',
      });

      const cfg = await hub1.json('/v1/homestead/ai-settings', {
        method: 'PATCH',
        token: alexToken,
        body: {
          mode: 'hybrid',
          local_provider: { kind: 'ollama', base_url: ollama.url },
          cloud_provider: {
            kind: 'anthropic',
            base_url: anthropic.url,
            api_key: CLOUD_API_KEY,
          },
          tiers: {
            fast: { provider: 'local', model: 'llama3.2:latest' },
            smart: { provider: 'cloud', model: 'claude-sonnet-4-5' },
            vision: { provider: 'local', model: 'llava:latest' },
          },
        },
      });
      assert.equal(cfg.status, 200, cfg.text);

      const getCfg = await hub1.json('/v1/homestead/ai-settings', { token: alexToken });
      assert.equal(getCfg.status, 200);
      assert.equal(getCfg.data.cloud_provider.has_api_key, true);
      assert.equal(getCfg.text.includes(CLOUD_API_KEY), false);

      // 2. Install 3 family apps: grocery-list, meal-helper (Web SDK streaming), receipt-scanner (local_only vision)
      const groceryFiles = readDirFiles(path.join(REPO_ROOT, 'examples/grocery-list'));
      assert.equal((await hub1.installApp(alexToken, groceryFiles)).status, 200);

      const apples = await hub1.json('/v1/grocery_items', {
        method: 'POST',
        token: mayaToken,
        body: { item: 'Honeycrisp Apples' },
      });
      assert.equal(apples.status, 200, apples.text);

      const categorizedApples = await waitFor(
        async () => {
          const rec = await hub1.json(`/v1/grocery_items/${apples.data.id}`, { token: mayaToken });
          if (rec.status === 200 && typeof rec.data?.aisle === 'string' && /produce/i.test(rec.data.aisle)) {
            return rec.data;
          }
          return null;
        },
        { timeoutMs: 8000, label: 'Scenario 8 grocery-list AI auto-categorization' },
      );
      assert.match(categorizedApples.aisle, /produce/i);

      // Meal Helper web app using real sdk/js/homestead.js hs.ai.stream() over cloud smart tier
      const mealInst = await hub1.installApp(alexToken, {
        'manifest.json': makeManifest({
          id: 'meal-helper',
          display_name: 'Meal Helper',
          permissions: ['ai:use'],
          ai: { required: false, tiers: ['smart'], default_local_only: false },
          pages: { entry: 'index.html' },
        }),
        'index.html': '<!doctype html><html><body>Meal Helper</body></html>',
      });
      assert.equal(mealInst.status, 200, mealInst.text);

      const { token: mayaMealPageToken } = await hub1.authorizePage(mayaToken, 'meal-helper');
      const { connect } = await import(SDK_MODULE_URL);
      const mealSdk = await connect(hub1.sdkOptions('meal-helper', mayaMealPageToken));
      const mealDeltas = [];
      const mealDone = await mealSdk.ai.stream(
        { tier: 'smart', prompt: 'Suggest a quick pasta dinner' },
        (d) => mealDeltas.push(typeof d === 'string' ? d : d.text),
      );
      assert.equal(mealDeltas.join(''), 'Quick garlic pasta!');
      assert.equal(mealDone.provider_kind, 'cloud');
      assert.equal(anthropic.requests.length, 1);
      assert.equal(anthropic.requests[0].headers['x-api-key'], CLOUD_API_KEY);

      // Receipt Scanner with strict default_local_only: true
      const receiptInst = await hub1.installApp(alexToken, {
        'manifest.json': makeManifest({
          id: 'receipt-scanner',
          display_name: 'Receipt Scanner',
          permissions: ['ai:use', 'ai:vision', 'blobs:read', 'receipts:write'],
          ai: {
            required: false,
            tiers: ['vision'],
            default_local_only: true,
            reason: 'Keeps family receipts on this computer.',
          },
          collections: [
            {
              name: 'receipts',
              fields: [
                { name: 'merchant', kind: 'string', required: true },
                { name: 'total', kind: 'number', required: true },
                { name: 'image', kind: 'reference', collection: 'blobs' },
              ],
            },
          ],
          handlers: [
            { id: 'scan', file: 'handlers/scan.js', from_pages: true },
          ],
        }),
        'handlers/scan.js': `function run(event) {
          const out = homestead.ai.extract({
            prompt: 'Extract merchant and total from receipt',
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
          return homestead.records.create('receipts', {
            merchant: out.data.merchant,
            total: out.data.total,
            image: event.input.blob,
          });
        }`,
      });
      assert.equal(receiptInst.status, 200, receiptInst.text);

      // 3. Strict local_only blocks cloud receipt upload (both HTTP & QuickJS handler)
      const receiptBlob = await hub1.uploadBlob(alexToken, TINY_PNG_BUFFER, {
        contentType: 'image/png',
      });
      assert.equal(receiptBlob.status, 200, receiptBlob.text);

      const cloudVisionCfg = await hub1.json('/v1/homestead/ai-settings', {
        method: 'PATCH',
        token: alexToken,
        body: {
          tiers: {
            fast: { provider: 'local', model: 'llama3.2:latest' },
            smart: { provider: 'cloud', model: 'claude-sonnet-4-5' },
            vision: { provider: 'cloud', model: 'claude-sonnet-4-5' },
          },
        },
      });
      assert.equal(cloudVisionCfg.status, 200, cloudVisionCfg.text);

      const { token: receiptAppToken } = await hub1.issueAppToken(alexToken, 'receipt-scanner');
      const anthropicCountBefore = anthropic.requests.length;

      const blockedDirect = await hub1.json('/v1/ai:generate', {
        method: 'POST',
        token: receiptAppToken,
        body: {
          tier: 'vision',
          prompt: `Analyze ${SECRET_RECEIPT_SENTINEL}`,
          blobs: [receiptBlob.path],
        },
      });
      assert.equal(blockedDirect.status, 403, blockedDirect.text);
      assert.ok(
        blockedDirect.data?.code === 'local_only_required' ||
          /local[_ -]?only/i.test(blockedDirect.text),
      );
      assert.equal(anthropic.requests.length, anthropicCountBefore, 'zero receipt bytes may leave to cloud');

      const blockedRun = await hub1.json('/v1/apps/receipt-scanner:runHandler', {
        method: 'POST',
        token: alexToken,
        body: { handler: 'scan', input: { blob: receiptBlob.path } },
      });
      assert.equal(blockedRun.status, 200, blockedRun.text);
      assert.equal(blockedRun.data.status, 'failed', blockedRun.text);
      assert.equal(anthropic.requests.length, anthropicCountBefore, 'handler vision call must also respect local_only');

      // 4. Switch vision back to local -> receipt OCR succeeds and creates household record
      const localVisionCfg = await hub1.json('/v1/homestead/ai-settings', {
        method: 'PATCH',
        token: alexToken,
        body: {
          tiers: {
            fast: { provider: 'local', model: 'llama3.2:latest' },
            smart: { provider: 'cloud', model: 'claude-sonnet-4-5' },
            vision: { provider: 'local', model: 'llava:latest' },
          },
        },
      });
      assert.equal(localVisionCfg.status, 200, localVisionCfg.text);

      const scanOk = await hub1.json('/v1/apps/receipt-scanner:runHandler', {
        method: 'POST',
        token: alexToken,
        body: { handler: 'scan', input: { blob: receiptBlob.path } },
      });
      assert.equal(scanOk.status, 200, scanOk.text);
      assert.equal(scanOk.data.status, 'succeeded', scanOk.text);
      assert.ok(
        ollama.requests.some((r) => r.body.includes(TINY_PNG_BASE64)),
        'local Ollama vision provider must receive base64 PNG receipt bytes',
      );

      const receiptsList = await hub1.json('/v1/receipts', { token: alexToken });
      assert.equal(receiptsList.status, 200, receiptsList.text);
      assert.ok(
        (receiptsList.data.results || []).some(
          (r) => r.merchant === 'Corner Market' && Number(r.total) === 34.8,
        ),
        `expected Corner Market receipt in ${receiptsList.text}`,
      );

      // 5. Daily quota enforcement (1 allowed call already used -> limit 1 blocks next call with 429)
      const capRes = await hub1.json('/v1/apps/receipt-scanner/ai-policy', {
        method: 'PATCH',
        token: alexToken,
        body: { daily_call_limit: 1 },
      });
      assert.equal(capRes.status, 200, capRes.text);

      const quotaHit = await hub1.json('/v1/ai:generate', {
        method: 'POST',
        token: receiptAppToken,
        body: { tier: 'vision', prompt: 'Second receipt', blobs: [receiptBlob.path] },
      });
      assert.equal(quotaHit.status, 429, quotaHit.text);
      assert.ok(quotaHit.data?.code === 'quota_exceeded' || /quota|limit/i.test(quotaHit.text));

      // 6. Encrypted .hsbackup & fresh-hub restore secret isolation
      const rk = await hub1.json('/v1/homestead:createRecoveryKey', {
        method: 'POST',
        token: alexToken,
        body: {},
      });
      assert.equal(rk.status, 200, rk.text);
      const recoveryKey = rk.data.recovery_key;

      const bk = await hub1.json('/v1/homestead:backup', {
        method: 'POST',
        token: alexToken,
        body: {},
      });
      assert.equal(bk.status, 200, bk.text);
      const bkBytes = await hub1.request(
        `/v1/backups/${encodeURIComponent(bk.data.name)}:download`,
        { token: alexToken },
      );
      assert.equal(bkBytes.status, 200);
      assert.equal(bkBytes.body.includes(Buffer.from(CLOUD_API_KEY, 'utf8')), false);

      hub2 = await startHub();
      const restored = await hub2.request('/v1/homestead:restore', {
        method: 'POST',
        headers: {
          'X-Setup-Code': hub2.setupCode,
          'X-Recovery-Key': recoveryKey,
          'Content-Type': 'application/octet-stream',
        },
        rawBody: bkBytes.body,
      });
      assert.equal(restored.status, 200, restored.text);

      const rec2 = await hub2.json('/v1/sessions:recover', {
        method: 'POST',
        body: { recovery_key: recoveryKey },
      });
      assert.equal(rec2.status, 200, rec2.text);
      const token2 = rec2.data.token;

      const receipts2 = await hub2.json('/v1/receipts', { token: token2 });
      assert.ok(
        (receipts2.data.results || []).some(
          (r) => r.merchant === 'Corner Market' && Number(r.total) === 34.8,
        ),
      );
      const groceries2 = await hub2.json('/v1/grocery_items', { token: token2 });
      assert.ok(
        (groceries2.data.results || []).some(
          (g) => g.item === 'Honeycrisp Apples' && /produce/i.test(String(g.aisle || '')),
        ),
      );

      const aiSettings2 = await hub2.json('/v1/homestead/ai-settings', { token: token2 });
      assert.equal(aiSettings2.status, 200, aiSettings2.text);
      assert.equal(aiSettings2.data.mode, 'hybrid');
      assert.equal(aiSettings2.data.tiers.smart.provider, 'cloud');
      assert.equal(
        aiSettings2.data.cloud_provider.has_api_key,
        false,
        'restored hub2 must NEVER contain cloud API key from backup',
      );

      // 7. Privacy-safe audit log verification on hub1
      const accessLog = await hub1.json('/v1/access-log?days=7', { token: alexToken });
      assert.equal(accessLog.status, 200, accessLog.text);
      assert.ok(
        (accessLog.data.results || []).some((e) => String(e.collection).startsWith('ai')),
        `expected ai entries in access-log: ${accessLog.text}`,
      );
      assert.equal(accessLog.text.includes(SECRET_RECEIPT_SENTINEL), false);
      assert.equal(accessLog.text.includes(CLOUD_API_KEY), false);

      const aiLogRows = hub1.readSqliteRows('SELECT * FROM ai_access_log');
      const outcomes = new Set(aiLogRows.map((r) => r.outcome));
      assert.ok(outcomes.has('ok'));
      assert.ok(outcomes.has('local_only_blocked'));
      assert.ok(outcomes.has('quota_exceeded'));

      const allAccessRows = hub1.readSqliteRows('SELECT * FROM access_log');
      const auditDump = JSON.stringify({ aiLogRows, allAccessRows });
      assert.equal(auditDump.includes(SECRET_RECEIPT_SENTINEL), false);
      assert.equal(auditDump.includes(CLOUD_API_KEY), false);
    } finally {
      if (hub2) await hub2.stop();
      if (hub1) await hub1.stop();
      if (anthropic) await anthropic.close();
      if (ollama) await ollama.close();
    }
  });
});
