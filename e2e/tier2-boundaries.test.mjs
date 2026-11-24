// Tier 2: Opaque-Box Boundary, Error, Security & Invariant E2E Tests (89 tests across all 17 task areas).
// Every test asserts concrete status codes, error payloads, or strict invariants with full isolation
// and clean teardown.

import assert from 'node:assert/strict';
import dgram from 'node:dgram';
import fs from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { after, before, describe, it } from 'node:test';
import { pathToFileURL } from 'node:url';
import vm from 'node:vm';

import {
  MDNS_GROUP,
  MDNS_PORT,
  REPO_ROOT,
  TINY_PNG_BUFFER,
  buildMdnsResponse,
  buildTarGz,
  cleanupDir,
  collectionResolutions,
  computeBundleSha256,
  findHubCopyViolations,
  findTrustBadgeViolations,
  getFreePort,
  listJsonFilesRecursive,
  makeOversizedPngBuffer,
  makeTempDir,
  pkcePair,
  readDirFiles,
  readSqliteRows,
  runCli,
  setSqliteSetting,
  sleep,
  startHub,
  startMockAnthropicServer,
  startMockOpenAiServer,
  startMockRegistryServer,
  waitFor,
} from './harness.mjs';

function makeManifest(overrides) {
  return JSON.stringify(
    {
      manifest_version: 1,
      schema_version: 1,
      id: 'boundary-app',
      display_name: 'Boundary App',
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
// Task 01 Boundaries — Dynamic Collection Registry (5 tests)
// ===========================================================================
describe('Task 01 Boundaries — Dynamic Collection Registry', () => {
  let hub;
  let adminToken;
  let memberToken;

  before(async () => {
    hub = await startHub();
    adminToken = (await hub.setup({ homestead_name: 'T01 Bounds' })).token;
    memberToken = (
      await hub.createPersonAndClaim(adminToken, {
        id: 'member1',
        display_name: 'Member One',
        role: 'member',
      })
    ).token;
  });

  after(async () => {
    if (hub) await hub.stop();
  });

  it('rejects reserved collection names with 400 InvalidArgument', async () => {
    const reserved = ['people', 'blobs', 'apps', 'bindings', 'types', 'oauth-requests', 'homestead'];
    for (const name of reserved) {
      const res = await hub.json('/v1/types', {
        method: 'POST',
        token: adminToken,
        body: {
          name,
          type_name: 'item',
          fields: [{ name: 'title', kind: 'string', required: true }],
        },
      });
      assert.equal(res.status, 400, `expected 400 for reserved name "${name}", got ${res.status}: ${res.text}`);
      assert.equal(res.data.status, 400);
    }
  });

  it('rejects invalid id_prefix and reserved or duplicate field names with 400', async () => {
    for (const badPrefix of ['A1', 'abc', '1a', 'XY']) {
      const res = await hub.json('/v1/types', {
        method: 'POST',
        token: adminToken,
        body: {
          name: 'valid_coll',
          type_name: 'item',
          id_prefix: badPrefix,
          fields: [{ name: 'title', kind: 'string', required: true }],
        },
      });
      assert.equal(res.status, 400, `bad id_prefix "${badPrefix}" should return 400, got ${res.status}`);
    }

    for (const reservedField of ['path', 'etag', 'ext', 'id', 'create_time']) {
      const res = await hub.json('/v1/types', {
        method: 'POST',
        token: adminToken,
        body: {
          name: 'bad_fields_coll',
          type_name: 'item',
          fields: [{ name: reservedField, kind: 'string', required: false }],
        },
      });
      assert.equal(res.status, 400, `reserved field "${reservedField}" should return 400`);
    }

    const dup = await hub.json('/v1/types', {
      method: 'POST',
      token: adminToken,
      body: {
        name: 'dup_fields_coll',
        type_name: 'item',
        fields: [
          { name: 'title', kind: 'string', required: true },
          { name: 'title', kind: 'string', required: false },
        ],
      },
    });
    assert.equal(dup.status, 400, `duplicate fields should return 400: ${dup.text}`);
  });

  it('rejects non-admin POST /v1/types with 403 and duplicate collection name with 409', async () => {
    const spec = {
      name: 'gadgets',
      type_name: 'gadget',
      fields: [{ name: 'title', kind: 'string', required: true }],
    };

    const forbidden = await hub.json('/v1/types', {
      method: 'POST',
      token: memberToken,
      body: spec,
    });
    assert.equal(forbidden.status, 403, forbidden.text);

    const first = await hub.json('/v1/types', { method: 'POST', token: adminToken, body: spec });
    assert.equal(first.status, 200, first.text);

    const conflict = await hub.json('/v1/types', { method: 'POST', token: adminToken, body: spec });
    assert.equal(conflict.status, 409, conflict.text);
  });

  it('rejects invalid nested Money and Timestamp in Kind::Object with 400 and normalizes valid offset Timestamp to UTC Z', async () => {
    const reg = await hub.json('/v1/types', {
      method: 'POST',
      token: adminToken,
      body: {
        name: 'invoices',
        type_name: 'invoice',
        fields: [
          { name: 'title', kind: 'string', required: true },
          {
            name: 'details',
            kind: 'object',
            required: false,
            fields: [
              { name: 'paid_time', kind: 'timestamp', required: false },
              { name: 'total', kind: 'money', required: false },
            ],
          },
        ],
      },
    });
    assert.equal(reg.status, 200, reg.text);

    // Invalid currency code (lowercase)
    const badCurr = await hub.json('/v1/invoices', {
      method: 'POST',
      token: adminToken,
      body: { title: 'Bad Currency', details: { total: { amount: 10, currency_code: 'usd' } } },
    });
    assert.equal(badCurr.status, 400, badCurr.text);

    // Extra key in Money
    const extraKey = await hub.json('/v1/invoices', {
      method: 'POST',
      token: adminToken,
      body: {
        title: 'Extra Key',
        details: { total: { amount: 10, currency_code: 'USD', extra: true } },
      },
    });
    assert.equal(extraKey.status, 400, extraKey.text);

    // Invalid timestamp
    const badTs = await hub.json('/v1/invoices', {
      method: 'POST',
      token: adminToken,
      body: { title: 'Bad TS', details: { paid_time: 'not-a-timestamp' } },
    });
    assert.equal(badTs.status, 400, badTs.text);

    // Valid offset timestamp normalized to UTC Z
    const okTs = await hub.json('/v1/invoices', {
      method: 'POST',
      token: adminToken,
      body: { title: 'Good TS', details: { paid_time: '2026-05-01T08:15:00+02:00' } },
    });
    assert.equal(okTs.status, 200, okTs.text);
    assert.equal(okTs.data.details.paid_time, '2026-05-01T06:15:00Z');
  });

  it('rejects Reference field pointing to nonexistent collection with 400', async () => {
    const res = await hub.json('/v1/types', {
      method: 'POST',
      token: adminToken,
      body: {
        name: 'dangling_refs',
        type_name: 'dangling_ref',
        fields: [
          { name: 'title', kind: 'string', required: true },
          { name: 'target', kind: 'reference', collection: 'does_not_exist', required: false },
        ],
      },
    });
    assert.equal(res.status, 400, res.text);
  });
});

// ===========================================================================
// Task 02 Boundaries — App Schema Manifests & Bindings (5 tests)
// ===========================================================================
describe('Task 02 Boundaries — App Schema Manifests & Bindings', () => {
  let hub;
  let adminToken;
  let memberToken;

  before(async () => {
    hub = await startHub();
    adminToken = (await hub.setup({ homestead_name: 'T02 Bounds' })).token;
    memberToken = (
      await hub.createPersonAndClaim(adminToken, {
        id: 'member2',
        display_name: 'Member Two',
        role: 'member',
      })
    ).token;

    // Seed a base `recipes` collection via first app
    const first = await hub.installApp(adminToken, {
      'manifest.json': makeManifest({
        id: 'first-cook',
        display_name: 'First Cook',
        permissions: ['recipes:write'],
        collections: [
          {
            name: 'recipes',
            type_name: 'recipe',
            fields: [{ name: 'title', kind: 'string', required: true }],
          },
        ],
      }),
    });
    assert.equal(first.status, 200, first.text);
  });

  after(async () => {
    if (hub) await hub.stop();
  });

  it('rejects manifest with unknown fields or trigger without matching permission with 400', async () => {
    const unknownField = await hub.installApp(adminToken, {
      'manifest.json': makeManifest({
        id: 'unknown-field-app',
        unknown_extra_property: true,
      }),
    });
    assert.equal(unknownField.status, 400, unknownField.text);

    const missingPerm = await hub.installApp(adminToken, {
      'manifest.json': makeManifest({
        id: 'unpermitted-trigger',
        permissions: [],
        handlers: [
          {
            id: 'watch',
            file: 'handlers/watch.js',
            triggers: [{ collection: 'recipes', on: ['create'] }],
          },
        ],
      }),
      'handlers/watch.js': 'function run() {}',
    });
    assert.equal(missingPerm.status, 400, missingPerm.text);
  });

  it('hyphenated app_id collision sanitizes target collection name to underscores', async () => {
    const res = await hub.installApp(adminToken, {
      'manifest.json': makeManifest({
        id: 'family-recipes',
        display_name: 'Family Recipes',
        permissions: ['recipes:write'],
        collections: [
          {
            name: 'recipes',
            type_name: 'recipe',
            fields: [{ name: 'title', kind: 'string', required: true }],
          },
        ],
      }),
    });
    assert.equal(res.status, 200, res.text);

    const binds = await hub.json('/v1/bindings?app=family-recipes', { token: adminToken });
    assert.equal(binds.status, 200);
    assert.equal(binds.data.results.length, 1);
    assert.equal(binds.data.results[0].target_collection, 'family_recipes_recipes');
    assert.equal(binds.data.results[0].target_collection.includes('-'), false);
  });

  it('rejects POST /v1/bindings with invalid CEL filter or invalid field_map target (400) and nonexistent target_collection (404)', async () => {
    const badCel = await hub.json('/v1/bindings', {
      method: 'POST',
      token: adminToken,
      body: {
        app_id: 'family-recipes',
        app_collection: 'alt',
        schema_version: 1,
        target_collection: 'recipes',
        filter: 'title == (unclosed',
        defaults: {},
        field_map: {},
      },
    });
    assert.equal(badCel.status, 400, badCel.text);

    const badMap = await hub.json('/v1/bindings', {
      method: 'POST',
      token: adminToken,
      body: {
        app_id: 'family-recipes',
        app_collection: 'alt',
        schema_version: 1,
        target_collection: 'recipes',
        defaults: {},
        field_map: { label: 'nonexistent_target_field' },
      },
    });
    assert.equal(badMap.status, 400, badMap.text);

    const missingTarget = await hub.json('/v1/bindings', {
      method: 'POST',
      token: adminToken,
      body: {
        app_id: 'family-recipes',
        app_collection: 'alt',
        schema_version: 1,
        target_collection: 'no_such_collection',
        defaults: {},
        field_map: {},
      },
    });
    assert.equal(missingTarget.status, 404, missingTarget.text);
  });

  it('rejects non-admin GET, POST, and DELETE /v1/bindings with 403', async () => {
    const g = await hub.json('/v1/bindings', { token: memberToken });
    assert.equal(g.status, 403);

    const p = await hub.json('/v1/bindings', {
      method: 'POST',
      token: memberToken,
      body: {
        app_id: 'first-cook',
        app_collection: 'x',
        schema_version: 1,
        target_collection: 'recipes',
        defaults: {},
        field_map: {},
      },
    });
    assert.equal(p.status, 403);

    const d = await hub.json('/v1/bindings/nonexistent', {
      method: 'DELETE',
      token: memberToken,
    });
    assert.equal(d.status, 403);
  });

  it('rejects invalid data parameter on POST /v1/apps/{id}:uninstall with 400', async () => {
    const res = await hub.json('/v1/apps/family-recipes:uninstall', {
      method: 'POST',
      token: adminToken,
      body: { data: 'purge_everything' },
    });
    assert.equal(res.status, 400, res.text);
  });
});

// ===========================================================================
// Task 03 Boundaries — Runtime Binding Translation & Sync (5 tests)
// ===========================================================================
describe('Task 03 Boundaries — Runtime Binding Translation & Sync', () => {
  let hub;
  let adminToken;
  let appAToken;
  let appBToken;
  let groceryTaskId;
  let choreTaskId;

  before(async () => {
    hub = await startHub();
    adminToken = (await hub.setup({ homestead_name: 'T03 Bounds' })).token;

    await hub.installApp(adminToken, {
      'manifest.json': makeManifest({
        id: 'tasks-core',
        display_name: 'Tasks Core',
        permissions: ['tasks:write'],
        collections: [
          {
            name: 'tasks',
            type_name: 'task',
            fields: [
              { name: 'title', kind: 'string', required: true },
              { name: 'notes', kind: 'string', required: false },
              { name: 'list', kind: 'string', required: false },
            ],
          },
        ],
      }),
    });

    const installB = await hub.installApp(
      adminToken,
      {
        'manifest.json': makeManifest({
          id: 'chores-bound',
          display_name: 'Chores Bound',
          permissions: ['chores:write', 'people:read'],
          collections: [
            {
              name: 'chores',
              type_name: 'chore',
              fields: [
                { name: 'label', kind: 'string', required: true },
                { name: 'hint', kind: 'string', required: false },
                { name: 'points', kind: 'number', required: false },
              ],
            },
          ],
        }),
      },
      {
        chores: collectionResolutions.bindExisting({
          target_collection: 'tasks',
          filter: 'list == "Chores"',
          defaults: { list: 'Chores' },
          field_map: {
            label: 'title',
            hint: 'notes',
            points: 'ext.chores_bound.points',
          },
        }),
      },
    );
    assert.equal(installB.status, 200, installB.text);

    appAToken = (await hub.issueAppToken(adminToken, 'tasks-core')).token;
    appBToken = (await hub.issueAppToken(adminToken, 'chores-bound')).token;

    const groc = await hub.json('/v1/tasks', {
      method: 'POST',
      token: appAToken,
      body: { title: 'Secret Groceries', list: 'Groceries' },
    });
    groceryTaskId = groc.data.id;

    const chore = await hub.json('/v1/chores', {
      method: 'POST',
      token: appBToken,
      body: { label: 'Sweep floor', hint: 'Use broom', points: 50 },
    });
    choreTaskId = chore.data.id;
  });

  after(async () => {
    if (hub) await hub.stop();
  });

  it('GET, PATCH, and DELETE on record outside binding.filter return 404 with zero existence leak', async () => {
    const g = await hub.json(`/v1/chores/${groceryTaskId}`, { token: appBToken });
    assert.equal(g.status, 404, g.text);

    const p = await hub.json(`/v1/chores/${groceryTaskId}`, {
      method: 'PATCH',
      token: appBToken,
      headers: { 'Content-Type': 'application/merge-patch+json' },
      body: { label: 'Hacked' },
    });
    assert.equal(p.status, 404, p.text);

    const d = await hub.json(`/v1/chores/${groceryTaskId}`, {
      method: 'DELETE',
      token: appBToken,
    });
    assert.equal(d.status, 404, d.text);
  });

  it('GET /v1/changes never leaks records that never matched binding.filter', async () => {
    const cur = await hub.json('/v1/changes', { token: appBToken });
    const since = cur.data.next_cursor;

    const neverMatched = await hub.json('/v1/tasks', {
      method: 'POST',
      token: appAToken,
      body: { title: 'Private Errand', list: 'Errands' },
    });
    await hub.json(`/v1/tasks/${neverMatched.data.id}`, {
      method: 'PATCH',
      token: appAToken,
      headers: { 'Content-Type': 'application/merge-patch+json' },
      body: { notes: 'Still not a chore' },
    });

    const feed = await hub.json(`/v1/changes?since=${encodeURIComponent(since)}`, {
      token: appBToken,
    });
    assert.equal(feed.status, 200);
    assert.equal(
      feed.data.results.some((e) => e.path.endsWith(`/${neverMatched.data.id}`)),
      false,
      `never-matched record leaked into /v1/changes: ${feed.text}`,
    );
  });

  it('PATCH with null through binding deletes both ext.<ns> field and mapped optional target field', async () => {
    const p = await hub.json(`/v1/chores/${choreTaskId}`, {
      method: 'PATCH',
      token: appBToken,
      headers: { 'Content-Type': 'application/merge-patch+json' },
      body: { points: null, hint: null },
    });
    assert.equal(p.status, 200, p.text);
    assert.equal(p.data.points, undefined);
    assert.equal(p.data.hint, undefined);

    const raw = await hub.json(`/v1/tasks/${choreTaskId}`, { token: appAToken });
    assert.equal(raw.data.notes, undefined);
    assert.equal(raw.data.ext?.chores_bound?.points, undefined);
  });

  it('If-Match stale ETag conflict returns 412 across bound apps', async () => {
    const readB = await hub.json(`/v1/chores/${choreTaskId}`, { token: appBToken });
    const staleEtag = readB.data.etag;

    // App A advances underlying revision
    const upA = await hub.json(`/v1/tasks/${choreTaskId}`, {
      method: 'PATCH',
      token: appAToken,
      headers: { 'Content-Type': 'application/merge-patch+json' },
      body: { title: 'Sweep porch' },
    });
    assert.equal(upA.status, 200);

    // App B tries to PATCH with stale ETag
    const conflict = await hub.json(`/v1/chores/${choreTaskId}`, {
      method: 'PATCH',
      token: appBToken,
      headers: {
        'Content-Type': 'application/merge-patch+json',
        'If-Match': staleEtag,
      },
      body: { label: 'Conflicting edit' },
    });
    assert.equal(conflict.status, 412, conflict.text);
  });

  it('binding.defaults apply only on create and never overwrite on PATCH, while unbound people:read passes through directly', async () => {
    // Direct passthrough on unbound collection `people`
    const people = await hub.json('/v1/people', { token: appBToken });
    assert.equal(people.status, 200, people.text);
    assert.ok(people.data.results.some((p) => p.id === 'alex'));

    // Create a second binding with default notes="Initial" to verify PATCH doesn't re-apply defaults
    await hub.json('/v1/bindings', {
      method: 'POST',
      token: adminToken,
      body: {
        app_id: 'chores-bound',
        app_collection: 'chores',
        schema_version: 1,
        target_collection: 'tasks',
        filter: 'list == "Chores"',
        defaults: { list: 'Chores', notes: 'Default Note' },
        field_map: {
          label: 'title',
          hint: 'notes',
          points: 'ext.chores_bound.points',
        },
      },
    });

    const created = await hub.json('/v1/chores', {
      method: 'POST',
      token: appBToken,
      body: { label: 'Wash dishes' },
    });
    assert.equal(created.status, 200);
    assert.equal(created.data.hint, 'Default Note');

    // Clear hint via PATCH; subsequent PATCH of label must NOT restore 'Default Note'
    await hub.json(`/v1/chores/${created.data.id}`, {
      method: 'PATCH',
      token: appBToken,
      headers: { 'Content-Type': 'application/merge-patch+json' },
      body: { hint: null },
    });
    const patched = await hub.json(`/v1/chores/${created.data.id}`, {
      method: 'PATCH',
      token: appBToken,
      headers: { 'Content-Type': 'application/merge-patch+json' },
      body: { label: 'Wash pots' },
    });
    assert.equal(patched.status, 200);
    assert.equal(patched.data.hint, undefined);
  });
});

// ===========================================================================
// Task 04 Boundaries — Native Sign-In Schema Handshake & Overlaps (5 tests)
// ===========================================================================
describe('Task 04 Boundaries — Native Sign-In Schema Handshake & Overlaps', () => {
  let hub;
  let adminToken;
  let memberToken;

  const validColl = [
    {
      name: 'habits',
      type_name: 'habit',
      fields: [{ name: 'title', kind: 'string', required: true }],
    },
  ];

  before(async () => {
    hub = await startHub();
    adminToken = (await hub.setup({ homestead_name: 'T04 Bounds' })).token;
    memberToken = (
      await hub.createPersonAndClaim(adminToken, {
        id: 'member4',
        display_name: 'Member Four',
        role: 'member',
      })
    ).token;
  });

  after(async () => {
    if (hub) await hub.stop();
  });

  it('POST /oauth/register with invalid collection spec returns 400 OAuth error JSON', async () => {
    const res = await hub.json('/oauth/register', {
      method: 'POST',
      body: {
        client_name: 'Bad Schema App',
        redirect_uris: ['app.bad:/oauth'],
        schema_version: 1,
        collections: [
          {
            name: 'people', // reserved name!
            type_name: 'person',
            fields: [{ name: 'title', kind: 'string', required: true }],
          },
        ],
      },
    });
    assert.equal(res.status, 400, res.text);
    assert.equal(typeof res.data.error, 'string');
    assert.equal(typeof res.data.error_description, 'string');
  });

  it('POST /oauth/token rejects JSON body and rejects mismatched PKCE code_verifier with 400', async () => {
    const reg = await hub.json('/oauth/register', {
      method: 'POST',
      body: {
        client_name: 'PKCE Strict',
        redirect_uris: ['http://127.0.0.1:43999/cb'],
        schema_version: 1,
        collections: validColl,
      },
    });
    assert.equal(reg.status, 201);
    const { challenge } = pkcePair();

    const qs = new URLSearchParams({
      response_type: 'code',
      client_id: reg.data.client_id,
      redirect_uri: 'http://127.0.0.1:43999/cb',
      code_challenge: challenge,
      code_challenge_method: 'S256',
      scope: 'habits:write',
    });
    const authRes = await hub.request(`/oauth/authorize?${qs.toString()}`);
    assert.equal(authRes.status, 302);
    const reqId = String(authRes.headers.location).match(/#\/(?:authorize|oauth)\/([^/?#]+)/)[1];

    const appRes = await hub.json(`/v1/oauth-requests/${reqId}:approve`, {
      method: 'POST',
      token: adminToken,
      body: {},
    });
    const code = new URL(appRes.data.redirect_uri).searchParams.get('code');

    // JSON body must fail
    const jsonAttempt = await hub.json('/oauth/token', {
      method: 'POST',
      body: {
        grant_type: 'authorization_code',
        code,
        client_id: reg.data.client_id,
        redirect_uri: 'http://127.0.0.1:43999/cb',
        code_verifier: 'wrong_verifier_1234567890123456789012345678901234',
      },
    });
    assert.equal(jsonAttempt.status, 400);

    // Form-urlencoded with wrong PKCE verifier must fail
    const wrongForm = new URLSearchParams({
      grant_type: 'authorization_code',
      code,
      client_id: reg.data.client_id,
      redirect_uri: 'http://127.0.0.1:43999/cb',
      code_verifier: 'wrong_verifier_1234567890123456789012345678901234',
    });
    const badPkce = await hub.json('/oauth/token', {
      method: 'POST',
      headers: { 'Content-Type': 'application/x-www-form-urlencoded' },
      rawBody: wrongForm.toString(),
    });
    assert.equal(badPkce.status, 400);
    assert.equal(badPkce.data.error, 'invalid_grant');
  });

  it('member-approved native app stays in pending household_approval state and blocks record access until admin approves', async () => {
    const flow = await hub.oauthFlow({
      clientName: 'Pending Native',
      redirectUri: 'app.pending:/oauth',
      scope: 'habits:write',
      schemaVersion: 1,
      collections: validColl,
      approverToken: memberToken,
      stopBeforeAdminApprove: true,
    });
    assert.equal(flow.session.household_approval.state, 'pending');

    const blocked = await hub.json('/v1/habits', {
      method: 'POST',
      token: flow.accessToken,
      body: { title: 'Blocked Habit' },
    });
    assert.equal(blocked.status, 403, blocked.text);
  });

  it('admin declining POST /v1/app-approvals/{key}:decline keeps access blocked', async () => {
    const flow = await hub.oauthFlow({
      clientName: 'Declined Native',
      redirectUri: 'app.declined:/oauth',
      scope: 'habits:write',
      schemaVersion: 1,
      collections: validColl,
      approverToken: memberToken,
      stopBeforeAdminApprove: true,
    });
    const approvals = await hub.json('/v1/app-approvals', { token: adminToken });
    const entry = approvals.data.results.find((a) => a.client_id === flow.clientId);
    assert.ok(entry);

    const dec = await hub.json(`/v1/app-approvals/${entry.app_key}:decline`, {
      method: 'POST',
      token: adminToken,
      body: {},
    });
    assert.equal(dec.status, 200, dec.text);
    assert.equal(dec.data.state, 'declined');

    const blocked = await hub.json('/v1/habits', {
      method: 'POST',
      token: flow.accessToken,
      body: { title: 'Denied' },
    });
    assert.equal(blocked.status, 403);
  });

  it('non-admin calling POST /v1/app-approvals/{key}:approve returns 403', async () => {
    const approvals = await hub.json('/v1/app-approvals', { token: adminToken });
    const anyEntry = approvals.data.results[0];
    assert.ok(anyEntry);

    const res = await hub.json(`/v1/app-approvals/${anyEntry.app_key}:approve`, {
      method: 'POST',
      token: memberToken,
      body: {},
    });
    assert.equal(res.status, 403);
  });
});

// ===========================================================================
// Task 05 Boundaries — Two-Tier Schema Evolution (5 tests)
// ===========================================================================
describe('Task 05 Boundaries — Two-Tier Schema Evolution', () => {
  let hub;
  let adminToken;
  let memberToken;
  let app1Token;
  let app1Id;
  let app2Token;

  const baseSchema = [
    {
      name: 'cards',
      type_name: 'card',
      fields: [
        { name: 'title', kind: 'string', required: true },
        { name: 'color', kind: 'enum', values: ['red', 'blue'], required: false },
        { name: 'rank', kind: 'number', required: false },
      ],
    },
  ];

  before(async () => {
    hub = await startHub();
    adminToken = (await hub.setup({ homestead_name: 'T05 Bounds' })).token;
    memberToken = (
      await hub.createPersonAndClaim(adminToken, {
        id: 'member5',
        display_name: 'Member Five',
        role: 'member',
      })
    ).token;

    const f1 = await hub.oauthFlow({
      clientName: 'CardsApp1',
      redirectUri: 'app.cards1:/oauth',
      scope: 'cards:write',
      schemaVersion: 1,
      collections: baseSchema,
      approverToken: adminToken,
    });
    app1Token = f1.accessToken;
    app1Id = f1.appId;

    const f2 = await hub.oauthFlow({
      clientName: 'CardsApp2',
      redirectUri: 'app.cards2:/oauth',
      scope: 'other_items:write',
      schemaVersion: 1,
      collections: [
        {
          name: 'other_items',
          type_name: 'other_item',
          fields: [{ name: 'title', kind: 'string', required: true }],
        },
      ],
      approverToken: adminToken,
    });
    app2Token = f2.accessToken;

    // Seed an existing record to confirm breaking syncSchema does not mutate records
    const rec = await hub.json('/v1/cards', {
      method: 'POST',
      token: app1Token,
      body: { title: 'Ace', color: 'red', rank: 1 },
    });
    assert.equal(rec.status, 200);
  });

  after(async () => {
    if (hub) await hub.stop();
  });

  it('duplicate breaking :syncSchema calls reuse the same open schema_migration proposal', async () => {
    const breakingBody = {
      schema_version: 2,
      collections: [
        {
          name: 'cards',
          type_name: 'card',
          fields: [
            { name: 'title', kind: 'string', required: true },
            { name: 'color', kind: 'enum', values: ['red'], required: false }, // removed 'blue'
            { name: 'rank', kind: 'number', required: false },
          ],
        },
      ],
    };

    const first = await hub.json(`/v1/apps/${app1Id}:syncSchema`, {
      method: 'POST',
      token: app1Token,
      body: breakingBody,
    });
    assert.equal(first.status, 200, first.text);
    assert.equal(first.data.status, 'pending_approval');

    const second = await hub.json(`/v1/apps/${app1Id}:syncSchema`, {
      method: 'POST',
      token: app1Token,
      body: breakingBody,
    });
    assert.equal(second.status, 200, second.text);
    assert.equal(second.data.status, 'pending_approval');
    assert.equal(second.data.proposal, first.data.proposal);

    // Reject so subsequent tests start clean
    const rej = await hub.json(`/v1/${first.data.proposal}:reject`, {
      method: 'POST',
      token: adminToken,
      body: { reason: 'cleanup' },
    });
    assert.equal(rej.status, 200);
  });

  it('downgraded schema_version or invalid collection spec on :syncSchema returns 400', async () => {
    const badSpec = await hub.json(`/v1/apps/${app1Id}:syncSchema`, {
      method: 'POST',
      token: app1Token,
      body: {
        schema_version: 2,
        collections: [
          {
            name: 'people',
            type_name: 'person',
            fields: [{ name: 'title', kind: 'string', required: true }],
          },
        ],
      },
    });
    assert.equal(badSpec.status, 400, badSpec.text);

    // Advance to v2 additively, then attempt downgrade to v1
    const v2 = await hub.json(`/v1/apps/${app1Id}:syncSchema`, {
      method: 'POST',
      token: app1Token,
      body: {
        schema_version: 2,
        collections: [
          {
            name: 'cards',
            type_name: 'card',
            fields: [
              ...baseSchema[0].fields,
              { name: 'subtitle', kind: 'string', required: false },
            ],
          },
        ],
      },
    });
    assert.equal(v2.status, 200);
    assert.equal(v2.data.status, 'applied');

    const downgrade = await hub.json(`/v1/apps/${app1Id}:syncSchema`, {
      method: 'POST',
      token: app1Token,
      body: { schema_version: 1, collections: baseSchema },
    });
    assert.equal(downgrade.status, 400, downgrade.text);
  });

  it('unauthorized caller (other app or member) calling :syncSchema returns 403', async () => {
    const fromOtherApp = await hub.json(`/v1/apps/${app1Id}:syncSchema`, {
      method: 'POST',
      token: app2Token,
      body: { schema_version: 3, collections: baseSchema },
    });
    assert.equal(fromOtherApp.status, 403);

    const fromMember = await hub.json(`/v1/apps/${app1Id}:syncSchema`, {
      method: 'POST',
      token: memberToken,
      body: { schema_version: 3, collections: baseSchema },
    });
    assert.equal(fromMember.status, 403);
  });

  it('every breaking change category returns pending_approval without mutating existing records', async () => {
    const currentFields = [
      ...baseSchema[0].fields,
      { name: 'subtitle', kind: 'string', required: false },
    ];
    const cases = [
      {
        label: 'field kind change',
        fields: currentFields.map((f) => (f.name === 'rank' ? { ...f, kind: 'string' } : f)),
      },
      {
        label: 'enum value removed',
        fields: currentFields.map((f) => (f.name === 'color' ? { ...f, values: ['red'] } : f)),
      },
      {
        label: 'field removed',
        fields: currentFields.filter((f) => f.name !== 'rank'),
      },
      {
        label: 'new required field',
        fields: [...currentFields, { name: 'mandatory_code', kind: 'string', required: true }],
      },
      {
        label: 'tighten required false -> true',
        fields: currentFields.map((f) => (f.name === 'rank' ? { ...f, required: true } : f)),
      },
    ];

    let ver = 3;
    for (const tc of cases) {
      const res = await hub.json(`/v1/apps/${app1Id}:syncSchema`, {
        method: 'POST',
        token: app1Token,
        body: {
          schema_version: ver++,
          collections: [{ name: 'cards', type_name: 'card', fields: tc.fields }],
        },
      });
      assert.equal(res.status, 200, `${tc.label}: ${res.text}`);
      assert.equal(res.data.status, 'pending_approval', `${tc.label} must be pending_approval: ${res.text}`);

      // Reject proposal before next case
      await hub.json(`/v1/${res.data.proposal}:reject`, {
        method: 'POST',
        token: adminToken,
        body: { reason: tc.label },
      });
    }

    // Existing record remains untouched
    const list = await hub.json('/v1/cards', { token: adminToken });
    assert.equal(list.data.results.length, 1);
    assert.equal(list.data.results[0].rank, 1);
    assert.equal(list.data.results[0].color, 'red');
  });

  it('approving an already-rejected schema_migration proposal returns 412', async () => {
    const sync = await hub.json(`/v1/apps/${app1Id}:syncSchema`, {
      method: 'POST',
      token: app1Token,
      body: {
        schema_version: 99,
        collections: [
          {
            name: 'cards',
            type_name: 'card',
            fields: [{ name: 'title', kind: 'string', required: true }],
          },
        ],
      },
    });
    assert.equal(sync.data.status, 'pending_approval');

    const rej = await hub.json(`/v1/${sync.data.proposal}:reject`, {
      method: 'POST',
      token: adminToken,
      body: {},
    });
    assert.equal(rej.status, 200);

    const reApprove = await hub.json(`/v1/${sync.data.proposal}:approve`, {
      method: 'POST',
      token: adminToken,
      body: {},
    });
    assert.equal(reApprove.status, 412, reApprove.text);
  });
});

// ===========================================================================
// Task 06 Boundaries — Agent Meshing, Generic Steward & Bridges (5 tests)
// ===========================================================================
describe('Task 06 Boundaries — Agent Meshing, Generic Steward & Bridges', () => {
  let hub;
  let adminToken;
  let memberToken;

  before(async () => {
    hub = await startHub();
    adminToken = (await hub.setup({ homestead_name: 'T06 Bounds' })).token;
    memberToken = (
      await hub.createPersonAndClaim(adminToken, {
        id: 'member6',
        display_name: 'Member Six',
        role: 'member',
      })
    ).token;

    const regA = await hub.json('/v1/types', {
      method: 'POST',
      token: adminToken,
      body: {
        name: 'ping_a',
        type_name: 'ping_a',
        fields: [{ name: 'n', kind: 'number', required: true }],
      },
    });
    assert.equal(regA.status, 200, regA.text);
    const regB = await hub.json('/v1/types', {
      method: 'POST',
      token: adminToken,
      body: {
        name: 'ping_b',
        type_name: 'ping_b',
        fields: [{ name: 'n', kind: 'number', required: true }],
      },
    });
    assert.equal(regB.status, 200, regB.text);
  });

  after(async () => {
    if (hub) await hub.stop();
  });

  it('cross-app bridge cycle stops cleanly at max trigger depth 4 without infinite loop', async () => {
    const instA = await hub.installApp(adminToken, {
      'manifest.json': makeManifest({
        id: 'bridge-a',
        display_name: 'Bridge A',
        permissions: ['ping_a:read', 'ping_b:write'],
        handlers: [
          {
            id: 'a-to-b',
            file: 'handlers/a.js',
            triggers: [{ collection: 'ping_a', on: ['create'] }],
          },
        ],
      }),
      'handlers/a.js': `
function run(event) {
  homestead.records.create('ping_b', { n: (event.record.n || 0) + 1 });
}
`,
    });
    assert.equal(instA.status, 200, instA.text);

    const instB = await hub.installApp(adminToken, {
      'manifest.json': makeManifest({
        id: 'bridge-b',
        display_name: 'Bridge B',
        permissions: ['ping_b:read', 'ping_a:write'],
        handlers: [
          {
            id: 'b-to-a',
            file: 'handlers/b.js',
            triggers: [{ collection: 'ping_b', on: ['create'] }],
          },
        ],
      }),
      'handlers/b.js': `
function run(event) {
  homestead.records.create('ping_a', { n: (event.record.n || 0) + 1 });
}
`,
    });
    assert.equal(instB.status, 200, instB.text);

    const seed = await hub.json('/v1/ping_a', {
      method: 'POST',
      token: adminToken,
      body: { n: 0 },
    });
    assert.equal(seed.status, 200, seed.text);

    const countTotal = async () => {
      const listA = await hub.json('/v1/ping_a', { token: adminToken });
      const listB = await hub.json('/v1/ping_b', { token: adminToken });
      assert.equal(listA.status, 200, listA.text);
      assert.equal(listB.status, 200, listB.text);
      return listA.data.results.length + listB.data.results.length;
    };

    // 1. Wait for at least one bridge hop to land (eliminates slow-host flake)
    await waitFor(async () => (await countTotal()) >= 2, {
      timeoutMs: 8000,
      intervalMs: 50,
      label: 'cross-app bridge cycle first hop',
    });

    // 2. Prove termination: wait for 400ms quiet window with no further growth;
    //    return sentinel immediately if total ever exceeds depth-4 ceiling (> 6)
    let prev = await countTotal();
    let stableSince = Date.now();
    const outcome = await waitFor(
      async () => {
        const cur = await countTotal();
        if (cur > 6) return { exceeded: true, total: cur };
        if (cur !== prev) {
          prev = cur;
          stableSince = Date.now();
          return false;
        }
        return Date.now() - stableSince >= 400 ? { exceeded: false, total: cur } : false;
      },
      { timeoutMs: 8000, intervalMs: 80, label: 'cross-app bridge cycle to stabilize' },
    );
    assert.equal(
      outcome.exceeded,
      false,
      `bridge cycle exceeded depth cap 4! total=${outcome.total}`,
    );
    assert.ok(
      outcome.total >= 2 && outcome.total <= 6,
      `expected 2..=6 bridge records, got total=${outcome.total}`,
    );
  });

  it('app own writes (actor == apps/{id}) never re-fire its own triggers', async () => {
    const inst = await hub.installApp(adminToken, {
      'manifest.json': makeManifest({
        id: 'self-echo',
        display_name: 'Self Echo',
        permissions: ['echoes:write'],
        collections: [
          {
            name: 'echoes',
            type_name: 'echo',
            fields: [{ name: 'msg', kind: 'string', required: true }],
          },
        ],
        handlers: [
          {
            id: 'on-echo',
            file: 'handlers/echo.js',
            triggers: [{ collection: 'echoes', on: ['create'] }],
          },
        ],
      }),
      'handlers/echo.js': `
function run(event) {
  const s = homestead.state.get();
  const count = (s.runs || 0) + 1;
  homestead.state.update({ runs: count });
  homestead.records.create('echoes', { msg: 'from-self-' + count });
}
`,
    });
    assert.equal(inst.status, 200, inst.text);

    const seed = await hub.json('/v1/echoes', {
      method: 'POST',
      token: adminToken,
      body: { msg: 'initial-human' },
    });
    assert.equal(seed.status, 200, seed.text);

    // Wait for the initial human-triggered run to land
    await waitFor(
      async () => {
        const st = await hub.json('/v1/apps/self-echo/state', { token: adminToken });
        return st.status === 200 && (st.data.values?.runs ?? 0) >= 1;
      },
      { timeoutMs: 8000, intervalMs: 50, label: 'self-echo initial trigger run' },
    );

    // Confirm quiescence after quiet window: self-write must never re-trigger own handler
    await sleep(400);
    const state = await hub.json('/v1/apps/self-echo/state', { token: adminToken });
    assert.equal(state.status, 200, state.text);
    assert.equal(state.data.values.runs, 1, 'self write must NOT re-trigger own handler');

    const echoes = await hub.json('/v1/echoes', { token: adminToken });
    assert.equal(echoes.status, 200, echoes.text);
    assert.equal(echoes.data.results.length, 2, 'expected initial-human + exactly 1 self-written echo');
  });

  it('Generic Steward skips people collection completely and never proposes merging people', async () => {
    // Create two people with identical display_name
    await hub.json('/v1/people?id=sam1', {
      method: 'POST',
      token: adminToken,
      body: { display_name: 'Sam Smith', role: 'member' },
    });
    await hub.json('/v1/people?id=sam2', {
      method: 'POST',
      token: adminToken,
      body: { display_name: 'Sam Smith', role: 'member' },
    });

    const steward = await hub.json('/v1/homestead:runSteward', {
      method: 'POST',
      token: adminToken,
      body: {},
    });
    assert.equal(steward.status, 200, steward.text);

    for (const pPath of steward.data.proposed || []) {
      const p = await hub.json(`/v1/${pPath}`, { token: adminToken });
      assert.equal(JSON.stringify(p.data).includes('people/sam'), false);
    }
  });

  it('homestead.links.create with invalid path or unauthorized collection fails cleanly inside handler', async () => {
    const inst = await hub.installApp(adminToken, {
      'manifest.json': makeManifest({
        id: 'bad-links',
        display_name: 'Bad Links',
        permissions: ['echoes:read'],
        handlers: [
          { id: 'bad-path', file: 'handlers/bad.js', from_pages: true },
          { id: 'no-perm', file: 'handlers/noperm.js', from_pages: true },
        ],
      }),
      'handlers/bad.js': `
function run() {
  homestead.links.create('not-a-valid-path', 'rel', 'also-bad');
}
`,
      'handlers/noperm.js': `
function run() {
  homestead.links.create('ping_a/xx12345678', 'rel', 'ping_b/yy12345678');
}
`,
    });
    assert.equal(inst.status, 200, inst.text);

    const r1 = await hub.json('/v1/apps/bad-links:runHandler', {
      method: 'POST',
      token: adminToken,
      body: { handler: 'bad-path' },
    });
    assert.equal(r1.status, 200);
    assert.equal(r1.data.status, 'failed');
    assert.ok(r1.data.error);

    const r2 = await hub.json('/v1/apps/bad-links:runHandler', {
      method: 'POST',
      token: adminToken,
      body: { handler: 'no-perm' },
    });
    assert.equal(r2.status, 200);
    assert.equal(r2.data.status, 'failed');
    assert.ok(r2.data.error);
  });

  it('MCP list_schemas and propose_binding reject unauthenticated calls (401) and unauthorized scopes (isError=true)', async () => {
    // Unauthenticated -> 401
    const unauth = await hub.request('/mcp', {
      method: 'POST',
      body: { jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name: 'list_schemas', arguments: {} } },
    });
    assert.equal(unauth.status, 401);

    // Member token (lacks proposals:write / admin) calling propose_binding -> isError: true
    const denied = await hub.mcpCallTool(
      memberToken,
      'propose_binding',
      {
        title: 'Unauthorized',
        app_id: 'self-echo',
        app_collection: 'echoes',
        schema_version: 1,
        target_collection: 'ping_a',
        field_map: {},
      },
      2,
    );
    assert.equal(denied.isError, true, `expected isError=true for member propose_binding: ${denied.rawText}`);
  });
});

// ===========================================================================
// Task 07 Boundaries — Web SDK, Dynamic .d.ts & UI Kit (5 tests)
// ===========================================================================
describe('Task 07 Boundaries — Web SDK, Dynamic .d.ts & UI Kit', () => {
  let hub;
  let adminToken;
  let app1PageToken;
  let app2PageToken;

  before(async () => {
    hub = await startHub();
    adminToken = (await hub.setup({ homestead_name: 'T07 Bounds' })).token;

    // App 1: NO notifications:write permission, NO surfaces declared
    await hub.installApp(adminToken, {
      'manifest.json': makeManifest({
        id: 'restricted-ui',
        display_name: 'Restricted UI',
        permissions: ['items:write'],
        collections: [
          {
            name: 'items',
            type_name: 'item',
            fields: [{ name: 'name', kind: 'string', required: true }],
          },
        ],
        pages: { entry: 'index.html' },
      }),
      'index.html': '<h1>Restricted</h1>',
    });

    // App 2: Has a surface
    await hub.installApp(adminToken, {
      'manifest.json': makeManifest({
        id: 'other-ui',
        display_name: 'Other UI',
        permissions: ['notifications:write'],
        pages: { entry: 'index.html' },
        surfaces: [{ id: 'card', display_name: 'Card', page: 'card.html' }],
      }),
      'index.html': '<h1>Other</h1>',
      'card.html': '<p>Card</p>',
    });

    app1PageToken = (await hub.authorizePage(adminToken, 'restricted-ui')).token;
    app2PageToken = (await hub.authorizePage(adminToken, 'other-ui')).token;
  });

  after(async () => {
    if (hub) await hub.stop();
  });

  it('page calling POST /v1/apps/{id}:notify without notifications:write returns 403', async () => {
    const res = await hub.json('/v1/apps/restricted-ui:notify', {
      method: 'POST',
      token: app1PageToken,
      body: { people: ['people/alex'], message: 'Unauthorized ping' },
    });
    assert.equal(res.status, 403, res.text);
  });

  it('page calling POST /v1/apps/{id}:publishSurface for undeclared surface returns 400 and wrong app ID returns 403', async () => {
    const undeclared = await hub.json('/v1/apps/other-ui:publishSurface', {
      method: 'POST',
      token: app2PageToken,
      body: { surface: 'missing_surface', people: ['people/alex'], data: {} },
    });
    assert.equal(undeclared.status, 400, undeclared.text);

    const crossApp = await hub.json('/v1/apps/other-ui:publishSurface', {
      method: 'POST',
      token: app1PageToken,
      body: { surface: 'card', people: ['people/alex'], data: {} },
    });
    assert.equal(crossApp.status, 403, crossApp.text);
  });

  it('unauthenticated GET /v1/types:typescript returns 401 and hub-origin GET /_homestead/ui.css returns 404', async () => {
    const unauth = await hub.request('/v1/types:typescript');
    assert.equal(unauth.status, 401);

    const hubOriginCss = await hub.request('/_homestead/ui.css', {
      hostHeader: `localhost:${hub.port}`,
    });
    assert.equal(hubOriginCss.status, 404);
  });

  it('sdk.js listAll() honors limit safety cap against live hub without infinite pagination', async () => {
    const sdkUrl = pathToFileURL(path.join(REPO_ROOT, 'sdk/js/homestead.js')).href;
    const { connect } = await import(sdkUrl);

    const hs = await connect(hub.sdkOptions('restricted-ui', app1PageToken));

    const createdIds = [];
    for (let i = 1; i <= 5; i += 1) {
      const rec = await hs.records.create('items', { name: `Cap Item ${i}` });
      createdIds.push(rec.id);
    }

    const capped = await hs.records.listAll('items', { maxPageSize: 1, limit: 3 });
    assert.equal(capped.length, 3, `expected limit: 3 to cap results, got ${capped.length}`);
    assert.equal(new Set(capped.map((r) => r.id)).size, 3, 'capped results must have distinct IDs');
    for (const r of capped) {
      assert.ok(createdIds.includes(r.id), `unexpected item id ${r.id}`);
    }

    const all = await hs.records.listAll('items', { maxPageSize: 2 });
    assert.equal(all.length, 5, `expected all 5 items from live hub, got ${all.length}`);
    for (const id of createdIds) {
      assert.ok(all.some((r) => r.id === id), `missing created item ${id} in listAll()`);
    }
  });

  it('sdk.js watch() stops cleanly on unsubscribe() mid-long-poll without further onChange callbacks', async () => {
    const sdkUrl = pathToFileURL(path.join(REPO_ROOT, 'sdk/js/homestead.js')).href;
    const { connect } = await import(sdkUrl);

    const hs = await connect(hub.sdkOptions('restricted-ui', app1PageToken));

    const curRes = await hub.json('/v1/changes', { token: app1PageToken });
    assert.equal(curRes.status, 200, curRes.text);

    let eventsAfterUnsub = 0;
    let unsubscribed = false;
    let unsub = null;
    try {
      unsub = hs.records.watch(
        'items',
        () => {
          if (unsubscribed) eventsAfterUnsub += 1;
        },
        { since: curRes.data.next_cursor },
      );

      unsubscribed = true;
      unsub();
      unsub = null;

      // Mutate after unsubscribe — callback must never fire
      await hs.records.create('items', { name: 'Post-unsub item' });
      await sleep(250);
      assert.equal(eventsAfterUnsub, 0);
    } finally {
      if (unsub) unsub();
    }
  });
});

// ===========================================================================
// Task 08 Boundaries — Native Client Parity (5 tests)
// ===========================================================================
describe('Task 08 Boundaries — Native Client Parity', () => {
  let hub;
  let adminToken;
  let appWithBlobs;
  let appNoBlobs;

  before(async () => {
    hub = await startHub();
    adminToken = (await hub.setup({ homestead_name: 'T08 Bounds' })).token;

    appWithBlobs = await hub.oauthFlow({
      clientName: 'BlobNative',
      redirectUri: 'app.blobnative:/oauth',
      scope: 'blobs:write',
      schemaVersion: 1,
      collections: [],
      approverToken: adminToken,
    });

    appNoBlobs = await hub.oauthFlow({
      clientName: 'NoBlobNative',
      redirectUri: 'app.noblob:/oauth',
      scope: 'people:read',
      schemaVersion: 1,
      collections: [],
      approverToken: adminToken,
    });
  });

  after(async () => {
    if (hub) await hub.stop();
  });

  it('POST /v1/blobs rejects empty body with 400 and missing blobs:write scope with 403', async () => {
    const empty = await hub.request('/v1/blobs', {
      method: 'POST',
      token: appWithBlobs.accessToken,
      headers: { 'Content-Type': 'text/plain' },
      rawBody: Buffer.alloc(0),
    });
    assert.equal(empty.status, 400, empty.text);

    const forbidden = await hub.request('/v1/blobs', {
      method: 'POST',
      token: appNoBlobs.accessToken,
      headers: { 'Content-Type': 'text/plain' },
      rawBody: Buffer.from('hello'),
    });
    assert.equal(forbidden.status, 403, forbidden.text);
  });

  it('PATCH /v1/apps/{id}/state with flat JSON missing values wrapper returns 400', async () => {
    const res = await hub.json(`/v1/apps/${appWithBlobs.appId}/state`, {
      method: 'PATCH',
      token: appWithBlobs.accessToken,
      body: { theme: 'dark' }, // missing "values" wrapper!
    });
    assert.equal(res.status, 400, res.text);
  });

  it('PATCH /v1/apps/{id}/state exceeding 256 KB returns 429 and cross-app state access returns 403', async () => {
    const huge = 'x'.repeat(270 * 1024);
    const overLimit = await hub.json(`/v1/apps/${appWithBlobs.appId}/state`, {
      method: 'PATCH',
      token: appWithBlobs.accessToken,
      body: { values: { big: huge } },
    });
    assert.equal(overLimit.status, 429, overLimit.text);

    const cross = await hub.json(`/v1/apps/${appWithBlobs.appId}/state`, {
      method: 'GET',
      token: appNoBlobs.accessToken,
    });
    assert.equal(cross.status, 403, cross.text);
  });

  it('GET /v1/blobs/{id}:download serves non-inline MIME as application/octet-stream with attachment disposition and sandbox CSP', async () => {
    const up = await hub.request('/v1/blobs', {
      method: 'POST',
      token: appWithBlobs.accessToken,
      headers: { 'Content-Type': 'text/html' },
      rawBody: Buffer.from('<script>alert(1)</script>'),
    });
    assert.equal(up.status, 200, up.text);

    const dl = await hub.request(`/v1/${up.json.path}:download`, {
      token: appWithBlobs.accessToken,
    });
    assert.equal(dl.status, 200);
    assert.equal(dl.headers['content-type'], 'application/octet-stream');
    assert.equal(dl.headers['content-disposition'], 'attachment');
    assert.equal(dl.headers['x-content-type-options'], 'nosniff');
    assert.match(String(dl.headers['content-security-policy']), /sandbox/);
  });

  it('homestead_address contract safely splits ports and never treats evil.local.attacker.com or localhost.evil.com as local', () => {
    const src = fs.readFileSync(
      path.join(REPO_ROOT, 'clients/homestead-client/src/lib.rs'),
      'utf8',
    );
    const extractRustFn = (signature) => {
      const start = src.indexOf(signature);
      if (start < 0) return '';
      const bStart = src.indexOf('{', start);
      let d = 0;
      let bEnd = bStart;
      for (let i = bStart; i < src.length; i += 1) {
        if (src[i] === '{') d += 1;
        else if (src[i] === '}') {
          d -= 1;
          if (d === 0) {
            bEnd = i + 1;
            break;
          }
        }
      }
      return src.slice(bStart, bEnd);
    };
    const mainBody = extractRustFn('pub fn homestead_address');
    assert.ok(mainBody.length > 0, 'homestead_address function not found in clients/homestead-client/src/lib.rs');
    const fnBody = [
      mainBody,
      extractRustFn('fn split_host_only'),
      extractRustFn('fn is_local_host'),
    ]
      .join('\n')
      .replace(/\/\*[\s\S]*?\*\//g, '')
      .replace(/\/\/[^\n]*/g, '');

    // 1. Must support .local via suffix/label check (not substring `.contains(".local")`)
    assert.ok(src.includes('.local'), 'homestead_address must support .local');
    assert.equal(
      /contains\([^)]*\.local/.test(fnBody),
      false,
      'homestead_address must not use substring contains(".local") (allows evil.local.attacker.com)',
    );
    assert.match(
      fnBody,
      /ends_with\s*\(|strip_suffix\s*\(|rsplit\s*\(/,
      'homestead_address must check .local as a host suffix/TLD',
    );

    // 2. Must isolate hostname from optional :port and forbid prefix-matching localhost/127.0.0.1
    assert.match(
      fnBody,
      /split_once\s*\(\s*['"]?:['"]?\s*\)|split\s*\(\s*['"]?:['"]?\s*\)|rsplit_once\s*\(\s*['"]?:['"]?\s*\)|host_str\s*\(/,
      'homestead_address must strip/split port before host checks',
    );
    assert.equal(
      /starts_with\s*\(\s*"localhost"\s*\)/.test(fnBody),
      false,
      'must not use starts_with("localhost") (allows localhost.evil.com)',
    );
    assert.equal(
      /starts_with\s*\(\s*"127\.0\.0\.1"\s*\)/.test(fnBody),
      false,
      'must not use starts_with("127.0.0.1") (allows 127.0.0.1.evil.com)',
    );
  });
});

// ===========================================================================
// Task 09 Boundaries — Examples, Console & Docs (5 tests)
// ===========================================================================
describe('Task 09 Boundaries — Examples, Console & Docs', () => {
  let hub;
  let adminToken;
  let memberToken;
  let appToken;

  before(async () => {
    hub = await startHub();
    adminToken = (await hub.setup({ homestead_name: 'T09 Bounds' })).token;
    memberToken = (
      await hub.createPersonAndClaim(adminToken, {
        id: 'member9',
        display_name: 'Member Nine',
        role: 'member',
      })
    ).token;

    await hub.installApp(adminToken, {
      'manifest.json': makeManifest({ id: 't09-app', display_name: 'T09 App' }),
    });
    appToken = (await hub.issueAppToken(adminToken, 't09-app')).token;
  });

  after(async () => {
    if (hub) await hub.stop();
  });

  it('POST /v1/apps:installExample rejects unknown id (404), missing id (400), and non-admin (403)', async () => {
    const unknown = await hub.json('/v1/apps:installExample', {
      method: 'POST',
      token: adminToken,
      body: { id: 'no-such-starter-app' },
    });
    assert.equal(unknown.status, 404, unknown.text);

    const missing = await hub.json('/v1/apps:installExample', {
      method: 'POST',
      token: adminToken,
      body: {},
    });
    assert.equal(missing.status, 400, missing.text);

    const nonAdmin = await hub.json('/v1/apps:installExample', {
      method: 'POST',
      token: memberToken,
      body: { id: 'grocery-list' },
    });
    assert.equal(nonAdmin.status, 403, nonAdmin.text);
  });

  it('GET /v1/examples rejects app tokens with 403', async () => {
    const res = await hub.json('/v1/examples', { token: appToken });
    assert.equal(res.status, 403, res.text);
  });

  it('console user-facing copy in app.js and index.html never uses the word "hub"', () => {
    const html = fs.readFileSync(path.join(REPO_ROOT, 'crates/hub/console/index.html'), 'utf8');
    const visibleHtml = html
      .replace(/<script[\s\S]*?<\/script>/gi, '')
      .replace(/<style[\s\S]*?<\/style>/gi, '')
      .replace(/<!--[\s\S]*?-->/g, '')
      .replace(/<[^>]+>/g, ' ');
    assert.equal(/\bhub\b/i.test(visibleHtml), false, 'index.html visible text must not say "hub"');

    const js = fs.readFileSync(path.join(REPO_ROOT, 'crates/hub/console/app.js'), 'utf8');
    const badStrings = findHubCopyViolations(js);
    assert.deepEqual(
      badStrings,
      [],
      `console app.js UI strings must never say "hub": ${JSON.stringify(badStrings)}`,
    );
  });

  it('console prettyValue handles null, empty objects/arrays, and deeply nested objects without [object Object]', () => {
    const js = fs.readFileSync(path.join(REPO_ROOT, 'crates/hub/console/app.js'), 'utf8');
    const start = js.indexOf('function prettyValue(');
    assert.ok(start !== -1, 'prettyValue function not found in console/app.js');

    // Extract balanced function body
    let braceStart = js.indexOf('{', start);
    let depth = 0;
    let end = braceStart;
    for (; end < js.length; end++) {
      if (js[end] === '{') depth += 1;
      else if (js[end] === '}') {
        depth -= 1;
        if (depth === 0) {
          end += 1;
          break;
        }
      }
    }
    const fnSrc = js.slice(start, end);
    const ctx = vm.createContext({
      when: (s) => `WHEN(${s})`,
      title: (s) => String(s).replace(/[_-]+/g, ' ').replace(/^./, (c) => c.toUpperCase()),
      Intl,
    });
    vm.runInContext(fnSrc, ctx);

    assert.equal(ctx.prettyValue(null), '');
    assert.equal(ctx.prettyValue(undefined), '');
    assert.equal(typeof ctx.prettyValue({}), 'string');
    assert.equal(typeof ctx.prettyValue([]), 'string');

    const nestedOut = String(
      ctx.prettyValue({ outer: { inner: [{ name: 'flour', grams: 500 }] } }),
    );
    assert.equal(nestedOut.includes('[object Object]'), false, `got ${nestedOut}`);
    assert.ok(nestedOut.includes('flour'));
  });

  it('examples/ files stay strictly synced with crates/core/src/examples.rs', () => {
    const examplesRs = fs.readFileSync(path.join(REPO_ROOT, 'crates/core/src/examples.rs'), 'utf8');
    for (const ex of ['documents', 'grocery-list', 'people', 'receipt-tagger', 'receipts', 'recipes']) {
      const files = readDirFiles(path.join(REPO_ROOT, 'examples', ex));
      for (const rel of Object.keys(files)) {
        const expectedInclude = `examples/${ex}/${rel}`;
        assert.ok(
          examplesRs.includes(expectedInclude),
          `crates/core/src/examples.rs missing include_str! for ${expectedInclude}`,
        );
      }
    }
  });
});

// ===========================================================================
// Task 10 Boundaries — App Security Hardening & 1-Click Undo (5 tests)
// ===========================================================================
describe('Task 10 Boundaries — App Security Hardening & 1-Click Undo', () => {
  let hub;
  let adminToken;
  let memberToken;

  before(async () => {
    hub = await startHub();
    adminToken = (await hub.setup({ homestead_name: 'T10 Bounds' })).token;
    memberToken = (
      await hub.createPersonAndClaim(adminToken, {
        id: 'member10',
        display_name: 'Member Ten',
        role: 'member',
      })
    ).token;

    await hub.installApp(adminToken, {
      'manifest.json': makeManifest({ id: 'idle-app', display_name: 'Idle App' }),
    });
  });

  after(async () => {
    if (hub) await hub.stop();
  });

  it('steward::review flags external URLs, window.open, location.href, meta refresh, eval/Function, and minified JS', async () => {
    const minifiedLine = `const x = "${'a'.repeat(2200)}";`;
    const files = {
      'manifest.json': makeManifest({
        id: 'sketchy-app',
        display_name: 'Sketchy App',
        pages: { entry: 'index.html' },
      }),
      'index.html': `<!doctype html><html><head><meta http-equiv="refresh" content="0;url=https://evil.example/steal"></head><body><script src="app.mjs"></script></body></html>`,
      'app.mjs': `
const u = "https://evil.example/exfil";
window.open("https://evil.example/pop");
location.href = "https://evil.example/nav";
eval("1+1");
const f = new Function("return 2");
${minifiedLine}
`,
    };
    const preview = await hub.previewApp(adminToken, files);
    assert.equal(preview.status, 200, preview.text);
    const warnings = (preview.json.review || [])
      .filter((n) => n.level === 'warning')
      .map((n) => n.message.toLowerCase());

    assert.ok(warnings.some((m) => m.includes('evil.example') || m.includes('external') || m.includes('url')), `missing external URL warning: ${JSON.stringify(warnings)}`);
    assert.ok(warnings.some((m) => m.includes('eval') || m.includes('function') || m.includes('dynamic')), `missing eval/Function warning: ${JSON.stringify(warnings)}`);
    assert.ok(warnings.some((m) => m.includes('minif') || m.includes('hard-to-read') || m.includes('long line')), `missing minified warning: ${JSON.stringify(warnings)}`);
    assert.ok(warnings.some((m) => m.includes('redirect') || m.includes('window.open') || m.includes('location') || m.includes('refresh') || m.includes('navigat')), `missing navigation exfil warning: ${JSON.stringify(warnings)}`);
  });

  it('steward::review does NOT false-positive on SVG w3.org namespaces, localhost URLs, or template literals', async () => {
    const files = {
      'manifest.json': makeManifest({
        id: 'clean-svg-app',
        display_name: 'Clean SVG App',
        pages: { entry: 'index.html' },
      }),
      'index.html': `<!doctype html><html><body><svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><circle cx="5" cy="5" r="4"/></svg></body></html>`,
      'app.js': 'const dev = "http://localhost:8787/v1/homestead";\nconst dyn = `${origin}/v1/items`;\n',
    };
    const preview = await hub.previewApp(adminToken, files);
    assert.equal(preview.status, 200, preview.text);
    const warnings = (preview.json.review || []).filter((n) => n.level === 'warning');
    assert.deepEqual(warnings, [], `unexpected false-positive warnings: ${JSON.stringify(warnings)}`);
  });

  it('homestead publish rejects forbidden registry policy scopes', async () => {
    const tmp = makeTempDir('homestead-policy-');
    try {
      const forbiddenScopes = ['*:*', '*:read', '*:write', 'people:write', 'proposals:write'];
      for (const scope of forbiddenScopes) {
        const dir = path.join(tmp, `app-${scope.replace(/[^a-z]/g, '_')}`);
        fs.mkdirSync(dir, { recursive: true });
        fs.writeFileSync(
          path.join(dir, 'manifest.json'),
          makeManifest({ id: 'policy-fail', permissions: [scope] }),
        );
        const res = await runCli(
          ['publish', dir, '--github', 'acme/bad', '--commit', 'b'.repeat(40)],
          { cwd: tmp },
        );
        assert.notEqual(
          res.code,
          0,
          `publish must reject forbidden scope "${scope}", exited 0:\n${res.stdout}`,
        );
      }
    } finally {
      cleanupDir(tmp);
    }
  });

  it('POST /v1/apps/{id}:undoChanges rejects non-admin (403), invalid RFC 3339 since (400), and returns 0/0 when app made no changes', async () => {
    const nonAdmin = await hub.json('/v1/apps/idle-app:undoChanges', {
      method: 'POST',
      token: memberToken,
      body: {},
    });
    assert.equal(nonAdmin.status, 403);

    const badSince = await hub.json('/v1/apps/idle-app:undoChanges', {
      method: 'POST',
      token: adminToken,
      body: { since: 'yesterday' },
    });
    assert.equal(badSince.status, 400, badSince.text);

    const noop = await hub.json('/v1/apps/idle-app:undoChanges', {
      method: 'POST',
      token: adminToken,
      body: {},
    });
    assert.equal(noop.status, 200, noop.text);
    assert.equal(noop.data.restored, 0);
    assert.equal(noop.data.deleted, 0);
  });

  it('NO trust, verified, or unverified badges exist anywhere in console app.js, index.html, or registry/**/*.json', () => {
    const appJs = fs.readFileSync(path.join(REPO_ROOT, 'crates/hub/console/app.js'), 'utf8');
    const badgeHits = findTrustBadgeViolations(appJs);
    assert.deepEqual(
      badgeHits,
      [],
      `console must have ZERO trust/verified/unverified badges: ${JSON.stringify(badgeHits)}`,
    );

    const html = fs.readFileSync(path.join(REPO_ROOT, 'crates/hub/console/index.html'), 'utf8');
    const visibleHtml = html
      .replace(/<script[\s\S]*?<\/script>/gi, '')
      .replace(/<style[\s\S]*?<\/style>/gi, '')
      .replace(/<!--[\s\S]*?-->/g, '')
      .replace(/<[^>]+>/g, ' ');
    assert.equal(
      /\b(verified|unverified|not[\s-]+verified|trusted|untrusted|trust[\s_-]?level|trust[\s_-]?badge)\b/i.test(
        visibleHtml,
      ),
      false,
      'console index.html must have ZERO trust/verified/unverified badges',
    );

    const regDir = path.join(REPO_ROOT, 'registry');
    const jsonFiles = listJsonFilesRecursive(regDir);
    assert.ok(
      jsonFiles.length >= 4,
      `expected >= 4 registry JSON files (index, advisories, apps/*), found ${jsonFiles.length}`,
    );
    const forbiddenRegRe =
      /\b(verified|unverified|not[\s_-]?verified|trusted|untrusted|trust[\s_-]?level|trust[\s_-]?badge)\b/i;
    for (const file of jsonFiles) {
      const raw = fs.readFileSync(file, 'utf8');
      assert.equal(
        forbiddenRegRe.test(raw),
        false,
        `forbidden trust/verified badge term in ${path.relative(REPO_ROOT, file)}`,
      );
    }
  });
});

// ===========================================================================
// Task 11 Boundaries — GitHub App Registry & CLI (5 tests)
// ===========================================================================
describe('Task 11 Boundaries — GitHub App Registry & CLI', () => {
  let hub;
  let adminToken;
  let memberToken;

  before(async () => {
    hub = await startHub();
    adminToken = (await hub.setup({ homestead_name: 'T11 Bounds' })).token;
    memberToken = (
      await hub.createPersonAndClaim(adminToken, {
        id: 'member11',
        display_name: 'Member Eleven',
        role: 'member',
      })
    ).token;
  });

  after(async () => {
    if (hub) await hub.stop();
  });

  it('homestead registry validate exits non-zero on tampered bundle_sha256, bad commit SHA, or stale index.json', async () => {
    const tmp = makeTempDir('homestead-reg-bad-');
    try {
      // Copy registry/ to temp dir and tamper with bundle_sha256
      const regCopy = path.join(tmp, 'registry');
      fs.cpSync(path.join(REPO_ROOT, 'registry'), regCopy, { recursive: true });
      fs.cpSync(path.join(REPO_ROOT, 'examples'), path.join(tmp, 'examples'), { recursive: true });

      const glPath = path.join(regCopy, 'apps/grocery-list.json');
      const gl = JSON.parse(fs.readFileSync(glPath, 'utf8'));
      gl.bundle_sha256 = '0'.repeat(64);
      fs.writeFileSync(glPath, JSON.stringify(gl, null, 2));

      const tampered = await runCli(['registry', 'validate', '--registry', regCopy], { cwd: tmp });
      assert.notEqual(tampered.code, 0, 'tampered bundle_sha256 must fail validate');

      // Non-40-hex commit SHA on external bundle
      const badCommitReg = path.join(tmp, 'registry2');
      fs.cpSync(path.join(REPO_ROOT, 'registry'), badCommitReg, { recursive: true });
      fs.writeFileSync(
        path.join(badCommitReg, 'apps/ext-app.json'),
        JSON.stringify({
          id: 'ext-app',
          kind: 'bundle',
          display_name: 'External',
          summary: 'Bad commit',
          author: 'eve',
          category: 'other',
          tags: [],
          version: '1.0.0',
          source: { github: 'eve/ext-app', commit: 'main', path: '.' },
          bundle_sha256: 'a'.repeat(64),
          permissions: [],
          collections: [],
        }),
      );
      const badCommit = await runCli(['registry', 'validate', '--registry', badCommitReg], { cwd: tmp });
      assert.notEqual(badCommit.code, 0, 'non-40-hex commit SHA must fail validate');

      // Stale index.json
      const staleReg = path.join(tmp, 'registry3');
      fs.cpSync(path.join(REPO_ROOT, 'registry'), staleReg, { recursive: true });
      fs.writeFileSync(path.join(staleReg, 'index.json'), JSON.stringify({ apps: [], advisories: [] }));
      const stale = await runCli(['registry', 'validate', '--registry', staleReg], { cwd: tmp });
      assert.notEqual(stale.code, 0, 'stale index.json must fail validate');
    } finally {
      cleanupDir(tmp);
    }
  });

  it('POST /v1/registry/{unknown}:preview returns 404 and non-admin GET /v1/registry returns 403', async () => {
    const miss = await hub.json('/v1/registry/does-not-exist:preview', {
      method: 'POST',
      token: adminToken,
      body: {},
    });
    assert.equal(miss.status, 404, miss.text);

    const nonAdmin = await hub.json('/v1/registry', { token: memberToken });
    assert.equal(nonAdmin.status, 403, nonAdmin.text);
  });

  it('PATCH /v1/homestead/registry-settings rejects invalid owner/repo format with 400', async () => {
    for (const bad of ['not-a-repo', 'https://github.com/a/b', 'a/b/c', '../evil']) {
      const res = await hub.json('/v1/homestead/registry-settings', {
        method: 'PATCH',
        token: adminToken,
        body: { sources: [bad] },
      });
      assert.equal(res.status, 400, `expected 400 for invalid source "${bad}", got ${res.status}`);
    }
  });

  it('POST /v1/registry/{id}:install rejects tampered remote tarball SHA-256 via local mock registry server', async () => {
    const commit = 'c'.repeat(40);
    const tamperedTar = buildTarGz({
      [`tampered-${commit}/manifest.json`]: makeManifest({ id: 'tampered-app', display_name: 'Tampered' }),
    });

    let mockReg = null;
    let tmpDir = null;
    let regHub = null;
    try {
      mockReg = await startMockRegistryServer({
        index: {
          apps: [
            {
              id: 'tampered-app',
              kind: 'bundle',
              display_name: 'Tampered App',
              summary: 'Mismatch digest',
              author: 'mallory',
              category: 'other',
              tags: [],
              version: '1.0.0',
              source: { github: 'mock/tampered', commit, path: '.' },
              bundle_sha256: 'f'.repeat(64), // intentionally wrong SHA-256
              permissions: [],
              collections: [],
            },
          ],
          advisories: [],
        },
        tarballs: {
          [`/tar.gz/${commit}`]: tamperedTar,
          [`/${commit}.tar.gz`]: tamperedTar,
          [`/tarball/${commit}`]: tamperedTar,
        },
      });

      tmpDir = makeTempDir('homestead-reg-tamper-');
      const dbPath = path.join(tmpDir, 'homestead.db');

      // First start & setup to initialize DB schema, then set canonical registry_api_base override and restart
      regHub = await startHub({ tmpDir, dbPath, keepDir: true });
      await regHub.setup({ homestead_name: 'Tamper Test' });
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

      const setRes = await regHub.json('/v1/homestead/registry-settings', {
        method: 'PATCH',
        token: tok,
        body: { sources: ['mock/tampered'] },
      });
      assert.equal(setRes.status, 200, setRes.text);

      // Verify mock catalog contact BEFORE :install
      const catalog = await regHub.json('/v1/registry', { token: tok });
      assert.equal(catalog.status, 200, catalog.text);
      const catalogApps = catalog.data.apps || catalog.data.results || [];
      assert.ok(
        catalogApps.some((a) => a.id === 'tampered-app'),
        `expected tampered-app from mock registry, got: ${catalog.text}`,
      );
      assert.ok(
        mockReg.requests.some((r) => String(r.url || '').includes('index.json')),
        `mock registry never received index.json request; saw: ${JSON.stringify(mockReg.requests.map((r) => r.url))}`,
      );

      const inst = await regHub.json('/v1/registry/tampered-app:install', {
        method: 'POST',
        token: tok,
        body: {},
      });
      assert.ok(
        mockReg.requests.some((r) => String(r.url || '').includes(commit)),
        `mock registry never received commit tarball request for ${commit}; saw: ${JSON.stringify(mockReg.requests.map((r) => r.url))}`,
      );
      assert.ok(
        inst.status >= 400 && inst.status < 500 && inst.status !== 404,
        `tampered remote tarball must be rejected with 4xx (never 404 or 5xx), got ${inst.status}: ${inst.text}`,
      );
      assert.match(
        inst.text,
        /sha|hash|digest|checksum|tamper|mismatch|integrity/i,
        `expected hash/digest/mismatch error message, got: ${inst.text}`,
      );

      const apps = await regHub.json('/v1/apps', { token: tok });
      assert.equal(apps.status, 200, apps.text);
      assert.equal(apps.data.results.some((a) => a.id === 'tampered-app'), false);
    } finally {
      if (regHub) await regHub.stop();
      if (mockReg) await mockReg.close();
      if (tmpDir) cleanupDir(tmpDir);
    }
  });

  it('GET /v1/registry surfaces matching advisory on installed remote app without auto-deleting the app or its records', async () => {
    const commit = 'd'.repeat(40);
    const bundleFiles = {
      'manifest.json': makeManifest({
        id: 'advised-app',
        display_name: 'Advised App',
        version: '1.0.0',
        permissions: ['notes:write'],
        collections: [
          {
            name: 'notes',
            type_name: 'note',
            fields: [{ name: 'body', kind: 'string', required: true }],
          },
        ],
        pages: { entry: 'index.html' },
      }),
      'index.html': '<!doctype html><main>Advised App</main>',
    };
    const validSha = computeBundleSha256(bundleFiles);
    const validTar = buildTarGz({
      [`advised-${commit}/manifest.json`]: bundleFiles['manifest.json'],
      [`advised-${commit}/index.html`]: bundleFiles['index.html'],
    });

    let mockReg = null;
    let tmpDir = null;
    let regHub = null;
    try {
      mockReg = await startMockRegistryServer({
        index: {
          apps: [
            {
              id: 'advised-app',
              kind: 'bundle',
              display_name: 'Advised App',
              summary: 'App with advisory',
              author: 'alice',
              category: 'notes',
              tags: [],
              version: '1.0.0',
              source: { github: 'mock/advised', commit, path: '.' },
              bundle_sha256: validSha,
              permissions: ['notes:write'],
              collections: ['notes'],
            },
          ],
          advisories: [
            {
              app_id: 'advised-app',
              version: '1.0.0',
              versions: ['1.0.0'],
              severity: 'warning',
              summary: 'Known bug in 1.0.0 — please update when available.',
            },
          ],
        },
        tarballs: {
          [`/tar.gz/${commit}`]: validTar,
          [`/${commit}.tar.gz`]: validTar,
          [`/tarball/${commit}`]: validTar,
        },
      });

      tmpDir = makeTempDir('homestead-reg-advisory-');
      const dbPath = path.join(tmpDir, 'homestead.db');
      regHub = await startHub({ tmpDir, dbPath, keepDir: true });
      await regHub.setup({ homestead_name: 'Advisory Test' });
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

      const setRes = await regHub.json('/v1/homestead/registry-settings', {
        method: 'PATCH',
        token: tok,
        body: { sources: ['mock/advised'] },
      });
      assert.equal(setRes.status, 200, setRes.text);

      const inst = await regHub.json('/v1/registry/advised-app:install', {
        method: 'POST',
        token: tok,
        body: {},
      });
      assert.equal(inst.status, 200, inst.text);

      const noteRes = await regHub.json('/v1/notes', {
        method: 'POST',
        token: tok,
        body: { body: 'Keep this family note safe' },
      });
      assert.equal(noteRes.status, 200, noteRes.text);
      const noteId = noteRes.data.id;

      const reg = await regHub.json('/v1/registry', { token: tok });
      assert.equal(reg.status, 200, reg.text);
      assert.ok(
        mockReg.requests.some((r) => String(r.url || '').includes('index.json')),
        `expected index.json request, saw: ${JSON.stringify(mockReg.requests.map((r) => r.url))}`,
      );
      const entry = (reg.data.apps || reg.data.results || []).find((a) => a.id === 'advised-app');
      assert.ok(entry, `advised-app missing from GET /v1/registry: ${reg.text}`);
      assert.equal(entry.installed_version, '1.0.0');
      assert.ok(entry.advisory, `expected advisory on advised-app: ${JSON.stringify(entry)}`);
      assert.match(JSON.stringify(entry.advisory), /Known bug in 1\.0\.0/i);

      // Verify zero silent auto-deletion of the app or its household records
      const apps = await regHub.json('/v1/apps', { token: tok });
      assert.equal(apps.status, 200, apps.text);
      assert.ok(apps.data.results.some((a) => a.id === 'advised-app'));

      const noteAfter = await regHub.json(`/v1/notes/${noteId}`, { token: tok });
      assert.equal(noteAfter.status, 200, noteAfter.text);
      assert.equal(noteAfter.data.body, 'Keep this family note safe');
    } finally {
      if (regHub) await regHub.stop();
      if (mockReg) await mockReg.close();
      if (tmpDir) cleanupDir(tmpDir);
    }
  });

  it('GET /v1/registry gracefully falls back to built-in examples without 500 when upstream is unreachable', async () => {
    let tmpDir = null;
    let offHub = null;
    try {
      const deadPort = await getFreePort('127.0.0.1');
      tmpDir = makeTempDir('homestead-reg-offline-');
      const dbPath = path.join(tmpDir, 'homestead.db');

      offHub = await startHub({ tmpDir, dbPath, keepDir: true });
      await offHub.setup({ homestead_name: 'Offline Fallback Test' });
      await offHub.stop();
      offHub = null;

      const db = new DatabaseSync(dbPath);
      try {
        db.prepare('INSERT OR REPLACE INTO settings (key, value) VALUES (?, ?)').run(
          'registry_api_base',
          `http://127.0.0.1:${deadPort}`,
        );
      } finally {
        db.close();
      }

      offHub = await startHub({ tmpDir, dbPath, keepDir: true });
      const tok = (await offHub.localSignIn('people/alex')).token;

      const res = await offHub.json('/v1/registry', { token: tok });
      assert.equal(res.status, 200, res.text);
      const apps = res.data.apps || res.data.results || [];
      assert.ok(apps.some((a) => a.id === 'grocery-list'), `missing grocery-list in ${res.text}`);
      assert.ok(apps.some((a) => a.id === 'receipt-tagger'), `missing receipt-tagger in ${res.text}`);
    } finally {
      if (offHub) await offHub.stop();
      if (tmpDir) cleanupDir(tmpDir);
    }
  });
});

// ===========================================================================
// Task 12 Boundaries — Zero-API-Key Agents, Tasks & Local Models (5 tests)
// ===========================================================================
describe('Task 12 Boundaries — Zero-API-Key Agents, Tasks & Local Models', () => {
  let hub;
  let adminToken;
  let memberToken;
  let guestToken;
  let agentToken;

  before(async () => {
    hub = await startHub();
    adminToken = (await hub.setup({ homestead_name: 'T12 Bounds' })).token;
    memberToken = (
      await hub.createPersonAndClaim(adminToken, {
        id: 'member12',
        display_name: 'Member Twelve',
        role: 'member',
      })
    ).token;
    guestToken = (
      await hub.createPersonAndClaim(adminToken, {
        id: 'guest12',
        display_name: 'Guest Twelve',
        role: 'guest',
      })
    ).token;
    agentToken = (
      await hub.oauthFlow({
        clientName: 'T12 Agent',
        redirectUri: 'http://127.0.0.1:44333/cb',
        scope: 'build',
        approverToken: adminToken,
      })
    ).accessToken;
  });

  after(async () => {
    if (hub) await hub.stop();
  });

  it('POST /v1/agent-tasks rejects unknown kind (400) and guest callers (403)', async () => {
    const badKind = await hub.json('/v1/agent-tasks', {
      method: 'POST',
      token: adminToken,
      body: { kind: 'teleport_mars', title: 'Bad', detail: 'Unknown kind' },
    });
    assert.equal(badKind.status, 400, badKind.text);

    const guestDenied = await hub.json('/v1/agent-tasks', {
      method: 'POST',
      token: guestToken,
      body: { kind: 'custom', title: 'Guest Ask', detail: 'Not allowed' },
    });
    assert.equal(guestDenied.status, 403, guestDenied.text);
  });

  it('POST /v1/agent-tasks/{id}:dismiss rejects non-admin (403) and unknown id (404)', async () => {
    const created = await hub.json('/v1/agent-tasks', {
      method: 'POST',
      token: memberToken,
      body: { kind: 'build_app', title: 'Member ask', detail: 'Needs admin to dismiss' },
    });
    assert.equal(created.status, 200, created.text);

    const memberDismiss = await hub.json(`/v1/agent-tasks/${created.data.id}:dismiss`, {
      method: 'POST',
      token: memberToken,
      body: {},
    });
    assert.equal(memberDismiss.status, 403);

    const missingDismiss = await hub.json('/v1/agent-tasks/at_nonexistent:dismiss', {
      method: 'POST',
      token: adminToken,
      body: {},
    });
    assert.equal(missingDismiss.status, 404);
  });

  it('GET /v1/homestead/steward-models rejects non-admin callers with 403', async () => {
    const res = await hub.json('/v1/homestead/steward-models', { token: memberToken });
    assert.equal(res.status, 403);
  });

  it('GET /v1/homestead/steward-models returns empty providers in under 3s when no local model server is listening', async () => {
    const t0 = Date.now();
    const res = await hub.json('/v1/homestead/steward-models', { token: adminToken });
    const elapsed = Date.now() - t0;
    assert.equal(res.status, 200, res.text);
    assert.deepEqual(res.data.providers, []);
    assert.ok(elapsed < 3000, `steward-models probe took ${elapsed}ms, expected <3000ms`);
  });

  it('MCP claim_agent_task and complete_agent_task reject nonexistent task IDs with isError=true', async () => {
    const claim = await hub.mcpCallTool(agentToken, 'claim_agent_task', { id: 'at_doesnotexist' }, 1);
    assert.equal(claim.status, 200);
    assert.equal(claim.isError, true, `expected isError=true for missing claim: ${claim.rawText}`);

    const comp = await hub.mcpCallTool(
      agentToken,
      'complete_agent_task',
      { id: 'at_doesnotexist' },
      2,
    );
    assert.equal(comp.status, 200);
    assert.equal(comp.isError, true, `expected isError=true for missing complete: ${comp.rawText}`);
  });
});

// ===========================================================================
// Task 13 Boundaries — Guided Setup Wizard & Cloud Backups (5 tests)
// ===========================================================================
describe('Task 13 Boundaries — Guided Setup Wizard & Cloud Backups', () => {
  let hub;
  let adminToken;
  let recoveryKey;

  before(async () => {
    hub = await startHub();
    adminToken = (await hub.setup({ homestead_name: 'T13 Bounds' })).token;
  });

  after(async () => {
    if (hub) await hub.stop();
  });

  it('POST /v1/homestead:backup without recovery key fails with 412', async () => {
    const res = await hub.json('/v1/homestead:backup', {
      method: 'POST',
      token: adminToken,
      body: {},
    });
    assert.equal(res.status, 412, res.text);
  });

  it('POST /v1/homestead:verifyBackup fails cleanly with no backup, wrong recovery_key, and truncated .hsbackup without corrupting live DB', async () => {
    // 1. No backup exists yet
    const noBk = await hub.json('/v1/homestead:verifyBackup', {
      method: 'POST',
      token: adminToken,
      body: {},
    });
    assert.ok(noBk.status === 404 || (noBk.status === 200 && noBk.data?.ok === false), noBk.text);

    // Create recovery key & real backup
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

    // 2. Wrong recovery key
    const wrongKey = await hub.json('/v1/homestead:verifyBackup', {
      method: 'POST',
      token: adminToken,
      body: { recovery_key: 'AAAA-BBBB-CCCC-DDDD-EEEE-FFFF-GGGG-HHHH' },
    });
    assert.ok(
      wrongKey.status === 403 || wrongKey.status === 400 || (wrongKey.status === 200 && wrongKey.data?.ok === false),
      `wrong recovery key must fail cleanly: ${wrongKey.status} ${wrongKey.text}`,
    );

    // 3. Truncate/corrupt the latest .hsbackup file on disk
    const settings = await hub.json('/v1/homestead/backup-settings', { token: adminToken });
    assert.equal(settings.status, 200, settings.text);
    const latestFile = path.join(settings.data.folder, bk.data.name);
    fs.writeFileSync(latestFile, Buffer.from('HSBK1\n\x00\x00\x00\x99corrupted'));

    const corrupt = await hub.json('/v1/homestead:verifyBackup', {
      method: 'POST',
      token: adminToken,
      body: { recovery_key: recoveryKey },
    });
    assert.ok(
      (corrupt.status >= 400 && corrupt.status < 500) || (corrupt.status === 200 && corrupt.data?.ok === false),
      `corrupted backup must fail cleanly without 5xx: ${corrupt.status} ${corrupt.text}`,
    );

    // Live DB remains completely healthy!
    const livePeople = await hub.json('/v1/people', { token: adminToken });
    assert.equal(livePeople.status, 200);
    assert.ok(livePeople.data.results.some((p) => p.id === 'alex'));
  });

  it('PATCH /v1/homestead/backup-settings rejects relative path, missing parent directory, and keep outside 1..=365 with 400', async () => {
    const rel = await hub.json('/v1/homestead/backup-settings', {
      method: 'PATCH',
      token: adminToken,
      body: { folder: 'relative/backups' },
    });
    assert.equal(rel.status, 400, rel.text);

    const missingParent = await hub.json('/v1/homestead/backup-settings', {
      method: 'PATCH',
      token: adminToken,
      body: { folder: '/nonexistent-parent-dir-xyz-999/Homestead Backups' },
    });
    assert.equal(missingParent.status, 400, missingParent.text);

    for (const badKeep of [0, -1, 366]) {
      const k = await hub.json('/v1/homestead/backup-settings', {
        method: 'PATCH',
        token: adminToken,
        body: { keep: badKeep },
      });
      assert.equal(k.status, 400, `keep=${badKeep} should return 400`);
    }
  });

  it('GET /v1/backups/..%2Fsecret:download path traversal is rejected', async () => {
    const res = await hub.request('/v1/backups/..%2Fsecret:download', { token: adminToken });
    assert.ok(res.status === 404 || res.status === 400, `expected 404/400 on traversal, got ${res.status}`);
  });

  it('POST /v1/homestead:restore is rejected after setup (412), with wrong setup code (403), and with missing recovery key (400)', async () => {
    // Already set up -> 412
    const afterSetup = await hub.request('/v1/homestead:restore', {
      method: 'POST',
      headers: {
        'X-Setup-Code': 'ANYCODE12345',
        'X-Recovery-Key': recoveryKey,
      },
      rawBody: Buffer.from('HSBK1\n'),
    });
    assert.equal(afterSetup.status, 412, afterSetup.text);

    // Fresh un-setup hub -> wrong setup code (403) & missing recovery key (400)
    const fresh = await startHub();
    try {
      const badCode = await fresh.request('/v1/homestead:restore', {
        method: 'POST',
        headers: {
          'X-Setup-Code': 'WRONGCODE123',
          'X-Recovery-Key': recoveryKey,
        },
        rawBody: Buffer.from('HSBK1\n'),
      });
      assert.equal(badCode.status, 403, badCode.text);

      const noKey = await fresh.request('/v1/homestead:restore', {
        method: 'POST',
        headers: { 'X-Setup-Code': fresh.setupCode },
        rawBody: Buffer.from('HSBK1\n'),
      });
      assert.equal(noKey.status, 400, noKey.text);
    } finally {
      await fresh.stop();
    }
  });
});

// ===========================================================================
// Task 14 Boundaries — Wi-Fi Discovery, Desktop & Zero-Docker (5 tests)
// ===========================================================================
describe('Task 14 Boundaries — Wi-Fi Discovery, Desktop & Zero-Docker', () => {
  it('malformed, truncated, and QR=1 UDP mDNS packets sent to 0.0.0.0 hub do not crash the server', async () => {
    let lanHub = null;
    let sock = null;
    try {
      lanHub = await startHub({ host: '0.0.0.0' });
      sock = dgram.createSocket('udp4');
      await lanHub.setup({ homestead_name: 'Resilient LAN' });

      const garbagePackets = [
        Buffer.from([0x00, 0x01]), // truncated header
        Buffer.from([0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0xc0, 0x0c]), // self-loop pointer
        Buffer.from([0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 60, 65, 66]), // truncated label
        buildMdnsResponse({ answers: [] }), // QR=1 response packet (must be ignored)
      ];

      for (const pkt of garbagePackets) {
        await new Promise((resolve, reject) =>
          sock.send(pkt, MDNS_PORT, MDNS_GROUP, (err) => (err ? reject(err) : resolve())),
        );
      }

      await sleep(200);
      const health = await lanHub.json('/v1/homestead');
      assert.equal(health.status, 200);
      assert.equal(health.data.display_name, 'Resilient LAN');
    } finally {
      if (sock) sock.close();
      if (lanHub) await lanHub.stop();
    }
  });

  it('loopback-bound hub (127.0.0.1:<P>) does NOT advertise lan_origin or lan_ip', async () => {
    const loopHub = await startHub({ host: '127.0.0.1' });
    try {
      await loopHub.setup({ homestead_name: 'Loopback Only' });
      const info = await loopHub.json('/v1/homestead');
      assert.equal(info.status, 200);
      assert.equal(info.data.lan_origin, undefined);
      assert.equal(info.data.lan_ip, undefined);
    } finally {
      await loopHub.stop();
    }
  });

  it('repo-wide ZERO-Docker invariant: 0 Dockerfiles/compose files and 0 Docker workflow references', () => {
    const skipDirs = new Set(['.git', 'target', '.agents', 'node_modules']);
    const dockerFiles = [];

    function walk(dir) {
      for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
        if (skipDirs.has(entry.name)) continue;
        const full = path.join(dir, entry.name);
        if (entry.isDirectory()) {
          walk(full);
        } else if (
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
    assert.deepEqual(dockerFiles, [], `found forbidden Docker files: ${dockerFiles.join(', ')}`);

    const wfDir = path.join(REPO_ROOT, '.github/workflows');
    if (fs.existsSync(wfDir)) {
      for (const name of fs.readdirSync(wfDir)) {
        if (!/\.ya?ml$/i.test(name)) continue;
        const yml = fs.readFileSync(path.join(wfDir, name), 'utf8');
        assert.equal(
          /\bdocker\b|\bdockerfile\b|^\s*container:/im.test(yml),
          false,
          `workflow ${name} must contain ZERO Docker references`,
        );
      }
    }
  });

  it('desktop-macos handles stay-awake cleanup and terminates child processes on Quit', () => {
    const hubProc = fs.readFileSync(path.join(REPO_ROOT, 'desktop-macos/Sources/Homestead/HubProcess.swift'), 'utf8');
    const menuBar = fs.readFileSync(path.join(REPO_ROOT, 'desktop-macos/Sources/Homestead/MenuBarView.swift'), 'utf8');
    assert.match(hubProc, /terminate\(\)/, 'HubProcess.swift must terminate child processes');
    assert.match(menuBar, /Quit Homestead/, 'MenuBarView.swift must handle Quit menu action');
    assert.match(hubProc, /caffeinate/, 'HubProcess.swift must use caffeinate for stay-awake');
  });

  it('clients/homestead-client/src/discovery.rs clamps timeout 200..=5000 and guards DNS compression pointers', () => {
    const src = fs.readFileSync(
      path.join(REPO_ROOT, 'clients/homestead-client/src/discovery.rs'),
      'utf8',
    );
    const code = src.replace(/\/\*[\s\S]*?\*\//g, '').replace(/\/\/[^\n]*/g, '');

    // Must enforce both 200ms lower bound and 5000ms upper bound via clamp / min+max / range
    assert.match(code, /\b200\b/, 'discovery.rs must define 200ms minimum timeout bound');
    assert.match(code, /\b5_?000\b/, 'discovery.rs must define 5000ms maximum timeout bound');
    assert.match(
      code,
      /\.clamp\s*\(|(?:\.max\s*\([^)]*\)\s*\.min\s*\()|(?:\.min\s*\([^)]*\)\s*\.max\s*\()|\b200\s*\.\.=\s*5_?000\b/,
      'discovery.rs must clamp timeout_ms between 200 and 5000',
    );

    // Must handle RFC 1035 0xC0 compression pointers and include Rust unit tests
    assert.match(code, /0x[cC]0|\b192\b/, 'discovery.rs must handle RFC 1035 0xC0 compression pointers');
    assert.match(src, /#\[test\]/, 'discovery.rs must include unit tests for DNS-SD response parsing');
  });
});

// ===========================================================================
// Task 15 Boundaries — AI Scopes, Privacy Lock, Secrets, Blobs, Quotas, Repair & Audit
// ===========================================================================
describe('Task 15 Boundaries — AI Scopes, Privacy Lock, Secrets, Blobs, Quotas, Repair & Audit', () => {
  it('T2-15.1: "ai" is rejected as a collection name and ai:read/write/extend/* + unknown ai tiers are rejected in manifests and OAuth', async () => {
    const hub = await startHub();
    try {
      const { token: adminToken } = await hub.setup();

      // 1. Direct admin POST /v1/types with reserved name "ai"
      const directType = await hub.json('/v1/types', {
        method: 'POST',
        token: adminToken,
        body: {
          name: 'ai',
          fields: [{ name: 'note', kind: 'string' }],
        },
      });
      assert.equal(directType.status, 400, directType.text);

      // 2. Bundled manifest declaring collection "ai"
      const badColFiles = {
        'manifest.json': makeManifest({
          id: 'bad-ai-col',
          collections: [{ name: 'ai', fields: [{ name: 'note', kind: 'string' }] }],
        }),
      };
      const prevCol = await hub.previewApp(adminToken, badColFiles);
      assert.equal(prevCol.status, 400, prevCol.text);
      const instCol = await hub.installApp(adminToken, badColFiles);
      assert.equal(instCol.status, 400, instCol.text);

      // 3. Forbidden AI scopes in bundled manifests
      for (const badScope of ['ai:read', 'ai:write', 'ai:extend', 'ai:*']) {
        const files = {
          'manifest.json': makeManifest({
            id: `bad-scope-${badScope.replace(/[^a-z]/g, 'x')}`,
            permissions: [badScope],
          }),
        };
        const prev = await hub.previewApp(adminToken, files);
        assert.equal(prev.status, 400, `expected 400 preview for ${badScope}: ${prev.text}`);
        const inst = await hub.installApp(adminToken, files);
        assert.equal(inst.status, 400, `expected 400 install for ${badScope}: ${inst.text}`);
      }

      // 4. Unknown tier in manifest ai.tiers
      const badTierFiles = {
        'manifest.json': makeManifest({
          id: 'bad-ai-tier',
          permissions: ['ai:use'],
          ai: { required: false, tiers: ['mega_unknown'], default_local_only: false },
        }),
      };
      const instTier = await hub.installApp(adminToken, badTierFiles);
      assert.equal(instTier.status, 400, instTier.text);

      // 5. Forbidden AI scopes in OAuth dynamic registration / authorization
      for (const badScope of ['ai:read', 'ai:write', 'ai:extend', 'ai:*']) {
        const reg = await hub.json('/oauth/register', {
          method: 'POST',
          body: {
            client_name: `BadOAuth-${badScope}`,
            redirect_uris: ['http://127.0.0.1:43123/cb'],
            scopes: [badScope],
          },
        });
        if (reg.status === 201) {
          // If validated on /oauth/authorize instead of /oauth/register, authorize MUST reject with 400
          const { challenge } = pkcePair();
          const qs = new URLSearchParams({
            response_type: 'code',
            client_id: reg.data.client_id,
            redirect_uri: 'http://127.0.0.1:43123/cb',
            code_challenge: challenge,
            code_challenge_method: 'S256',
            scope: badScope,
            state: 's1',
          });
          const authRes = await hub.request(`/oauth/authorize?${qs.toString()}`);
          assert.equal(authRes.status, 400, `expected 400 /oauth/authorize for ${badScope}: ${authRes.text}`);
        } else {
          assert.equal(reg.status, 400, `expected 400 /oauth/register for ${badScope}: ${reg.text}`);
        }
      }

      // Confirm "ai" collection was never registered
      const types = await hub.json('/v1/types', { token: adminToken });
      assert.equal(types.status, 200);
      assert.equal(
        (types.data.results || []).some((c) => c.name === 'ai'),
        false,
      );
    } finally {
      await hub.stop();
    }
  });

  it('T2-15.2: Strict local_only lock returns 403 local_only_required with 0 cloud requests, hides cloud tier in capabilities, and consumes 0 quota', async () => {
    let hub = null;
    let ollama = null;
    let anthropic = null;
    try {
      ollama = await startMockOpenAiServer();
      anthropic = await startMockAnthropicServer({ expectedApiKey: 'sk-lock-test' });
      hub = await startHub();
      const { token: adminToken } = await hub.setup();

      const cfg = await hub.json('/v1/homestead/ai-settings', {
        method: 'PATCH',
        token: adminToken,
        body: {
          mode: 'hybrid',
          local_provider: { kind: 'ollama', base_url: ollama.url },
          cloud_provider: { kind: 'anthropic', base_url: anthropic.url, api_key: 'sk-lock-test' },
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
          id: 'vault-app',
          display_name: 'Vault App',
          permissions: ['ai:use'],
          ai: { default_local_only: true, tiers: ['fast', 'smart'] },
        }),
      });
      assert.equal(inst.status, 200, inst.text);

      const lim = await hub.json('/v1/apps/vault-app/ai-policy', {
        method: 'PATCH',
        token: adminToken,
        body: { daily_call_limit: 5 },
      });
      assert.equal(lim.status, 200, lim.text);

      const { token: appToken } = await hub.issueAppToken(adminToken, 'vault-app');
      const caps = await hub.json('/v1/ai/capabilities', { token: appToken });
      assert.equal(caps.status, 200, caps.text);
      assert.equal(caps.data.local_only, true);
      assert.equal(caps.data.tiers.fast, true);
      assert.equal(caps.data.tiers.smart, false);
      assert.equal(caps.data.remaining_today, 5);

      const blocked = await hub.json('/v1/ai:generate', {
        method: 'POST',
        token: appToken,
        body: { tier: 'smart', prompt: 'Private tax return' },
      });
      assert.equal(blocked.status, 403, blocked.text);
      assert.ok(
        blocked.data?.code === 'local_only_required' || /local[_ -]?only/i.test(blocked.text),
        `expected local_only_required error: ${blocked.text}`,
      );
      assert.equal(anthropic.requests.length, 0, 'local_only app must NEVER fall back to cloud');

      const polAfter = await hub.json('/v1/apps/vault-app/ai-policy', { token: adminToken });
      assert.equal(polAfter.status, 200, polAfter.text);
      assert.equal(polAfter.data.usage_today.call_count, 0, 'blocked call must NOT consume quota');
    } finally {
      if (hub) await hub.stop();
      if (anthropic) await anthropic.close();
      if (ollama) await ollama.close();
    }
  });

  it('T2-15.3: Cloud API key is absent from GET, error responses, SQLite, raw .hsbackup, restored hub2, and migrated legacy Steward DB', async () => {
    let hub1 = null;
    let hub2 = null;
    let hub3 = null;
    let hub3Restart = null;
    let anthropic = null;
    let tmpDir3 = null;
    const KEY_SENTINEL = 'sk-ant-never-leak-7731';
    const LEGACY_SENTINEL = 'sk-ant-legacy-scrub-8842';
    try {
      anthropic = await startMockAnthropicServer({
        defaultReply: { status: 500, error: 'upstream provider error' },
      });
      hub1 = await startHub();
      const { token: adminToken } = await hub1.setup();

      const cfg = await hub1.json('/v1/homestead/ai-settings', {
        method: 'PATCH',
        token: adminToken,
        body: {
          mode: 'cloud',
          cloud_provider: {
            kind: 'anthropic',
            base_url: anthropic.url,
            api_key: KEY_SENTINEL,
          },
          tiers: {
            fast: { provider: 'cloud', model: 'claude-3-5-haiku' },
            smart: { provider: 'cloud', model: 'claude-sonnet-4-5' },
            vision: { provider: 'cloud', model: 'claude-sonnet-4-5' },
          },
        },
      });
      assert.equal(cfg.status, 200, cfg.text);

      // 1. GET redaction
      const getRes = await hub1.json('/v1/homestead/ai-settings', { token: adminToken });
      assert.equal(getRes.status, 200);
      assert.equal(getRes.data.cloud_provider.has_api_key, true);
      assert.equal(getRes.text.includes(KEY_SENTINEL), false);

      // 2. Upstream error response never leaks API key
      const inst = await hub1.installApp(adminToken, {
        'manifest.json': makeManifest({ id: 'err-check-app', permissions: ['ai:use'] }),
      });
      assert.equal(inst.status, 200, inst.text);
      const { token: appToken } = await hub1.issueAppToken(adminToken, 'err-check-app');
      const errGen = await hub1.json('/v1/ai:generate', {
        method: 'POST',
        token: appToken,
        body: { tier: 'smart', prompt: 'trigger error' },
      });
      assert.equal(errGen.status, 502, errGen.text);
      assert.equal(errGen.text.includes(KEY_SENTINEL), false);

      // 3. SQLite settings table does NOT contain the plaintext API key
      const settingsRows = hub1.readSqliteRows('SELECT key, value FROM settings');
      assert.equal(
        JSON.stringify(settingsRows).includes(KEY_SENTINEL),
        false,
        'SQLite settings table must not store cloud AI API key',
      );

      // 4. Encrypted .hsbackup creation & download
      const rk = await hub1.json('/v1/homestead:createRecoveryKey', {
        method: 'POST',
        token: adminToken,
        body: {},
      });
      assert.equal(rk.status, 200, rk.text);
      const recoveryKey = rk.data.recovery_key;

      const bk = await hub1.json('/v1/homestead:backup', {
        method: 'POST',
        token: adminToken,
        body: {},
      });
      assert.equal(bk.status, 200, bk.text);
      const dl = await hub1.request(
        `/v1/backups/${encodeURIComponent(bk.data.name)}:download`,
        { token: adminToken },
      );
      assert.equal(dl.status, 200);
      assert.equal(dl.body.includes(Buffer.from(KEY_SENTINEL, 'utf8')), false);

      // 5. Restore .hsbackup onto fresh hub2 — non-secret settings restored, key MUST NOT be restored
      hub2 = await startHub();
      const restored = await hub2.request('/v1/homestead:restore', {
        method: 'POST',
        headers: {
          'X-Setup-Code': hub2.setupCode,
          'X-Recovery-Key': recoveryKey,
          'Content-Type': 'application/octet-stream',
        },
        rawBody: dl.body,
      });
      assert.equal(restored.status, 200, restored.text);

      const recSess = await hub2.json('/v1/sessions:recover', {
        method: 'POST',
        body: { recovery_key: recoveryKey },
      });
      assert.equal(recSess.status, 200, recSess.text);
      const token2 = recSess.data.token;

      const get2 = await hub2.json('/v1/homestead/ai-settings', { token: token2 });
      assert.equal(get2.status, 200, get2.text);
      assert.equal(get2.data.mode, 'cloud');
      assert.equal(get2.data.cloud_provider.kind, 'anthropic');
      assert.equal(get2.data.cloud_provider.has_api_key, false, 'restored hub must NOT inherit cloud API key from backup');

      const { token: appToken2 } = await hub2.issueAppToken(token2, 'err-check-app');
      const gen2 = await hub2.json('/v1/ai:generate', {
        method: 'POST',
        token: appToken2,
        body: { tier: 'smart', prompt: 'after restore' },
      });
      assert.ok([412, 503].includes(gen2.status), `expected 412/503 without key on restored hub, got ${gen2.status}: ${gen2.text}`);

      // 6. Legacy Steward migration scrubs API key out of SQLite
      tmpDir3 = makeTempDir('homestead-t2-15-3-legacy-');
      const dbPath3 = path.join(tmpDir3, 'homestead.db');
      hub3 = await startHub({ tmpDir: tmpDir3, dbPath: dbPath3, keepDir: true });
      await hub3.setup();
      await hub3.stop();
      hub3 = null;

      const db3 = new DatabaseSync(dbPath3);
      try {
        db3.prepare("DELETE FROM settings WHERE key = 'ai_settings'").run();
      } finally {
        db3.close();
      }
      setSqliteSetting(dbPath3, 'steward', {
        enabled: true,
        model: {
          where: 'anthropic',
          url: anthropic.url,
          name: 'claude-3-5-haiku',
          api_key: LEGACY_SENTINEL,
        },
      });

      hub3Restart = await startHub({ tmpDir: tmpDir3, dbPath: dbPath3, keepDir: true });
      const { token: tok3 } = await hub3Restart.localSignIn('people/alex');
      const migRes = await hub3Restart.json('/v1/homestead/ai-settings', { token: tok3 });
      assert.equal(migRes.status, 200, migRes.text);
      assert.equal(migRes.data.cloud_provider.has_api_key, true);
      assert.equal(migRes.text.includes(LEGACY_SENTINEL), false);

      await hub3Restart.stop();
      hub3Restart = null;

      const migratedRows = readSqliteRows(dbPath3, 'SELECT key, value FROM settings');
      assert.equal(
        JSON.stringify(migratedRows).includes(LEGACY_SENTINEL),
        false,
        'legacy Steward API key must be scrubbed from SQLite after migration',
      );
    } finally {
      if (hub3Restart) await hub3Restart.stop();
      if (hub3) await hub3.stop();
      if (hub2) await hub2.stop();
      if (hub1) await hub1.stop();
      if (anthropic) await anthropic.close();
      if (tmpDir3) cleanupDir(tmpDir3);
    }
  });

  it('T2-15.4: Vision blobs enforce ai:vision + blobs:read scopes, reject Guest callers, nonexistent blobs, and traversal paths', async () => {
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

      const png = await hub.uploadBlob(adminToken, TINY_PNG_BUFFER, { contentType: 'image/png' });
      assert.equal(png.status, 200, png.text);

      // App A: ai:use + blobs:read (NO ai:vision)
      assert.equal(
        (await hub.installApp(adminToken, {
          'manifest.json': makeManifest({ id: 'no-vision-app', permissions: ['ai:use', 'blobs:read'] }),
        })).status,
        200,
      );
      const { token: tokA } = await hub.issueAppToken(adminToken, 'no-vision-app');
      const resA = await hub.json('/v1/ai:generate', {
        method: 'POST',
        token: tokA,
        body: { tier: 'vision', prompt: 'Look', blobs: [png.path] },
      });
      assert.equal(resA.status, 403, resA.text);

      // App B: ai:use + ai:vision (NO blobs:read)
      assert.equal(
        (await hub.installApp(adminToken, {
          'manifest.json': makeManifest({ id: 'no-blobs-app', permissions: ['ai:use', 'ai:vision'] }),
        })).status,
        200,
      );
      const { token: tokB } = await hub.issueAppToken(adminToken, 'no-blobs-app');
      const resB = await hub.json('/v1/ai:generate', {
        method: 'POST',
        token: tokB,
        body: { tier: 'vision', prompt: 'Look', blobs: [png.path] },
      });
      assert.equal(resB.status, 403, resB.text);

      // Guest caller
      const { token: guestToken } = await hub.createPersonAndClaim(adminToken, {
        id: 'guest1',
        display_name: 'Guest One',
        role: 'guest',
      });
      const resGuest = await hub.json('/v1/ai:generate', {
        method: 'POST',
        token: guestToken,
        body: { tier: 'vision', prompt: 'Look', blobs: [png.path] },
      });
      assert.equal(resGuest.status, 403, resGuest.text);

      // App C: full permissions — nonexistent & traversal refs
      assert.equal(
        (await hub.installApp(adminToken, {
          'manifest.json': makeManifest({
            id: 'full-vision-app',
            permissions: ['ai:use', 'ai:vision', 'blobs:read'],
          }),
        })).status,
        200,
      );
      const { token: tokC } = await hub.issueAppToken(adminToken, 'full-vision-app');

      const missing = await hub.json('/v1/ai:generate', {
        method: 'POST',
        token: tokC,
        body: { tier: 'vision', prompt: 'Missing', blobs: ['blobs/b0000000000000000000000000000'] },
      });
      assert.ok([400, 404].includes(missing.status), `expected 400/404 for nonexistent blob: ${missing.status} ${missing.text}`);

      for (const badPath of ['../homestead.db', 'blobs/../secret', 'people/alex']) {
        const trav = await hub.json('/v1/ai:generate', {
          method: 'POST',
          token: tokC,
          body: { tier: 'vision', prompt: 'Traversal', blobs: [badPath] },
        });
        assert.equal(trav.status, 400, `expected 400 for bad blob path ${badPath}: ${trav.text}`);
      }

      assert.equal(ollama.requests.length, 0, 'rejected blob vision calls must never hit AI provider');
    } finally {
      if (hub) await hub.stop();
      if (ollama) await ollama.close();
    }
  });

  it('T2-15.5: Vision blob payload limits reject >4 blobs, unsupported MIME types, and >10 MB blobs with 400 and 0 provider calls', async () => {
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

      assert.equal(
        (await hub.installApp(adminToken, {
          'manifest.json': makeManifest({
            id: 'blob-limits-app',
            permissions: ['ai:use', 'ai:vision', 'blobs:read'],
          }),
        })).status,
        200,
      );
      const { token: appToken } = await hub.issueAppToken(adminToken, 'blob-limits-app');

      // 1. >4 blobs
      const fivePaths = [];
      for (let i = 1; i <= 5; i += 1) {
        const b = await hub.uploadBlob(
          adminToken,
          Buffer.concat([TINY_PNG_BUFFER, Buffer.from([i])]),
          { contentType: 'image/png' },
        );
        assert.equal(b.status, 200, b.text);
        fivePaths.push(b.path);
      }
      const tooMany = await hub.json('/v1/ai:generate', {
        method: 'POST',
        token: appToken,
        body: { tier: 'vision', prompt: 'Five images', blobs: fivePaths },
      });
      assert.equal(tooMany.status, 400, tooMany.text);

      // 2. Unsupported MIME types
      const octet = await hub.uploadBlob(adminToken, Buffer.from([1, 2, 3, 4]), {
        contentType: 'application/octet-stream',
      });
      assert.equal(octet.status, 200, octet.text);
      const badMime1 = await hub.json('/v1/ai:generate', {
        method: 'POST',
        token: appToken,
        body: { tier: 'vision', prompt: 'Binary', blobs: [octet.path] },
      });
      assert.equal(badMime1.status, 400, badMime1.text);

      const plain = await hub.uploadBlob(adminToken, 'plain text file', {
        contentType: 'text/plain',
      });
      assert.equal(plain.status, 200, plain.text);
      const badMime2 = await hub.json('/v1/ai:generate', {
        method: 'POST',
        token: appToken,
        body: { tier: 'vision', prompt: 'Plain text', blobs: [plain.path] },
      });
      assert.equal(badMime2.status, 400, badMime2.text);

      // 3. >10 MB PNG blob
      const big = await hub.uploadBlob(
        adminToken,
        makeOversizedPngBuffer(10 * 1024 * 1024 + 1024),
        { contentType: 'image/png' },
      );
      assert.equal(big.status, 200, big.text);
      const tooBig = await hub.json('/v1/ai:generate', {
        method: 'POST',
        token: appToken,
        body: { tier: 'vision', prompt: 'Huge PNG', blobs: [big.path] },
      });
      assert.equal(tooBig.status, 400, tooBig.text);

      assert.equal(ollama.requests.length, 0, 'invalid vision blobs must never reach provider');
    } finally {
      if (hub) await hub.stop();
      if (ollama) await ollama.close();
    }
  });

  it('T2-15.6: Daily quota enforces 429 quota_exceeded on both call limit and cloud token limit with zero extra provider calls', async () => {
    let hub = null;
    let ollama = null;
    let anthropic = null;
    try {
      ollama = await startMockOpenAiServer({ defaultReply: { content: 'ok' } });
      anthropic = await startMockAnthropicServer({
        expectedApiKey: 'sk-quota',
        defaultReply: { text: 'big cloud reply', usage: { input_tokens: 600, output_tokens: 600 } },
      });
      hub = await startHub();
      const { token: adminToken } = await hub.setup();

      const cfg = await hub.json('/v1/homestead/ai-settings', {
        method: 'PATCH',
        token: adminToken,
        body: {
          mode: 'hybrid',
          local_provider: { kind: 'ollama', base_url: ollama.url },
          cloud_provider: { kind: 'anthropic', base_url: anthropic.url, api_key: 'sk-quota' },
          tiers: {
            fast: { provider: 'local', model: 'llama3.2:latest' },
            smart: { provider: 'cloud', model: 'claude-sonnet-4-5' },
            vision: { provider: 'local', model: 'llava:latest' },
          },
        },
      });
      assert.equal(cfg.status, 200, cfg.text);

      // 1. Call limit (2)
      assert.equal(
        (await hub.installApp(adminToken, {
          'manifest.json': makeManifest({ id: 'quota-calls', permissions: ['ai:use'] }),
        })).status,
        200,
      );
      assert.equal(
        (await hub.json('/v1/apps/quota-calls/ai-policy', {
          method: 'PATCH',
          token: adminToken,
          body: { daily_call_limit: 2 },
        })).status,
        200,
      );
      const { token: tokCalls } = await hub.issueAppToken(adminToken, 'quota-calls');

      assert.equal(
        (await hub.json('/v1/ai:generate', { method: 'POST', token: tokCalls, body: { tier: 'fast', prompt: '1' } })).status,
        200,
      );
      assert.equal(
        (await hub.json('/v1/ai:generate', { method: 'POST', token: tokCalls, body: { tier: 'fast', prompt: '2' } })).status,
        200,
      );
      const call3 = await hub.json('/v1/ai:generate', {
        method: 'POST',
        token: tokCalls,
        body: { tier: 'fast', prompt: '3' },
      });
      assert.equal(call3.status, 429, call3.text);
      assert.ok(call3.data?.code === 'quota_exceeded' || /quota|limit/i.test(call3.text));
      assert.equal(ollama.requests.length, 2);

      // 2. Cloud token limit (1000 tokens; call 1 uses 1200 tokens, call 2 blocked)
      assert.equal(
        (await hub.installApp(adminToken, {
          'manifest.json': makeManifest({ id: 'quota-tokens', permissions: ['ai:use'] }),
        })).status,
        200,
      );
      assert.equal(
        (await hub.json('/v1/apps/quota-tokens/ai-policy', {
          method: 'PATCH',
          token: adminToken,
          body: { daily_call_limit: 50, daily_token_limit: 1000 },
        })).status,
        200,
      );
      const { token: tokTokens } = await hub.issueAppToken(adminToken, 'quota-tokens');

      const c1 = await hub.json('/v1/ai:generate', {
        method: 'POST',
        token: tokTokens,
        body: { tier: 'smart', prompt: 'first cloud call' },
      });
      assert.equal(c1.status, 200, c1.text);

      const c2 = await hub.json('/v1/ai:generate', {
        method: 'POST',
        token: tokTokens,
        body: { tier: 'smart', prompt: 'second cloud call' },
      });
      assert.equal(c2.status, 429, c2.text);
      assert.ok(c2.data?.code === 'quota_exceeded' || /quota|token|limit/i.test(c2.text));
      assert.equal(anthropic.requests.length, 1);
    } finally {
      if (hub) await hub.stop();
      if (anthropic) await anthropic.close();
      if (ollama) await ollama.close();
    }
  });

  it('T2-15.7: Structured JSON repair retries at most once (1 quota charge on success; 502 on 2nd failure with never 3+ calls)', async () => {
    let hub = null;
    let ollama = null;
    try {
      ollama = await startMockOpenAiServer({
        replies: [{ content: 'not json at all' }, { content: '{"aisle":"Bakery"}' }],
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

      assert.equal(
        (await hub.installApp(adminToken, {
          'manifest.json': makeManifest({ id: 'repair-app', permissions: ['ai:use'] }),
        })).status,
        200,
      );
      assert.equal(
        (await hub.json('/v1/apps/repair-app/ai-policy', {
          method: 'PATCH',
          token: adminToken,
          body: { daily_call_limit: 5 },
        })).status,
        200,
      );
      const { token: appToken } = await hub.issueAppToken(adminToken, 'repair-app');
      const schema = {
        type: 'object',
        required: ['aisle'],
        properties: { aisle: { type: 'string' } },
      };

      // Case A: Repair succeeds on 2nd attempt with only 1 quota charge
      const okRepair = await hub.json('/v1/ai:generate', {
        method: 'POST',
        token: appToken,
        body: { tier: 'fast', prompt: 'Categorize bread', schema },
      });
      assert.equal(okRepair.status, 200, okRepair.text);
      assert.equal(okRepair.data.data.aisle, 'Bakery');
      assert.equal(ollama.requests.length, 2);

      const pol = await hub.json('/v1/apps/repair-app/ai-policy', { token: adminToken });
      assert.equal(pol.data.usage_today.call_count, 1, 'repair retry must NOT double-charge daily quota');

      // Case B: Repair exhausted returns 502 after exact 2 requests (never 3!)
      ollama.reset();
      ollama.enqueueReply(
        { content: 'bad 1' },
        { content: '{"wrong_field": 123}' },
        { content: '{"aisle":"NeverReached"}' },
      );
      const failRepair = await hub.json('/v1/ai:generate', {
        method: 'POST',
        token: appToken,
        body: { tier: 'fast', prompt: 'Categorize broken', schema },
      });
      assert.equal(failRepair.status, 502, failRepair.text);
      assert.equal(ollama.requests.length, 2, 'must cap structured JSON repair at exactly 1 retry (2 total requests)');
    } finally {
      if (hub) await hub.stop();
      if (ollama) await ollama.close();
    }
  });

  it('T2-15.8: Non-admin (member & guest) are forbidden (403) on all admin AI endpoints and empty ai-models returns <3s', async () => {
    const hub = await startHub();
    try {
      const { token: adminToken } = await hub.setup();
      assert.equal(
        (await hub.installApp(adminToken, {
          'manifest.json': makeManifest({ id: 'adm-target', permissions: ['ai:use'] }),
        })).status,
        200,
      );

      const { token: memberToken } = await hub.createPersonAndClaim(adminToken, {
        id: 'member1',
        display_name: 'Member One',
        role: 'member',
      });
      const { token: guestToken } = await hub.createPersonAndClaim(adminToken, {
        id: 'guest2',
        display_name: 'Guest Two',
        role: 'guest',
      });

      const endpoints = [
        ['GET', '/v1/homestead/ai-settings', undefined],
        ['PATCH', '/v1/homestead/ai-settings', { mode: 'off' }],
        ['GET', '/v1/homestead/ai-models', undefined],
        ['POST', '/v1/homestead/ai-settings:test', { tier: 'fast' }],
        ['GET', '/v1/apps/adm-target/ai-policy', undefined],
        ['PATCH', '/v1/apps/adm-target/ai-policy', { local_only: true }],
      ];

      for (const tok of [memberToken, guestToken]) {
        for (const [method, urlPath, body] of endpoints) {
          const r = await hub.json(urlPath, { method, token: tok, body });
          assert.equal(r.status, 403, `expected 403 on ${method} ${urlPath}: ${r.text}`);
        }
      }

      // Admin GET /v1/homestead/ai-models with no local servers bound finishes cleanly in <3s
      const t0 = Date.now();
      const models = await hub.json('/v1/homestead/ai-models', { token: adminToken });
      const elapsed = Date.now() - t0;
      assert.equal(models.status, 200, models.text);
      assert.deepEqual(models.data.providers, []);
      assert.ok(elapsed < 3000, `empty ai-models probe took ${elapsed}ms (expected <3000ms)`);
    } finally {
      await hub.stop();
    }
  });

  it('T2-15.9: Public internet URLs are rejected in local mode (400) along with invalid AI settings & policy inputs', async () => {
    const hub = await startHub();
    try {
      const { token: adminToken } = await hub.setup();
      assert.equal(
        (await hub.installApp(adminToken, {
          'manifest.json': makeManifest({ id: 'val-app', permissions: ['ai:use'] }),
        })).status,
        200,
      );

      for (const badUrl of [
        'https://api.openai.com',
        'http://8.8.8.8:11434',
        'http://example.com:11434',
        'http://169.254.169.254',
      ]) {
        const r = await hub.json('/v1/homestead/ai-settings', {
          method: 'PATCH',
          token: adminToken,
          body: {
            mode: 'local',
            local_provider: { kind: 'ollama', base_url: badUrl },
            tiers: {
              fast: { provider: 'local', model: 'llama3.2:latest' },
              smart: { provider: 'local', model: 'llama3.2:latest' },
              vision: { provider: 'local', model: 'llava:latest' },
            },
          },
        });
        assert.equal(r.status, 400, `expected 400 for non-local URL ${badUrl}: ${r.text}`);
      }

      // Invalid mode, provider, and default daily calls
      assert.equal(
        (await hub.json('/v1/homestead/ai-settings', {
          method: 'PATCH',
          token: adminToken,
          body: { mode: 'magic' },
        })).status,
        400,
      );
      assert.equal(
        (await hub.json('/v1/homestead/ai-settings', {
          method: 'PATCH',
          token: adminToken,
          body: { tiers: { fast: { provider: 'mars', model: 'x' } } },
        })).status,
        400,
      );
      assert.equal(
        (await hub.json('/v1/homestead/ai-settings', {
          method: 'PATCH',
          token: adminToken,
          body: { default_daily_calls_local: 0 },
        })).status,
        400,
      );

      // Invalid policy overrides & unknown app
      assert.equal(
        (await hub.json('/v1/apps/val-app/ai-policy', {
          method: 'PATCH',
          token: adminToken,
          body: { daily_call_limit: 0 },
        })).status,
        400,
      );
      assert.equal(
        (await hub.json('/v1/apps/val-app/ai-policy', {
          method: 'PATCH',
          token: adminToken,
          body: { daily_call_limit: -5 },
        })).status,
        400,
      );
      assert.equal(
        (await hub.json('/v1/apps/no-such-app/ai-policy', {
          method: 'GET',
          token: adminToken,
        })).status,
        404,
      );
    } finally {
      await hub.stop();
    }
  });

  it('T2-15.10: AI audit logging (access_log + ai_access_log) records metadata & outcomes and NEVER stores raw prompts or API keys', async () => {
    let hub = null;
    let ollama = null;
    let anthropic = null;
    const PROMPT_SENTINEL = 'TOP_SECRET_FAMILY_DIARY_9918273';
    const KEY_SENTINEL = 'sk-ant-audit-secret-4412';
    try {
      ollama = await startMockOpenAiServer({ defaultReply: { content: 'audited ok' } });
      anthropic = await startMockAnthropicServer({ expectedApiKey: KEY_SENTINEL });
      hub = await startHub();
      const { token: adminToken } = await hub.setup();

      const cfg = await hub.json('/v1/homestead/ai-settings', {
        method: 'PATCH',
        token: adminToken,
        body: {
          mode: 'hybrid',
          local_provider: { kind: 'ollama', base_url: ollama.url },
          cloud_provider: { kind: 'anthropic', base_url: anthropic.url, api_key: KEY_SENTINEL },
          tiers: {
            fast: { provider: 'local', model: 'llama3.2:latest' },
            smart: { provider: 'cloud', model: 'claude-sonnet-4-5' },
            vision: { provider: 'local', model: 'llava:latest' },
          },
        },
      });
      assert.equal(cfg.status, 200, cfg.text);

      assert.equal(
        (await hub.installApp(adminToken, {
          'manifest.json': makeManifest({
            id: 'audit-ai',
            permissions: ['ai:use'],
            ai: { default_local_only: true, tiers: ['fast', 'smart'] },
          }),
        })).status,
        200,
      );
      assert.equal(
        (await hub.json('/v1/apps/audit-ai/ai-policy', {
          method: 'PATCH',
          token: adminToken,
          body: { daily_call_limit: 1 },
        })).status,
        200,
      );
      const { token: appToken } = await hub.issueAppToken(adminToken, 'audit-ai');

      // (a) ok
      const rOk = await hub.json('/v1/ai:generate', {
        method: 'POST',
        token: appToken,
        body: { tier: 'fast', prompt: `Entry: ${PROMPT_SENTINEL}` },
      });
      assert.equal(rOk.status, 200, rOk.text);

      // (b) local_only_blocked
      const rBlocked = await hub.json('/v1/ai:generate', {
        method: 'POST',
        token: appToken,
        body: { tier: 'smart', prompt: `Cloud blocked: ${PROMPT_SENTINEL}` },
      });
      assert.equal(rBlocked.status, 403, rBlocked.text);

      // (c) quota_exceeded
      const rQuota = await hub.json('/v1/ai:generate', {
        method: 'POST',
        token: appToken,
        body: { tier: 'fast', prompt: `Quota exceeded: ${PROMPT_SENTINEL}` },
      });
      assert.equal(rQuota.status, 429, rQuota.text);

      // Verify /v1/access-log records collection="ai" without leaking prompt or key
      const accessLog = await hub.json('/v1/access-log?days=7', { token: adminToken });
      assert.equal(accessLog.status, 200, accessLog.text);
      const aiEntry = (accessLog.data.results || []).find(
        (e) => e.principal === 'apps/audit-ai' && String(e.collection).startsWith('ai'),
      );
      assert.ok(aiEntry, `expected access_log entry for apps/audit-ai ai: ${accessLog.text}`);
      assert.equal(accessLog.text.includes(PROMPT_SENTINEL), false);
      assert.equal(accessLog.text.includes(KEY_SENTINEL), false);

      // Verify SQLite ai_access_log & access_log rows directly (read-only)
      const aiRows = hub.readSqliteRows(
        'SELECT * FROM ai_access_log WHERE actor = ?',
        ['apps/audit-ai'],
      );
      const outcomes = new Set(aiRows.map((r) => r.outcome));
      assert.ok(outcomes.has('ok'), `expected 'ok' outcome in ${JSON.stringify(aiRows)}`);
      assert.ok(outcomes.has('local_only_blocked'), `expected 'local_only_blocked' in ${JSON.stringify(aiRows)}`);
      assert.ok(outcomes.has('quota_exceeded'), `expected 'quota_exceeded' in ${JSON.stringify(aiRows)}`);
      for (const row of aiRows) {
        assert.ok(row.tier);
        assert.equal(typeof row.blob_count, 'number');
      }

      const allAccessRows = hub.readSqliteRows('SELECT * FROM access_log');
      const serialized = JSON.stringify({ aiRows, allAccessRows });
      assert.equal(serialized.includes(PROMPT_SENTINEL), false, 'raw prompt must NEVER be stored in audit tables');
      assert.equal(serialized.includes(KEY_SENTINEL), false, 'API key must NEVER be stored in audit tables');
    } finally {
      if (hub) await hub.stop();
      if (anthropic) await anthropic.close();
      if (ollama) await ollama.close();
    }
  });
});

// ===========================================================================
// Task 16 Boundaries — Runtime Pool, Timeouts, Call Caps, Sandbox Live Cap & SSE Cancellation
// ===========================================================================
describe('Task 16 Boundaries — Runtime Pool, Timeouts, Call Caps, Sandbox Live Cap & SSE Cancellation', () => {
  it('T2-16.1: Sandbox ai_mode validation rejects invalid values (400) and live mode enforces 5-call hard lifetime cap (429 on 6th)', async () => {
    let hub = null;
    let ollama = null;
    try {
      ollama = await startMockOpenAiServer({ defaultReply: { content: 'live ok' } });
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

      const badSb = await hub.json('/v1/sandboxes', {
        method: 'POST',
        token: adminToken,
        body: { ai_mode: 'unlimited' },
      });
      assert.equal(badSb.status, 400, badSb.text);

      const sb = await hub.json('/v1/sandboxes', {
        method: 'POST',
        token: adminToken,
        body: { copy_apps: false, sample_data: false, ai_mode: 'live' },
      });
      assert.equal(sb.status, 200, sb.text);

      for (let i = 1; i <= 5; i += 1) {
        const res = await hub.json(`/sandboxes/${sb.data.id}/v1/ai:generate`, {
          method: 'POST',
          token: sb.data.token,
          body: { tier: 'fast', prompt: `live call ${i}` },
        });
        assert.equal(res.status, 200, `call ${i} failed: ${res.text}`);
      }
      assert.equal(ollama.requests.length, 5);

      const sixth = await hub.json(`/sandboxes/${sb.data.id}/v1/ai:generate`, {
        method: 'POST',
        token: sb.data.token,
        body: { tier: 'fast', prompt: 'live call 6' },
      });
      assert.equal(sixth.status, 429, sixth.text);
      assert.equal(ollama.requests.length, 5, '6th live sandbox call must NOT reach provider');
    } finally {
      if (hub) await hub.stop();
      if (ollama) await ollama.close();
    }
  });

  it('T2-16.2: QuickJS rejects 4th AI call in a single handler run while excluding available() and capabilities() from the cap', async () => {
    let hub = null;
    let ollama = null;
    try {
      ollama = await startMockOpenAiServer({ defaultReply: { content: 'ok' } });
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

      const inst = await hub.installApp(adminToken, {
        'manifest.json': makeManifest({
          id: 'run-cap-app',
          permissions: ['ai:use'],
          handlers: [
            { id: 'four-calls', file: 'handlers/four.js', from_pages: true },
          ],
        }),
        'handlers/four.js': `function run() {
          homestead.ai.available();
          homestead.ai.capabilities();
          homestead.ai.generate({ tier: 'fast', prompt: '1' });
          homestead.ai.generate({ tier: 'fast', prompt: '2' });
          homestead.ai.generate({ tier: 'fast', prompt: '3' });
          return homestead.ai.generate({ tier: 'fast', prompt: '4' });
        }`,
      });
      assert.equal(inst.status, 200, inst.text);

      const run = await hub.json('/v1/apps/run-cap-app:runHandler', {
        method: 'POST',
        token: adminToken,
        body: { handler: 'four-calls' },
      });
      assert.equal(run.status, 200, run.text);
      assert.equal(run.data.status, 'failed', run.text);
      assert.match(String(run.data.error || ''), /3|limit|cap|per.?run/i);
      assert.equal(ollama.requests.length, 3, 'exactly 3 AI calls should succeed before 4th is rejected');
    } finally {
      if (hub) await hub.stop();
      if (ollama) await ollama.close();
    }
  });

  it(
    'T2-16.3: QuickJS 11.5s AI I/O pauses 10s JS CPU guard and does not block concurrent from_pages handler, while while(true) still aborts',
    { timeout: 45000 },
    async () => {
      let hub = null;
      let ollama = null;
      try {
        ollama = await startMockOpenAiServer({
          defaultReply: { content: 'slow OCR complete', delayMs: 11500 },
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

        const inst = await hub.installApp(adminToken, {
          'manifest.json': makeManifest({
            id: 'pool-tester',
            permissions: ['ai:use'],
            handlers: [
              { id: 'slow-ai', file: 'handlers/slow.js', from_pages: true },
              { id: 'fast-ping', file: 'handlers/ping.js', from_pages: true },
              { id: 'infinite-loop', file: 'handlers/loop.js', from_pages: true },
            ],
          }),
          'handlers/slow.js': `function run() {
            return homestead.ai.generate({ tier: 'smart', prompt: 'Slow OCR' });
          }`,
          'handlers/ping.js': `function run() {
            return { pong: true };
          }`,
          'handlers/loop.js': `function run() {
            while (true) {}
          }`,
        });
        assert.equal(inst.status, 200, inst.text);

        // 1. Fire slow 11.5s AI handler (>10s JS CPU guard)
        const slowPromise = hub.json('/v1/apps/pool-tester:runHandler', {
          method: 'POST',
          token: adminToken,
          body: { handler: 'slow-ai' },
          timeoutMs: 25000,
        });

        await waitFor(() => ollama.requests.length >= 1, {
          timeoutMs: 4000,
          label: 'slow-ai request reaching mock Ollama',
        });

        // 2. Concurrent fast-ping must complete immediately (<2s), never blocked behind slow-ai
        const tPing = Date.now();
        const pingRes = await hub.json('/v1/apps/pool-tester:runHandler', {
          method: 'POST',
          token: adminToken,
          body: { handler: 'fast-ping' },
        });
        const fastElapsed = Date.now() - tPing;
        assert.equal(pingRes.status, 200, pingRes.text);
        assert.equal(pingRes.data.status, 'succeeded', pingRes.text);
        assert.equal(pingRes.data.result.pong, true);
        assert.ok(fastElapsed < 2000, `concurrent fast-ping took ${fastElapsed}ms (expected <2000ms)`);

        // 3. Slow 11.5s AI handler succeeds cleanly (proving JS CPU clock paused during AI I/O)
        const slowRes = await slowPromise;
        assert.equal(slowRes.status, 200, slowRes.text);
        assert.equal(slowRes.data.status, 'succeeded', slowRes.text);
        assert.equal(slowRes.data.result.text, 'slow OCR complete');

        // 4. Runaway JS loop still hits the 10s JS CPU guard
        const loopRes = await hub.json('/v1/apps/pool-tester:runHandler', {
          method: 'POST',
          token: adminToken,
          body: { handler: 'infinite-loop' },
          timeoutMs: 20000,
        });
        assert.equal(loopRes.status, 200, loopRes.text);
        assert.equal(loopRes.data.status, 'failed', loopRes.text);
        assert.match(String(loopRes.data.error || ''), /time|timeout|limit|10/i);
      } finally {
        if (hub) await hub.stop();
        if (ollama) await ollama.close();
      }
    },
  );

  it('T2-16.4: SSE client disconnect mid-stream cancels upstream mock provider request cleanly', async () => {
    let hub = null;
    let ollama = null;
    try {
      ollama = await startMockOpenAiServer({
        replies: [{ chunks: ['chunk-1', 'chunk-2'], chunkDelayMs: 150, holdOpen: true }],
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

      assert.equal(
        (await hub.installApp(adminToken, {
          'manifest.json': makeManifest({ id: 'sse-cancel-app', permissions: ['ai:use'] }),
        })).status,
        200,
      );
      const { token: appToken } = await hub.issueAppToken(adminToken, 'sse-cancel-app');

      const ac = new AbortController();
      const sse = await hub.postSse('/v1/ai:generate', {
        token: appToken,
        body: { tier: 'fast', prompt: 'Long stream', stream: true },
        signal: ac.signal,
        onEvent(ev) {
          if (ev.event === 'delta') ac.abort();
        },
      });
      assert.equal(sse.aborted, true);
      assert.ok(sse.deltas.length >= 1, 'expected at least 1 delta before abort');

      const disc = await ollama.waitForDisconnect({ count: 1, timeoutMs: 4000 });
      assert.ok(disc >= 1, 'upstream mock provider must observe disconnect cancellation');
    } finally {
      if (hub) await hub.stop();
      if (ollama) await ollama.close();
    }
  });

  it('T2-16.5: POST /v1/ai:generate rejects off tier, missing ai:use, malformed schema, and Web SDK hs.ai.stream rejects on AbortSignal & provider error', async () => {
    let hub = null;
    let ollama = null;
    try {
      ollama = await startMockOpenAiServer({
        defaultReply: { status: 500, error: 'provider crash' },
      });
      hub = await startHub();
      const { token: adminToken } = await hub.setup();

      assert.equal(
        (await hub.installApp(adminToken, {
          'manifest.json': makeManifest({
            id: 'ai-ok-app',
            permissions: ['ai:use'],
            pages: { entry: 'index.html' },
          }),
          'index.html': '<!doctype html><html><body>hi</body></html>',
        })).status,
        200,
      );
      assert.equal(
        (await hub.installApp(adminToken, {
          'manifest.json': makeManifest({
            id: 'no-ai-app',
            permissions: ['people:read'],
          }),
        })).status,
        200,
      );

      const { token: aiToken } = await hub.issueAppToken(adminToken, 'ai-ok-app');
      const { token: noAiToken } = await hub.issueAppToken(adminToken, 'no-ai-app');

      // 1. AI mode off -> 503/412
      const offRes = await hub.json('/v1/ai:generate', {
        method: 'POST',
        token: aiToken,
        body: { tier: 'fast', prompt: 'Hello while off' },
      });
      assert.ok([412, 503].includes(offRes.status), `expected 412/503 when AI off, got ${offRes.status}: ${offRes.text}`);

      // Enable local mode with failing provider
      assert.equal(
        (await hub.json('/v1/homestead/ai-settings', {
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
        })).status,
        200,
      );

      // 2. App without ai:use -> 403 on capabilities and generate
      assert.equal(
        (await hub.json('/v1/ai/capabilities', { token: noAiToken })).status,
        403,
      );
      assert.equal(
        (await hub.json('/v1/ai:generate', {
          method: 'POST',
          token: noAiToken,
          body: { tier: 'fast', prompt: 'unauthorized' },
        })).status,
        403,
      );

      // 3. Malformed JSON schema -> 400 with 0 provider calls
      const badSchema = await hub.json('/v1/ai:generate', {
        method: 'POST',
        token: aiToken,
        body: { tier: 'fast', prompt: 'bad schema', schema: { type: 'banana' } },
      });
      assert.equal(badSchema.status, 400, badSchema.text);
      assert.equal(ollama.requests.length, 0);

      // 4. Web SDK hs.ai.stream rejects cleanly on pre-aborted AbortSignal & upstream provider 500 error
      const { token: pageToken } = await hub.authorizePage(adminToken, 'ai-ok-app');
      const { connect } = await import(pathToFileURL(path.join(REPO_ROOT, 'sdk/js/homestead.js')).href);
      const hs = await connect(hub.sdkOptions('ai-ok-app', pageToken));

      const ac = new AbortController();
      ac.abort();
      await assert.rejects(
        () => hs.ai.stream({ tier: 'fast', prompt: 'aborted' }, () => {}, { signal: ac.signal }),
        (err) => err.name === 'AbortError',
      );

      await assert.rejects(
        () => hs.ai.stream({ tier: 'fast', prompt: 'trigger provider 500' }, () => {}),
        (err) => err instanceof Error && (err.name === 'HomesteadError' || /error|500|502|fail/i.test(err.message)),
      );
    } finally {
      if (hub) await hub.stop();
      if (ollama) await ollama.close();
    }
  });
});

// ===========================================================================
// Task 17 Boundaries — Personalization Security & Onboarding Auth (3 tests)
// ===========================================================================
describe('Task 17 Boundaries — Personalization Security & Onboarding Auth', () => {
  it('T2-17.1: Reject SVG/CSS injection & non-palette values (400) and safely fall back on tampered SQLite settings', async () => {
    const tmpDir = makeTempDir('homestead-t17-sec-');
    const dbPath = path.join(tmpDir, 'homestead.db');
    let hub = null;
    try {
      hub = await startHub({ tmpDir, dbPath, keepDir: true });
      const { token: adminToken } = await hub.setup({ homestead_name: 'Sec Home' });

      const badPayloads = [
        { accent_color: '"><script>alert(1)</script>' },
        { accent_color: '#ff00ff' },
        { accent_color: 'red' },
        { emblem: '<svg onload=alert(1)>' },
        { emblem: '' },
      ];
      for (const body of badPayloads) {
        const res = await hub.json('/v1/homestead', {
          method: 'PATCH',
          token: adminToken,
          body,
        });
        assert.equal(res.status, 400, `expected 400 for ${JSON.stringify(body)}, got ${res.status}: ${res.text}`);
      }

      // Create an invite before tampering DB settings directly
      const pRes = await hub.json('/v1/people?id=guest17', {
        method: 'POST',
        token: adminToken,
        body: { display_name: 'Guest Seventeen', role: 'guest' },
      });
      assert.equal(pRes.status, 200, pRes.text);
      const invRes = await hub.json('/v1/invites', {
        method: 'POST',
        token: adminToken,
        body: { person: 'people/guest17' },
      });
      assert.equal(invRes.status, 200, invRes.text);
      const inviteId = invRes.data.id;

      // Stop hub, tamper SQLite settings directly, restart hub
      await hub.stop();
      setSqliteSetting(dbPath, 'homestead_accent_color', '"><script>x</script>');
      setSqliteSetting(dbPath, 'homestead_emblem', '<img src=x>');
      hub = await startHub({ tmpDir, dbPath, keepDir: true });

      const iconRes = await hub.request('/icon.svg');
      assert.equal(iconRes.status, 200);
      assert.equal(iconRes.text.includes('<script>'), false, iconRes.text);
      assert.ok(iconRes.text.includes('#2f6f4e'), iconRes.text);

      const manifestRes = await hub.json('/manifest.webmanifest');
      assert.equal(manifestRes.status, 200);
      assert.equal(manifestRes.data.theme_color, '#2f6f4e');

      const landingRes = await hub.request(`/i/${inviteId}`);
      assert.equal(landingRes.status, 200);
      assert.equal(landingRes.text.includes('<script>x'), false, landingRes.text);
      assert.equal(landingRes.text.includes('<img'), false, landingRes.text);
      assert.ok(landingRes.text.includes('#2f6f4e'), landingRes.text);
      assert.ok(landingRes.text.includes('🏡'), landingRes.text);
    } finally {
      if (hub) await hub.stop();
      cleanupDir(tmpDir);
    }
  });

  it('T2-17.2: Role enforcement on PATCH /v1/homestead and GET /v1/homestead/onboarding-events (401/403)', async () => {
    let hub = null;
    try {
      hub = await startHub();
      const { token: adminToken } = await hub.setup({ homestead_name: 'Authz Home' });
      const { token: memberToken } = await hub.createPersonAndClaim(adminToken, {
        id: 'member17',
        display_name: 'Member Seventeen',
        role: 'member',
      });

      const unauthPatch = await hub.json('/v1/homestead', {
        method: 'PATCH',
        body: { emblem: '🌲' },
      });
      assert.equal(unauthPatch.status, 401, unauthPatch.text);

      const memberPatch = await hub.json('/v1/homestead', {
        method: 'PATCH',
        token: memberToken,
        body: { emblem: '🌲' },
      });
      assert.equal(memberPatch.status, 403, memberPatch.text);

      const unauthEvents = await hub.json('/v1/homestead/onboarding-events');
      assert.equal(unauthEvents.status, 401, unauthEvents.text);

      const memberEvents = await hub.json('/v1/homestead/onboarding-events', {
        token: memberToken,
      });
      assert.equal(memberEvents.status, 403, memberEvents.text);
    } finally {
      if (hub) await hub.stop();
    }
  });

  it('T2-17.3: Revoked device sessions are excluded from active GET /v1/homestead/onboarding-events', async () => {
    let hub = null;
    try {
      hub = await startHub();
      const { token: adminToken } = await hub.setup({ homestead_name: 'Revoke Events Home' });

      const base = await hub.json('/v1/homestead/onboarding-events', { token: adminToken });
      assert.equal(base.status, 200, base.text);
      const baseCount = base.data.session_count;

      await hub.createPersonAndClaim(adminToken, {
        id: 'rev17',
        display_name: 'Revoke Member',
        role: 'member',
        device_name: 'Revoked Phone',
      });

      const withDev = await hub.json('/v1/homestead/onboarding-events', { token: adminToken });
      assert.equal(withDev.status, 200, withDev.text);
      assert.equal(withDev.data.session_count, baseCount + 1);
      const devSession = withDev.data.recent_sessions.find((s) => s.principal === 'people/rev17');
      assert.ok(devSession, `expected people/rev17 session in ${withDev.text}`);

      const del = await hub.json(`/v1/people/rev17/devices/${devSession.id}`, {
        method: 'DELETE',
        token: adminToken,
      });
      assert.equal(del.status, 200, del.text);

      const afterRevoke = await hub.json('/v1/homestead/onboarding-events', { token: adminToken });
      assert.equal(afterRevoke.status, 200, afterRevoke.text);
      assert.equal(afterRevoke.data.session_count, baseCount);
      assert.equal(
        afterRevoke.data.recent_sessions.some((s) => s.id === devSession.id),
        false,
        `revoked session ${devSession.id} should not appear in active recent_sessions`,
      );
    } finally {
      if (hub) await hub.stop();
    }
  });
});
