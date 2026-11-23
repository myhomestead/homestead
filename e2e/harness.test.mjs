// Self-test suite for e2e/harness.mjs (runs without compiled Rust binaries).
import assert from 'node:assert/strict';
import crypto from 'node:crypto';
import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { describe, it } from 'node:test';
import { pathToFileURL } from 'node:url';
import zlib from 'node:zlib';

import {
  DNS_TYPE,
  REPO_ROOT,
  TINY_PDF_BUFFER,
  TINY_PNG_BASE64,
  TINY_PNG_BUFFER,
  buildMdnsQuery,
  buildMdnsResponse,
  buildSdkOptions,
  buildTarGz,
  cleanupDir,
  collectionResolutions,
  computeBundleSha256,
  createSseParser,
  decodeDnsName,
  encodeBundleFiles,
  encodeDnsName,
  extractJsFunctionBody,
  extractJsStringLiterals,
  findHubCopyViolations,
  findTrustBadgeViolations,
  getFreePort,
  listJsonFilesRecursive,
  makeOversizedPngBuffer,
  makeTempDir,
  parseMdnsPacket,
  parseSseEvents,
  pkcePair,
  rawHttpRequest,
  readSqliteRows,
  readSseStream,
  setSqliteSetting,
  startHub,
  startMockAnthropicServer,
  startMockLmStudioServer,
  startMockOllamaServer,
  startMockOpenAiServer,
  startMockRegistryServer,
} from './harness.mjs';

describe('e2e/harness.mjs self-tests', () => {
  it('getFreePort returns valid distinct unused TCP ports', async () => {
    const p1 = await getFreePort();
    const p2 = await getFreePort();
    assert.equal(typeof p1, 'number');
    assert.equal(typeof p2, 'number');
    assert.ok(p1 > 1024 && p1 <= 65535, `expected ephemeral port, got ${p1}`);
    assert.ok(p2 > 1024 && p2 <= 65535, `expected ephemeral port, got ${p2}`);
    assert.notEqual(p1, p2);
  });

  it('makeTempDir and cleanupDir create and delete isolated directories', () => {
    const dir = makeTempDir('homestead-selftest-');
    assert.ok(fs.existsSync(dir));
    fs.writeFileSync(path.join(dir, 'probe.txt'), 'hello');
    cleanupDir(dir);
    assert.equal(fs.existsSync(dir), false);
  });

  it('encodeBundleFiles encodes UTF-8 strings and binary buffers to standard base64', () => {
    const bin = Buffer.from([0x00, 0xff, 0x89, 0x50, 0x4e, 0x47]);
    const u8 = new Uint8Array([0xde, 0xad, 0xbe, 0xef]);
    const encoded = encodeBundleFiles({
      'manifest.json': '{"id":"demo"}',
      'icon.png': bin,
      'raw.bin': u8,
    });
    assert.equal(encoded['manifest.json'], Buffer.from('{"id":"demo"}', 'utf8').toString('base64'));
    assert.equal(encoded['icon.png'], bin.toString('base64'));
    assert.equal(encoded['raw.bin'], Buffer.from(u8).toString('base64'));
  });

  it('computeBundleSha256 matches exact canonical bundle_digest algorithm', () => {
    const files = {
      'index.html': '<h1>Hi</h1>',
      'manifest.json': '{"id":"a"}',
    };
    const actual = computeBundleSha256(files);

    // Manually compute expected: bytewise sorted paths, raw 32-byte inner SHA-256
    const h1 = crypto.createHash('sha256').update('<h1>Hi</h1>', 'utf8').digest();
    const h2 = crypto.createHash('sha256').update('{"id":"a"}', 'utf8').digest();
    const expected = crypto
      .createHash('sha256')
      .update(Buffer.from('index.html', 'utf8'))
      .update(Buffer.from([0x00]))
      .update(h1)
      .update(Buffer.from([0x0a]))
      .update(Buffer.from('manifest.json', 'utf8'))
      .update(Buffer.from([0x00]))
      .update(h2)
      .update(Buffer.from([0x0a]))
      .digest('hex');

    assert.equal(actual, expected);
    assert.match(actual, /^[0-9a-f]{64}$/);
  });

  it('computeBundleSha256 sorts paths bytewise UTF-8 deterministically regardless of key order', () => {
    // Bytewise UTF-8: 'Z/file.js' (0x5a) < 'a/file.js' (0x61) < 'handlers/b.js'
    const a = computeBundleSha256({
      'handlers/b.js': 'b',
      'a/file.js': 'a',
      'Z/file.js': 'z',
    });
    const b = computeBundleSha256({
      'Z/file.js': 'z',
      'handlers/b.js': 'b',
      'a/file.js': 'a',
    });
    assert.equal(a, b);

    // Verify 'Z/file.js' actually came before 'a/file.js' (different from swapped order)
    const manual = crypto.createHash('sha256');
    for (const [p, c] of [
      ['Z/file.js', 'z'],
      ['a/file.js', 'a'],
      ['handlers/b.js', 'b'],
    ]) {
      manual.update(Buffer.from(p, 'utf8'));
      manual.update(Buffer.from([0]));
      manual.update(crypto.createHash('sha256').update(c, 'utf8').digest());
      manual.update(Buffer.from([0x0a]));
    }
    assert.equal(a, manual.digest('hex'));
  });

  it('buildTarGz creates a valid gzipped POSIX ustar tar archive with verified checksums', () => {
    const gz = buildTarGz({
      'repo-abc123/examples/demo/manifest.json': '{"id":"demo"}',
      'repo-abc123/examples/demo/index.html': '<p>Hello</p>',
    });
    // Verify gzip magic header (0x1f 0x8b)
    assert.equal(gz[0], 0x1f);
    assert.equal(gz[1], 0x8b);

    const tar = zlib.gunzipSync(gz);
    assert.equal(tar.length % 512, 0);

    // Parse first entry (sorted: index.html before manifest.json)
    const hdr1 = tar.subarray(0, 512);
    const name1 = hdr1.subarray(0, 100).toString('utf8').replace(/\0.*$/, '');
    const magic1 = hdr1.subarray(257, 263).toString('ascii');
    const size1 = parseInt(hdr1.subarray(124, 136).toString('ascii').replace(/\0.*$/, '').trim(), 8);
    const storedChk = parseInt(hdr1.subarray(148, 156).toString('ascii').replace(/\0.*$/, '').trim(), 8);

    // Recompute ustar header checksum
    let computedChk = 0;
    for (let i = 0; i < 512; i++) {
      computedChk += i >= 148 && i < 156 ? 0x20 : hdr1[i];
    }

    assert.equal(name1, 'repo-abc123/examples/demo/index.html');
    assert.equal(magic1, 'ustar\0');
    assert.equal(size1, '<p>Hello</p>'.length);
    assert.equal(storedChk, computedChk);
    assert.equal(tar.subarray(512, 512 + size1).toString('utf8'), '<p>Hello</p>');

    // Parse second entry at offset 1024
    const hdr2 = tar.subarray(1024, 1536);
    const name2 = hdr2.subarray(0, 100).toString('utf8').replace(/\0.*$/, '');
    const size2 = parseInt(hdr2.subarray(124, 136).toString('ascii').replace(/\0.*$/, '').trim(), 8);
    assert.equal(name2, 'repo-abc123/examples/demo/manifest.json');
    assert.equal(tar.subarray(1536, 1536 + size2).toString('utf8'), '{"id":"demo"}');

    // Last 1024 bytes must be all zeros (tar EOF)
    const eof = tar.subarray(tar.length - 1024);
    assert.ok(eof.every((byte) => byte === 0));
  });

  it('buildTarGz splits >100-byte paths into POSIX ustar prefix and name', () => {
    const longPrefix = 'owner-repo-0123456789abcdef0123456789abcdef01234567/examples/very-long-app-directory-name/nested';
    const fullPath = `${longPrefix}/handlers/process.js`;
    assert.ok(fullPath.length > 100);
    const tar = zlib.gunzipSync(buildTarGz({ [fullPath]: 'function run() {}' }));
    const hdr = tar.subarray(0, 512);
    const namePart = hdr.subarray(0, 100).toString('utf8').replace(/\0.*$/, '');
    const prefixPart = hdr.subarray(345, 500).toString('utf8').replace(/\0.*$/, '');
    assert.equal(`${prefixPart}/${namePart}`, fullPath);
  });

  it('pkcePair generates valid RFC 7636 verifier and exact S256 challenge without padding', () => {
    const { verifier, challenge } = pkcePair();
    assert.ok(verifier.length >= 43 && verifier.length <= 128);
    assert.match(verifier, /^[A-Za-z0-9\-._~]+$/);
    assert.equal(challenge.includes('='), false);
    const expected = crypto.createHash('sha256').update(verifier, 'utf8').digest('base64url');
    assert.equal(challenge, expected);
  });

  it('collectionResolutions builds canonical resolution objects', () => {
    assert.deepEqual(collectionResolutions.createDefault(), { mode: 'create_default' });
    assert.deepEqual(collectionResolutions.createSeparate('app_b_chores'), {
      mode: 'create_separate',
      target_name: 'app_b_chores',
    });
    assert.deepEqual(
      collectionResolutions.bindExisting({
        target_collection: 'tasks',
        filter: 'list == "Chores"',
        defaults: { list: 'Chores' },
        field_map: { label: 'title' },
      }),
      {
        mode: 'bind_existing',
        target_collection: 'tasks',
        filter: 'list == "Chores"',
        defaults: { list: 'Chores' },
        field_map: { label: 'title' },
      },
    );
  });

  it('rawHttpRequest sends custom Host header and preserves 302 without auto-following redirects', async () => {
    const port = await getFreePort();
    const seen = [];
    const srv = http.createServer((req, res) => {
      seen.push({ host: req.headers.host, url: req.url, method: req.method });
      if (req.url === '/redirect') {
        res.writeHead(302, {
          Location: 'http://demo.apps.localhost:9999/index.html#homestead_token=hsp_abc',
        });
        res.end();
        return;
      }
      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify({ receivedHost: req.headers.host }));
    });
    await new Promise((r) => srv.listen(port, '127.0.0.1', r));

    try {
      const r1 = await rawHttpRequest({
        port,
        method: 'GET',
        path: '/probe',
        headers: { Host: 'demo.apps.localhost:9999' },
      });
      assert.equal(r1.status, 200);
      assert.equal(r1.json.receivedHost, 'demo.apps.localhost:9999');

      const r2 = await rawHttpRequest({
        port,
        method: 'GET',
        path: '/redirect',
        headers: { Host: 'demo.apps.localhost:9999' },
      });
      assert.equal(r2.status, 302);
      assert.equal(
        r2.headers.location,
        'http://demo.apps.localhost:9999/index.html#homestead_token=hsp_abc',
      );
      assert.equal(seen.length, 2);
    } finally {
      await new Promise((r) => srv.close(r));
    }
  });

  it('startMockOllamaServer serves /api/tags with expected JSON and closes cleanly', async () => {
    const port = await getFreePort();
    const mock = await startMockOllamaServer({
      port,
      models: ['llama3.2:latest', 'qwen2.5:7b'],
    });
    try {
      const res = await rawHttpRequest({ port, path: '/api/tags' });
      assert.equal(res.status, 200);
      assert.equal(res.json.models.length, 2);
      assert.equal(res.json.models[0].name, 'llama3.2:latest');
      assert.equal(res.json.models[1].name, 'qwen2.5:7b');
      assert.equal(mock.requests.length, 1);
    } finally {
      await mock.close();
    }
  });

  it('startMockLmStudioServer serves /v1/models with expected JSON and closes cleanly', async () => {
    const port = await getFreePort();
    const mock = await startMockLmStudioServer({
      port,
      models: ['local-model-8b'],
    });
    try {
      const res = await rawHttpRequest({ port, path: '/v1/models' });
      assert.equal(res.status, 200);
      assert.equal(res.json.object, 'list');
      assert.deepEqual(res.json.data, [{ id: 'local-model-8b', object: 'model' }]);
    } finally {
      await mock.close();
    }
  });

  it('startMockRegistryServer serves index.json and .tar.gz archives cleanly', async () => {
    const tarGz = buildTarGz({ 'repo-sha/manifest.json': '{"id":"test-app"}' });
    const mock = await startMockRegistryServer({
      index: { apps: [{ id: 'test-app', kind: 'bundle' }], advisories: [] },
      tarballs: { '/tar.gz/deadbeef': tarGz },
    });
    try {
      const idx = await rawHttpRequest({ port: mock.port, path: '/registry/index.json' });
      assert.equal(idx.status, 200);
      assert.equal(idx.json.apps[0].id, 'test-app');

      const tb = await rawHttpRequest({ port: mock.port, path: '/owner/repo/tar.gz/deadbeef' });
      assert.equal(tb.status, 200);
      assert.deepEqual(tb.body, tarGz);

      const miss = await rawHttpRequest({ port: mock.port, path: '/missing' });
      assert.equal(miss.status, 404);
    } finally {
      await mock.close();
    }
  });

  it('buildMdnsQuery encodes valid RFC 6762 PTR/SRV/TXT/A queries', () => {
    const q = buildMdnsQuery('_homestead._tcp.local.', DNS_TYPE.PTR);
    const parsed = parseMdnsPacket(q);
    assert.equal(parsed.qr, 0);
    assert.equal(parsed.qdcount, 1);
    assert.equal(parsed.questions[0].name, '_homestead._tcp.local');
    assert.equal(parsed.questions[0].qtype, DNS_TYPE.PTR);
    assert.equal(parsed.questions[0].qclass, 1);
  });

  it('buildMdnsResponse and parseMdnsPacket round-trip PTR, SRV, TXT, and A records', () => {
    const pktBuf = buildMdnsResponse({
      answers: [
        {
          name: '_homestead._tcp.local',
          type: DNS_TYPE.PTR,
          target: 'ellis-homestead._homestead._tcp.local',
        },
      ],
      additionals: [
        {
          name: 'ellis-homestead._homestead._tcp.local',
          type: DNS_TYPE.SRV,
          priority: 0,
          weight: 0,
          port: 8787,
          target: 'ellis-homestead.local',
        },
        {
          name: 'ellis-homestead._homestead._tcp.local',
          type: DNS_TYPE.TXT,
          entries: [
            'name=Ellis Homestead',
            'origin=http://ellis-homestead.local:8787',
            'front_door=https://ellis.example.com',
          ],
        },
        {
          name: 'ellis-homestead.local',
          type: DNS_TYPE.A,
          ip: '192.168.1.42',
        },
      ],
    });

    const parsed = parseMdnsPacket(pktBuf);
    assert.equal(parsed.qr, 1);
    assert.equal(parsed.aa, 1);
    assert.equal(parsed.answers.length, 1);
    assert.equal(parsed.answers[0].target, 'ellis-homestead._homestead._tcp.local');

    const srv = parsed.additionals.find((r) => r.type === DNS_TYPE.SRV);
    assert.deepEqual(srv.srv, {
      priority: 0,
      weight: 0,
      port: 8787,
      target: 'ellis-homestead.local',
    });

    const txt = parsed.additionals.find((r) => r.type === DNS_TYPE.TXT);
    assert.deepEqual(txt.txt.map, {
      name: 'Ellis Homestead',
      origin: 'http://ellis-homestead.local:8787',
      front_door: 'https://ellis.example.com',
    });

    const aRec = parsed.additionals.find((r) => r.type === DNS_TYPE.A);
    assert.equal(aRec.ip, '192.168.1.42');
  });

  it('parseMdnsPacket decompresses RFC 1035 0xC0 compression pointers cleanly', () => {
    // Build a packet where PTR target uses a 0xC0 pointer back to "_homestead._tcp.local" at offset 12
    const header = Buffer.alloc(12, 0);
    header.writeUInt16BE(0x8400, 2); // QR=1, AA=1
    header.writeUInt16BE(1, 6); // ANCOUNT=1

    const ownerName = encodeDnsName('_homestead._tcp.local'); // starts at offset 12
    const compressedTarget = Buffer.concat([
      Buffer.from([5]),
      Buffer.from('ellis', 'utf8'),
      Buffer.from([0xc0, 0x0c]), // pointer to offset 12 ("_homestead._tcp.local")
    ]);
    const rrMeta = Buffer.alloc(10);
    rrMeta.writeUInt16BE(DNS_TYPE.PTR, 0);
    rrMeta.writeUInt16BE(0x0001, 2);
    rrMeta.writeUInt32BE(120, 4);
    rrMeta.writeUInt16BE(compressedTarget.length, 8);

    const pkt = parseMdnsPacket(Buffer.concat([header, ownerName, rrMeta, compressedTarget]));
    assert.equal(pkt.answers[0].name, '_homestead._tcp.local');
    assert.equal(pkt.answers[0].target, 'ellis._homestead._tcp.local');
  });

  it('parseMdnsPacket and decodeDnsName reject truncated, out-of-bounds, and looping pointer packets', () => {
    // Truncated header
    assert.throws(() => parseMdnsPacket(Buffer.from([0, 0, 0])), /Truncated DNS header/);

    // Truncated label
    const badLabel = Buffer.concat([Buffer.alloc(12, 0), Buffer.from([10, 65, 66])]);
    badLabel.writeUInt16BE(1, 4);
    assert.throws(() => parseMdnsPacket(badLabel), /Truncated DNS label/);

    // Out-of-bounds compression pointer
    const oobPtr = Buffer.from([0xc0, 0x50]);
    assert.throws(() => decodeDnsName(oobPtr, 0), /out of bounds/);

    // Self-referential infinite loop pointer (offset 0 -> 0)
    const selfLoop = Buffer.from([0xc0, 0x00]);
    assert.throws(() => decodeDnsName(selfLoop, 0), /loop detected/);

    // 2-node cycle (offset 0 -> 2, offset 2 -> 0)
    const twoCycle = Buffer.from([0xc0, 0x02, 0xc0, 0x00]);
    assert.throws(() => decodeDnsName(twoCycle, 0), /loop detected/);
  });

  it('buildSdkOptions connects real sdk/js/homestead.js cleanly to a local HTTP server', async () => {
    const port = await getFreePort();
    const seen = [];
    const srv = http.createServer((req, res) => {
      const chunks = [];
      req.on('data', (c) => chunks.push(c));
      req.on('end', () => {
        seen.push({
          method: req.method,
          url: req.url,
          auth: req.headers.authorization,
          body: Buffer.concat(chunks).toString('utf8'),
        });
        if (req.url === '/v1/sessions/current') {
          res.writeHead(200, { 'Content-Type': 'application/json' });
          res.end(JSON.stringify({ principal: 'people/alex', app: 'demo-app' }));
          return;
        }
        if (req.url === '/v1/apps/demo-app:runHandler') {
          res.writeHead(200, { 'Content-Type': 'application/json' });
          res.end(JSON.stringify({ ok: true, pong: true }));
          return;
        }
        if (req.url === '/v1/unauth') {
          res.writeHead(401, { 'Content-Type': 'application/json' });
          res.end(JSON.stringify({ error: 'unauthorized' }));
          return;
        }
        res.writeHead(200, { 'Content-Type': 'application/json' });
        res.end(JSON.stringify({ results: [] }));
      });
    });
    await new Promise((r) => srv.listen(port, '127.0.0.1', r));

    try {
      const sdkUrl = pathToFileURL(path.join(REPO_ROOT, 'sdk/js/homestead.js')).href;
      const { connect } = await import(sdkUrl);

      const hs = await connect(buildSdkOptions({ port, appId: 'demo-app', token: 'hsp_testtok' }));
      assert.equal(hs.hub, `http://localhost:${port}`);

      const run = await hs.runHandler('ping', { x: 1 });
      assert.equal(run.pong, true);
      assert.ok(
        seen.some((r) => r.url === '/v1/apps/demo-app:runHandler' && r.auth === 'Bearer hsp_testtok'),
        `expected /v1/apps/demo-app:runHandler (not apps/null), saw: ${JSON.stringify(seen)}`,
      );

      // Unexpected 401 should fail immediately via location.assign instead of hanging forever
      await assert.rejects(
        () => hs.records.list('unauth'),
        /Unexpected SDK navigation\/signIn redirect/i,
      );
    } finally {
      srv.closeAllConnections?.();
      await new Promise((r) => srv.close(r));
    }
  });

  it('extractJsStringLiterals, findHubCopyViolations, and findTrustBadgeViolations handle complex JS lexing and allowlists', () => {
    const sample = [
      '// Comments can mention hub, Verified, and Unverified freely',
      '/* Multi-line comment mentioning hub and Trusted app */',
      'const a = b.size / 1048576;',
      'const c = obj.return / 2;',
      'if (flag) /Edg\\/|["\']hub["\']/.test(ua);',
      'const nested = `prefix · ${ok ? `inner ${"unverified app"}` : "ok"} · tail`;',
      'const multi = `<span class="badge">\nVerified\n</span>`;',
      'const urlWithHub = "Open https://example.com/hub to manage your hub settings";',
      'const urlOnly = "https://github.com/rambleraptor/homestead2/hub";',
      'const apiOnly = "/v1/hub/status";',
      'const commentInStr = "keep // this hub text";',
      'const redirectWarn = `Signing in finishes at ${host}. Only continue if you trust that address.`;',
      'const backupOk1 = "Backup verified";',
      'const backupOk2 = `✓ Backup ${name} verified`;',
      'const bad1 = "Trusted";',
      'const bad2 = "Untrusted";',
      'const bad3 = "Not verified";',
      'const bad4 = "Verified by community";',
      'const bad5 = "Trust level: high";',
    ].join('\n');

    const lits = extractJsStringLiterals(sample);
    assert.ok(lits.length >= 12);

    const hubHits = findHubCopyViolations(sample);
    assert.equal(hubHits.length, 2, `expected exactly 2 hub copy violations, got: ${JSON.stringify(hubHits)}`);
    assert.ok(hubHits.some((h) => h.value.includes('manage your hub settings')));
    assert.ok(hubHits.some((h) => h.value.includes('keep // this hub text')));

    const badgeHits = findTrustBadgeViolations(sample);
    const hitValues = badgeHits.map((h) => h.value);
    assert.ok(hitValues.includes('unverified app'), `missed nested template unverified: ${JSON.stringify(badgeHits)}`);
    assert.ok(hitValues.some((v) => v.includes('Verified\n')), `missed multiline Verified: ${JSON.stringify(badgeHits)}`);
    assert.ok(hitValues.includes('Trusted'), `missed Trusted: ${JSON.stringify(badgeHits)}`);
    assert.ok(hitValues.includes('Untrusted'), `missed Untrusted: ${JSON.stringify(badgeHits)}`);
    assert.ok(hitValues.includes('Not verified'), `missed Not verified: ${JSON.stringify(badgeHits)}`);
    assert.ok(hitValues.includes('Verified by community'), `missed Verified by community: ${JSON.stringify(badgeHits)}`);
    assert.ok(hitValues.includes('Trust level: high'), `missed Trust level: ${JSON.stringify(badgeHits)}`);

    // Must NOT flag legitimate verb "trust" or backup-verification copy
    assert.equal(
      hitValues.some((v) => v.includes('Only continue if you trust')),
      false,
      `false positive on redirect trust warning: ${JSON.stringify(badgeHits)}`,
    );
    assert.equal(
      hitValues.some((v) => v.includes('Backup verified') || v === ' verified'),
      false,
      `false positive on backup verification copy: ${JSON.stringify(badgeHits)}`,
    );
  });

  it('extractJsFunctionBody extracts balanced function bodies ignoring braces in strings, templates, regexes, and comments', () => {
    const src = `
      // function demo() { fake }
      const fake = "function demo() { }";
      async function demo(arg = { x: 1 }) {
        const s = "} { }}";
        const r = /\\{\\}/g;
        const t = \`a } \${({ k: "}" }).k} {\`;
        /* }}}} */
        return [s, r, t, arg];
      }
      function afterDemo() { return 42; }
    `;
    const body = extractJsFunctionBody(src, 'demo');
    assert.ok(body, 'expected demo body to be extracted');
    assert.ok(body.includes('return [s, r, t, arg];'), `unexpected body: ${body}`);
    assert.equal(body.includes('afterDemo'), false, `body spilled into afterDemo: ${body}`);
    assert.equal(extractJsFunctionBody(src, 'nonExistentFn'), null);
  });

  it('listJsonFilesRecursive walks nested folders and returns sorted JSON file paths', () => {
    const root = makeTempDir('homestead-jsonwalk-');
    try {
      fs.mkdirSync(path.join(root, 'apps/sub'), { recursive: true });
      fs.writeFileSync(path.join(root, 'index.json'), '{}');
      fs.writeFileSync(path.join(root, 'README.md'), 'hi');
      fs.writeFileSync(path.join(root, 'apps/a.json'), '{}');
      fs.writeFileSync(path.join(root, 'apps/sub/b.json'), '{}');

      const found = listJsonFilesRecursive(root).map((p) => path.relative(root, p));
      assert.deepEqual(found, ['apps/a.json', 'apps/sub/b.json', 'index.json']);
    } finally {
      cleanupDir(root);
    }
  });

  it('startHub rejects cleanly without hanging or leaking tmpDir when binary is missing', async () => {
    const before = new Set(fs.readdirSync(os.tmpdir()).filter((n) => n.startsWith('homestead-hub-')));
    const t0 = Date.now();
    await assert.rejects(
      () =>
        startHub({
          bin: '/nonexistent/definitely-missing-homestead-hub',
          timeoutMs: 5000,
        }),
      /Failed to spawn homestead-hub|ENOENT/i,
    );
    const elapsed = Date.now() - t0;
    assert.ok(elapsed < 2000, `expected fast ENOENT rejection (<2000ms), took ${elapsed}ms`);

    const after = fs.readdirSync(os.tmpdir()).filter((n) => n.startsWith('homestead-hub-') && !before.has(n));
    assert.deepEqual(after, [], `leaked tmpDir(s) on ENOENT: ${JSON.stringify(after)}`);
  });

  it('startHub fails fast on immediate child crash without waiting timeoutMs and cleans up tmpDir', async () => {
    const before = new Set(fs.readdirSync(os.tmpdir()).filter((n) => n.startsWith('homestead-hub-')));
    const t0 = Date.now();
    await assert.rejects(
      () =>
        startHub({
          bin: process.execPath,
          args: ['-e', 'process.stderr.write("crash-marker"); process.exit(2);'],
          timeoutMs: 5000,
        }),
      /exited prematurely.*code=2[\s\S]*crash-marker/i,
    );
    const elapsed = Date.now() - t0;
    assert.ok(elapsed < 2000, `expected fast crash rejection (<2000ms), took ${elapsed}ms`);

    const after = fs.readdirSync(os.tmpdir()).filter((n) => n.startsWith('homestead-hub-') && !before.has(n));
    assert.deepEqual(after, [], `leaked tmpDir(s) on immediate crash: ${JSON.stringify(after)}`);
  });

  it('startJsonHttpServer close() terminates immediately even with an active HTTP/1.1 keep-alive connection', async () => {
    const port = await getFreePort();
    const mock = await startMockOllamaServer({ port });
    const agent = new http.Agent({ keepAlive: true, keepAliveMsecs: 60000 });
    try {
      const status = await new Promise((resolve, reject) => {
        const req = http.request(
          { hostname: '127.0.0.1', port, path: '/api/tags', method: 'GET', agent },
          (res) => {
            res.resume();
            res.on('end', () => resolve(res.statusCode));
          },
        );
        req.on('error', reject);
        req.end();
      });
      assert.equal(status, 200);
      assert.ok(Object.keys(agent.freeSockets).length > 0, 'expected an idle keep-alive socket');

      const t0 = Date.now();
      await mock.close();
      const elapsed = Date.now() - t0;
      assert.ok(elapsed < 1000, `close() stalled on keep-alive connection (${elapsed}ms)`);
    } finally {
      agent.destroy();
    }
  });

  it('oauthFlow sends collection_resolutions on /v1/oauth-requests/:approve when approverToken === adminToken and on /v1/app-approvals/:approve when member approves', async () => {
    const port = await getFreePort();
    const stubScript = `
      const http = require('node:http');
      const port = Number(process.argv[1]);
      const log = [];
      let seq = 0;
      const srv = http.createServer((req, res) => {
        const chunks = [];
        req.on('data', (c) => chunks.push(c));
        req.on('end', () => {
          const raw = Buffer.concat(chunks).toString('utf8');
          let json = null;
          try { json = JSON.parse(raw); } catch {}
          const urlPath = req.url.split('?')[0];
          log.push({ method: req.method, path: urlPath, auth: req.headers.authorization || '', body: json });
          if (urlPath === '/v1/homestead') {
            res.writeHead(200, { 'Content-Type': 'application/json' });
            res.end(JSON.stringify({ setup_complete: true }));
            return;
          }
          if (urlPath === '/__log') {
            res.writeHead(200, { 'Content-Type': 'application/json' });
            res.end(JSON.stringify({ log }));
            return;
          }
          if (urlPath === '/oauth/register') {
            seq += 1;
            res.writeHead(201, { 'Content-Type': 'application/json' });
            res.end(JSON.stringify({ client_id: 'cid_' + seq }));
            return;
          }
          if (urlPath === '/oauth/authorize') {
            res.writeHead(302, { Location: 'http://localhost:' + port + '/#/authorize/req_' + seq });
            res.end();
            return;
          }
          if (urlPath.startsWith('/v1/oauth-requests/') && urlPath.endsWith(':approve')) {
            res.writeHead(200, { 'Content-Type': 'application/json' });
            res.end(JSON.stringify({ redirect_uri: 'http://127.0.0.1:43123/callback?code=hsc_' + seq }));
            return;
          }
          if (urlPath.startsWith('/v1/oauth-requests/')) {
            res.writeHead(200, { 'Content-Type': 'application/json' });
            res.end(JSON.stringify({ id: 'req_' + seq, overlap_suggestions: [] }));
            return;
          }
          if (urlPath === '/oauth/token') {
            res.writeHead(200, { 'Content-Type': 'application/json' });
            res.end(JSON.stringify({ access_token: 'hso_' + seq, refresh_token: 'hsr_' + seq }));
            return;
          }
          if (urlPath === '/v1/app-approvals') {
            res.writeHead(200, { 'Content-Type': 'application/json' });
            res.end(JSON.stringify({ results: [{ app_key: 'ak_' + seq, client_id: 'cid_' + seq, state: 'pending' }] }));
            return;
          }
          if (urlPath.startsWith('/v1/app-approvals/') && urlPath.endsWith(':approve')) {
            res.writeHead(200, { 'Content-Type': 'application/json' });
            res.end(JSON.stringify({ state: 'approved' }));
            return;
          }
          if (urlPath === '/v1/sessions/current') {
            res.writeHead(200, { 'Content-Type': 'application/json' });
            res.end(JSON.stringify({ principal: 'apps/ak_' + seq }));
            return;
          }
          res.writeHead(404, { 'Content-Type': 'application/json' });
          res.end('{}');
        });
      });
      srv.listen(port, '127.0.0.1');
    `;

    const stubHub = await startHub({
      port,
      bin: process.execPath,
      args: ['-e', stubScript, String(port)],
      timeoutMs: 5000,
    });
    try {
      // Case A: approverToken === adminToken -> collection_resolutions sent on oauth-requests/:approve, no /v1/app-approvals call
      await stubHub.oauthFlow({
        clientName: 'SameAdmin',
        approverToken: 'adm',
        adminToken: 'adm',
        collectionResolutions: {
          tasks: collectionResolutions.bindExisting({ target_collection: 'tasks', field_map: {} }),
        },
      });
      const logA = (await stubHub.json('/__log')).data.log;
      const reqApproveA = logA.find((e) => e.path === '/v1/oauth-requests/req_1:approve');
      assert.equal(reqApproveA?.body?.collection_resolutions?.tasks?.mode, 'bind_existing');
      assert.equal(
        logA.some((e) => e.path.startsWith('/v1/app-approvals')),
        false,
        'should not call /v1/app-approvals when approverToken === adminToken',
      );

      // Case B: approverToken !== adminToken -> collection_resolutions sent on /v1/app-approvals/:approve
      await stubHub.oauthFlow({
        clientName: 'MemberThenAdmin',
        approverToken: 'mem',
        adminToken: 'adm',
        collectionResolutions: {
          tasks: collectionResolutions.bindExisting({ target_collection: 'tasks', field_map: {} }),
        },
      });
      const logB = (await stubHub.json('/__log')).data.log;
      const reqApproveB = logB.find((e) => e.path === '/v1/oauth-requests/req_2:approve');
      assert.equal(reqApproveB?.body?.collection_resolutions, undefined);
      const appApproveB = logB.find((e) => e.path === '/v1/app-approvals/ak_2:approve');
      assert.equal(appApproveB?.body?.collection_resolutions?.tasks?.mode, 'bind_existing');
    } finally {
      await stubHub.stop();
    }
  });

  it('parseMdnsPacket rejects PTR and SRV RDATA boundary spills into adjacent resource records', () => {
    const aRr = Buffer.concat([
      Buffer.from([0x00]), // root owner name (starts with 0x00)
      (() => {
        const m = Buffer.alloc(10);
        m.writeUInt16BE(DNS_TYPE.A, 0);
        m.writeUInt16BE(1, 2);
        m.writeUInt32BE(120, 4);
        m.writeUInt16BE(4, 8);
        return m;
      })(),
      Buffer.from([192, 168, 1, 42]),
    ]);

    const makeTwoAnswerPkt = (rr1Type, rr1Rdata) => {
      const hdr = Buffer.alloc(12, 0);
      hdr.writeUInt16BE(0x8400, 2);
      hdr.writeUInt16BE(2, 6); // ANCOUNT = 2
      const owner = encodeDnsName('_homestead._tcp.local');
      const meta = Buffer.alloc(10);
      meta.writeUInt16BE(rr1Type, 0);
      meta.writeUInt16BE(1, 2);
      meta.writeUInt32BE(120, 4);
      meta.writeUInt16BE(rr1Rdata.length, 8);
      return Buffer.concat([hdr, owner, meta, rr1Rdata, aRr]);
    };

    // 1. PTR with rdlength = 0 followed by valid A RR
    assert.throws(
      () => parseMdnsPacket(makeTwoAnswerPkt(DNS_TYPE.PTR, Buffer.alloc(0))),
      /Truncated PTR RDATA/,
    );

    // 2. PTR with rdlength = 1 ([0xc0]) spilling into adjacent RR's leading 0x00 byte
    assert.throws(
      () => parseMdnsPacket(makeTwoAnswerPkt(DNS_TYPE.PTR, Buffer.from([0xc0]))),
      /PTR RDATA name exceeds RDLENGTH/,
    );

    // 3. SRV with rdlength = 7 (6-byte header + truncated 0xc0 pointer byte) spilling into adjacent RR
    const badSrvRdata = Buffer.from([0, 0, 0, 0, 0x22, 0x53, 0xc0]);
    assert.throws(
      () => parseMdnsPacket(makeTwoAnswerPkt(DNS_TYPE.SRV, badSrvRdata)),
      /SRV RDATA target exceeds RDLENGTH/,
    );
  });

  it('buildTarGz splits multi-slash >100-byte paths right-to-left when lastIndexOf("/") exceeds 155-byte prefix', () => {
    const p = `${'a'.repeat(90)}/${'b'.repeat(68)}/c.txt`;
    assert.equal(Buffer.byteLength(p, 'utf8'), 165);
    assert.ok(p.lastIndexOf('/') > 155);

    const tar = zlib.gunzipSync(buildTarGz({ [p]: 'payload' }));
    const hdr = tar.subarray(0, 512);
    const namePart = hdr.subarray(0, 100).toString('utf8').replace(/\0.*$/, '');
    const prefixPart = hdr.subarray(345, 500).toString('utf8').replace(/\0.*$/, '');
    const storedChk = parseInt(hdr.subarray(148, 156).toString('ascii').replace(/\0.*$/, '').trim(), 8);
    let computedChk = 0;
    for (let i = 0; i < 512; i += 1) computedChk += i >= 148 && i < 156 ? 0x20 : hdr[i];

    assert.equal(prefixPart, 'a'.repeat(90));
    assert.equal(namePart, `${'b'.repeat(68)}/c.txt`);
    assert.equal(`${prefixPart}/${namePart}`, p);
    assert.equal(storedChk, computedChk);

    // Unsplittable paths still throw
    assert.throws(() => buildTarGz({ ['a'.repeat(101)]: 'x' }), /POSIX ustar limits/);
    assert.throws(() => buildTarGz({ [`${'a'.repeat(160)}/${'b'.repeat(101)}`]: 'x' }), /POSIX ustar limits/);
  });

  // -------------------------------------------------------------------------
  // Tasks 15 & 16 AI Harness Self-Tests (10 binary-free tests)
  // -------------------------------------------------------------------------

  it('startMockOpenAiServer serves /api/tags, /v1/models, and non-streaming /v1/chat/completions with request recording', async () => {
    const mock = await startMockOpenAiServer({
      models: ['llama3.2:latest', 'llava:latest'],
      defaultReply: {
        content: 'hello local',
        usage: { prompt_tokens: 7, completion_tokens: 3, total_tokens: 10 },
      },
    });
    try {
      const tags = await rawHttpRequest({ port: mock.port, method: 'GET', path: '/api/tags' });
      assert.equal(tags.status, 200);
      assert.deepEqual(
        tags.json.models.map((m) => m.name),
        ['llama3.2:latest', 'llava:latest'],
      );

      const models = await rawHttpRequest({ port: mock.port, method: 'GET', path: '/v1/models' });
      assert.equal(models.status, 200);
      assert.deepEqual(
        models.json.data.map((m) => m.id),
        ['llama3.2:latest', 'llava:latest'],
      );

      const chat = await rawHttpRequest({
        port: mock.port,
        method: 'POST',
        path: '/v1/chat/completions',
        headers: {
          'Content-Type': 'application/json',
          Authorization: 'Bearer sk-local-test',
        },
        body: JSON.stringify({
          model: 'llama3.2:latest',
          messages: [{ role: 'user', content: 'Hi' }],
        }),
      });
      assert.equal(chat.status, 200);
      assert.equal(chat.json.choices[0].message.role, 'assistant');
      assert.equal(chat.json.choices[0].message.content, 'hello local');
      assert.deepEqual(chat.json.usage, {
        prompt_tokens: 7,
        completion_tokens: 3,
        total_tokens: 10,
      });

      const postReq = mock.requests.find((r) => r.pathname === '/v1/chat/completions');
      assert.ok(postReq);
      assert.equal(postReq.headers.authorization, 'Bearer sk-local-test');
      assert.equal(postReq.json.model, 'llama3.2:latest');
      assert.equal(typeof postReq.timestamp, 'number');
      assert.equal(mock.disconnectedCount, 0);
    } finally {
      await mock.close();
    }
  });

  it('startMockOpenAiServer supports scripted malformed-JSON retry queue, HTTP error statuses, and defaultReply fallback', async () => {
    const mock = await startMockOpenAiServer({
      replies: [
        { content: 'not { valid json' },
        { json: { aisle: 'Produce', confidence: 0.95 } },
        { status: 500, error: 'boom' },
      ],
      defaultReply: { content: 'fallback ok' },
    });
    try {
      const send = () =>
        rawHttpRequest({
          port: mock.port,
          method: 'POST',
          path: '/chat/completions',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ model: 'llama3.2:latest', messages: [{ role: 'user', content: 'x' }] }),
        });

      const r1 = await send();
      assert.equal(r1.status, 200);
      assert.equal(r1.json.choices[0].message.content, 'not { valid json');

      const r2 = await send();
      assert.equal(r2.status, 200);
      assert.deepEqual(JSON.parse(r2.json.choices[0].message.content), {
        aisle: 'Produce',
        confidence: 0.95,
      });

      const r3 = await send();
      assert.equal(r3.status, 500);
      assert.equal(r3.json.error.message, 'boom');

      const r4 = await send();
      assert.equal(r4.status, 200);
      assert.equal(r4.json.choices[0].message.content, 'fallback ok');
    } finally {
      await mock.close();
    }
  });

  it('startMockOpenAiServer streams OpenAI SSE chunks with chunkDelayMs, usage stop chunk, and [DONE]', async () => {
    const mock = await startMockOpenAiServer({
      replies: [
        {
          chunks: ['Hello ', 'world!'],
          chunkDelayMs: 20,
          usage: { prompt_tokens: 5, completion_tokens: 2, total_tokens: 7 },
        },
      ],
    });
    try {
      const t0 = Date.now();
      const stream = await readSseStream({
        port: mock.port,
        method: 'POST',
        path: '/v1/chat/completions',
        body: { model: 'llama3.2:latest', stream: true, messages: [{ role: 'user', content: 'hi' }] },
      });
      const elapsed = Date.now() - t0;

      assert.equal(stream.status, 200);
      assert.equal(stream.aborted, false);
      assert.ok(elapsed >= 15, `expected chunkDelayMs >= 15ms, got ${elapsed}ms`);

      const contentPieces = stream.events
        .filter((e) => e.json?.choices?.[0]?.delta?.content)
        .map((e) => e.json.choices[0].delta.content);
      assert.deepEqual(contentPieces, ['Hello ', 'world!']);

      const stopEv = stream.events.find((e) => e.json?.choices?.[0]?.finish_reason === 'stop');
      assert.ok(stopEv);
      assert.deepEqual(stopEv.json.usage, {
        prompt_tokens: 5,
        completion_tokens: 2,
        total_tokens: 7,
      });
      assert.equal(stream.events[stream.events.length - 1].data, '[DONE]');
      assert.equal(mock.disconnectedCount, 0);
    } finally {
      await mock.close();
    }
  });

  it('startMockOpenAiServer distinguishes normal completion (disconnectedCount === 0) from aborted holdOpen stream (disconnectedCount === 1)', async () => {
    const mock = await startMockOpenAiServer({
      replies: [
        { content: 'completed cleanly', delayMs: 10 },
        { chunks: ['first'], holdOpen: true },
      ],
    });
    try {
      // 1. Normal POST completion must NEVER increment disconnectedCount (Node v22 req.on('close') guard)
      const okRes = await rawHttpRequest({
        port: mock.port,
        method: 'POST',
        path: '/v1/chat/completions',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ model: 'llama3.2:latest', messages: [{ role: 'user', content: 'ok' }] }),
      });
      assert.equal(okRes.status, 200);
      await new Promise((r) => setTimeout(r, 25));
      assert.equal(mock.disconnectedCount, 0);
      assert.equal(mock.abortedRequests.length, 0);

      // 2. Client aborts mid-stream on holdOpen reply
      const ac = new AbortController();
      const streamRes = await readSseStream({
        port: mock.port,
        method: 'POST',
        path: '/v1/chat/completions',
        body: { model: 'llama3.2:latest', stream: true, messages: [{ role: 'user', content: 'abort me' }] },
        signal: ac.signal,
        onEvent() {
          ac.abort();
        },
      });
      assert.equal(streamRes.aborted, true);
      assert.equal(streamRes.events.length, 1);

      const disc = await mock.waitForDisconnect({ count: 1, timeoutMs: 2000 });
      assert.equal(disc, 1);
      assert.equal(mock.disconnectedCount, 1);
      assert.equal(mock.abortedRequests.length, 1);
      assert.equal(mock.requests[1].disconnected, true);

      const tClose = Date.now();
      await mock.close();
      assert.ok(Date.now() - tClose < 500, 'close() should resolve immediately after abort');
    } finally {
      await mock.close();
    }
  });

  it('startMockAnthropicServer captures x-api-key & anthropic-version, enforces expectedApiKey, and serves retry queue', async () => {
    const mock = await startMockAnthropicServer({
      expectedApiKey: 'sk-ant-test',
      replies: [{ text: '{bad' }, { json: { merchant: 'Trader Joes', total: 42.5 } }],
    });
    try {
      const badAuth = await rawHttpRequest({
        port: mock.port,
        method: 'POST',
        path: '/v1/messages',
        headers: {
          'Content-Type': 'application/json',
          'x-api-key': 'wrong-key',
          'anthropic-version': '2023-06-01',
        },
        body: JSON.stringify({ model: 'claude-3-5-haiku', max_tokens: 64, messages: [] }),
      });
      assert.equal(badAuth.status, 401);
      assert.equal(badAuth.json.type, 'error');

      const sendOk = () =>
        rawHttpRequest({
          port: mock.port,
          method: 'POST',
          path: '/v1/messages',
          headers: {
            'Content-Type': 'application/json',
            'x-api-key': 'sk-ant-test',
            'anthropic-version': '2023-06-01',
          },
          body: JSON.stringify({
            model: 'claude-3-5-haiku',
            max_tokens: 128,
            system: 'Return JSON',
            messages: [{ role: 'user', content: 'Extract receipt' }],
          }),
        });

      const r1 = await sendOk();
      assert.equal(r1.status, 200);
      assert.equal(r1.json.type, 'message');
      assert.equal(r1.json.content[0].text, '{bad');
      assert.equal(r1.json.usage.input_tokens, 14);

      const r2 = await sendOk();
      assert.equal(r2.status, 200);
      assert.deepEqual(JSON.parse(r2.json.content[0].text), {
        merchant: 'Trader Joes',
        total: 42.5,
      });

      const recorded = mock.requests[2];
      assert.equal(recorded.headers['x-api-key'], 'sk-ant-test');
      assert.equal(recorded.headers['anthropic-version'], '2023-06-01');
      assert.equal(recorded.json.system, 'Return JSON');
      assert.equal(mock.disconnectedCount, 0);
    } finally {
      await mock.close();
    }
  });

  it('startMockAnthropicServer streams canonical Anthropic SSE events and tracks mid-stream disconnects', async () => {
    const mock = await startMockAnthropicServer({
      replies: [
        { chunks: ['Cloud ', 'reply!'], usage: { input_tokens: 11, output_tokens: 6 } },
        { chunks: ['part1'], holdOpen: true },
      ],
    });
    try {
      const completed = await readSseStream({
        port: mock.port,
        method: 'POST',
        path: '/v1/messages',
        headers: { 'x-api-key': 'sk-ant-sse', 'anthropic-version': '2023-06-01' },
        body: { model: 'claude-sonnet-4-5', stream: true, max_tokens: 64, messages: [] },
      });
      assert.equal(completed.status, 200);
      assert.equal(completed.aborted, false);
      assert.deepEqual(
        completed.events.map((e) => e.event),
        [
          'message_start',
          'content_block_start',
          'content_block_delta',
          'content_block_delta',
          'content_block_stop',
          'message_delta',
          'message_stop',
        ],
      );
      const joined = completed.events
        .filter((e) => e.event === 'content_block_delta')
        .map((e) => e.json.delta.text)
        .join('');
      assert.equal(joined, 'Cloud reply!');
      assert.equal(mock.disconnectedCount, 0);

      // Mid-stream cancel on holdOpen
      const ac = new AbortController();
      const aborted = await readSseStream({
        port: mock.port,
        method: 'POST',
        path: '/v1/messages',
        headers: { 'x-api-key': 'sk-ant-sse', 'anthropic-version': '2023-06-01' },
        body: { model: 'claude-sonnet-4-5', stream: true, max_tokens: 64, messages: [] },
        signal: ac.signal,
        onEvent(ev) {
          if (ev.event === 'content_block_delta') ac.abort();
        },
      });
      assert.equal(aborted.aborted, true);
      await mock.waitForDisconnect({ count: 1, timeoutMs: 2000 });
      assert.equal(mock.disconnectedCount, 1);
    } finally {
      await mock.close();
    }
  });

  it('createSseParser & parseSseEvents handle chunk-split UTF-8, split \\r\\n boundaries, comments, and multi-line data', () => {
    const chunks = [
      ': keep-alive comment\r\n',
      'ev',
      'ent: del',
      'ta\r',
      '\nid: 42\r\nda',
      'ta: {"te',
      'xt":"caf',
      Buffer.from([0xc3]),
      Buffer.from([0xa9]),
      '!"}\r\n\r',
      '\n',
      'event: note\ndata: line1\ndata: line2\n\n',
    ];
    const events = parseSseEvents(chunks);
    assert.equal(events.length, 2);
    assert.equal(events[0].event, 'delta');
    assert.equal(events[0].id, '42');
    assert.deepEqual(events[0].json, { text: 'café!' });
    assert.equal(events[1].event, 'note');
    assert.equal(events[1].data, 'line1\nline2');
    assert.equal(events[1].json, null);

    // Direct streaming parser check
    const seen = [];
    const parser = createSseParser((ev) => seen.push(ev));
    parser.feed('event: done\rdata: {"ok":true}\r\r');
    parser.end();
    assert.equal(seen.length, 1);
    assert.equal(seen[0].event, 'done');
    assert.deepEqual(seen[0].json, { ok: true });
  });

  it('readSseStream buffers non-SSE JSON error responses (429) and supports AbortSignal cancel with throwOnAbort false/true', async () => {
    const timers = new Set();
    const server = http.createServer((req, res) => {
      if (req.url === '/err') {
        res.writeHead(429, { 'Content-Type': 'application/json' });
        res.end(JSON.stringify({ code: 'quota_exceeded', status: 429, detail: 'daily limit' }));
        return;
      }
      if (req.url === '/sse-ok') {
        res.writeHead(200, { 'Content-Type': 'text/event-stream' });
        res.write('event: delta\ndata: {"text":"A"}\n\n');
        res.write('event: delta\ndata: {"text":"B"}\n\n');
        res.write('event: done\ndata: {"text":"AB","tier":"fast","provider_kind":"local"}\n\n');
        res.end();
        return;
      }
      if (req.url === '/sse-slow') {
        res.writeHead(200, { 'Content-Type': 'text/event-stream' });
        res.flushHeaders?.();
        res.write('event: delta\ndata: {"text":"chunk1"}\n\n');
        const t = setInterval(() => {
          if (res.writableEnded || res.destroyed) {
            clearInterval(t);
            timers.delete(t);
            return;
          }
          res.write('event: delta\ndata: {"text":"more"}\n\n');
        }, 50);
        timers.add(t);
        res.on('close', () => {
          clearInterval(t);
          timers.delete(t);
        });
        return;
      }
      res.writeHead(404);
      res.end();
    });

    await new Promise((r) => server.listen(0, '127.0.0.1', r));
    const { port } = server.address();
    try {
      // Non-SSE 429 JSON error
      const errRes = await readSseStream({ port, method: 'POST', path: '/err', body: {} });
      assert.equal(errRes.status, 429);
      assert.equal(errRes.aborted, false);
      assert.deepEqual(errRes.events, []);
      assert.equal(errRes.json.code, 'quota_exceeded');

      // Full SSE delta + done aggregation
      const okRes = await readSseStream({ port, method: 'POST', path: '/sse-ok', body: {} });
      assert.equal(okRes.status, 200);
      assert.equal(okRes.deltas.map((d) => d.text).join(''), 'AB');
      assert.equal(okRes.done.provider_kind, 'local');

      // Mid-stream abort with throwOnAbort: false
      const ac1 = new AbortController();
      const abortSoft = await readSseStream({
        port,
        method: 'POST',
        path: '/sse-slow',
        body: {},
        signal: ac1.signal,
        onEvent(ev) {
          if (ev.event === 'delta') ac1.abort();
        },
      });
      assert.equal(abortSoft.aborted, true);
      assert.equal(abortSoft.deltas.length, 1);
      assert.equal(abortSoft.deltas[0].text, 'chunk1');

      // Mid-stream abort with throwOnAbort: true
      const ac2 = new AbortController();
      await assert.rejects(
        () =>
          readSseStream({
            port,
            method: 'POST',
            path: '/sse-slow',
            body: {},
            signal: ac2.signal,
            throwOnAbort: true,
            onEvent(ev) {
              if (ev.event === 'delta') ac2.abort();
            },
          }),
        (err) => err.name === 'AbortError',
      );
    } finally {
      for (const t of timers) clearInterval(t);
      server.closeAllConnections?.();
      await new Promise((r) => server.close(r));
    }
  });

  it('setSqliteSetting & readSqliteRows round-trip settings and strip null-prototype rows for assert.deepEqual', () => {
    const tmp = makeTempDir('homestead-sqlite-test-');
    try {
      const dbPath = path.join(tmp, 'test.db');
      const db = new DatabaseSync(dbPath);
      try {
        db.exec(`
          CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
          CREATE TABLE ai_access_log (id INTEGER PRIMARY KEY, actor TEXT, outcome TEXT);
        `);
        db.prepare('INSERT INTO ai_access_log (actor, outcome) VALUES (?, ?)').run('apps/demo', 'ok');
      } finally {
        db.close();
      }

      setSqliteSetting(dbPath, 'plain_key', 'hello');
      setSqliteSetting(dbPath, 'json_key', { mode: 'local', limit: 10 });

      const settingRows = readSqliteRows(
        dbPath,
        'SELECT key, value FROM settings ORDER BY key ASC',
      );
      assert.equal(Object.getPrototypeOf(settingRows[0]), Object.prototype);
      assert.deepEqual(settingRows, [
        { key: 'json_key', value: JSON.stringify({ mode: 'local', limit: 10 }) },
        { key: 'plain_key', value: 'hello' },
      ]);

      const logRows = readSqliteRows(
        dbPath,
        'SELECT actor, outcome FROM ai_access_log WHERE actor = ?',
        ['apps/demo'],
      );
      assert.deepEqual(logRows, [{ actor: 'apps/demo', outcome: 'ok' }]);
    } finally {
      cleanupDir(tmp);
    }
  });

  it('binary fixtures (PNG/PDF/oversized), instant mock close() on delayed request, and buildSdkOptions streaming fetch + AbortSignal compat', async () => {
    // 1. Deterministic binary fixtures
    assert.deepEqual(
      [...TINY_PNG_BUFFER.subarray(0, 8)],
      [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a],
    );
    assert.equal(TINY_PNG_BUFFER.toString('base64'), TINY_PNG_BASE64);
    assert.ok(TINY_PDF_BUFFER.toString('utf8').startsWith('%PDF-1.4'));
    const oversized = makeOversizedPngBuffer(10 * 1024 * 1024 + 512);
    assert.equal(oversized.length, 10 * 1024 * 1024 + 512);
    assert.deepEqual([...oversized.subarray(0, 8)], [...TINY_PNG_BUFFER.subarray(0, 8)]);

    // 2. Instant close() with an active 30s delayed request (zero dangling timers)
    const slowMock = await startMockOpenAiServer({ delayMs: 30000 });
    const pendingReq = rawHttpRequest({
      port: slowMock.port,
      method: 'POST',
      path: '/v1/chat/completions',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ model: 'llama3.2:latest', messages: [] }),
    }).catch(() => null);
    await new Promise((r) => setTimeout(r, 30));
    const t0 = Date.now();
    await slowMock.close();
    const closeMs = Date.now() - t0;
    await pendingReq;
    assert.ok(closeMs < 1000, `close() with delayed request took ${closeMs}ms (expected <1000ms)`);

    // 3. buildSdkOptions fetch adapter supports ReadableStream SSE + AbortSignal
    const sseServer = http.createServer((req, res) => {
      if (req.url === '/v1/ai:generate') {
        res.writeHead(200, { 'Content-Type': 'text/event-stream' });
        res.write('event: delta\ndata: {"text":"sdk-"}\n\n');
        res.write('event: delta\ndata: {"text":"stream"}\n\n');
        res.write('event: done\ndata: {"text":"sdk-stream"}\n\n');
        res.end();
        return;
      }
      res.writeHead(404);
      res.end();
    });
    await new Promise((r) => sseServer.listen(0, '127.0.0.1', r));
    const { port } = sseServer.address();
    try {
      const sdkOpts = buildSdkOptions({ port, appId: 'ai-demo', token: 'hsp_test' });
      const res = await sdkOpts.fetch('/v1/ai:generate', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ stream: true, prompt: 'hi' }),
      });
      assert.equal(res.status, 200);
      const reader = res.body.getReader();
      const received = [];
      while (true) {
        const { value, done } = await reader.read();
        if (done) break;
        received.push(Buffer.from(value));
      }
      const events = parseSseEvents(received);
      assert.equal(
        events.filter((e) => e.event === 'delta').map((e) => e.json.text).join(''),
        'sdk-stream',
      );

      // AbortSignal propagation
      const ac = new AbortController();
      ac.abort();
      await assert.rejects(
        () => sdkOpts.fetch('/v1/ai:generate', { method: 'POST', signal: ac.signal }),
        (err) => err.name === 'AbortError',
      );
    } finally {
      sseServer.closeAllConnections?.();
      await new Promise((r) => sseServer.close(r));
    }
  });
});
