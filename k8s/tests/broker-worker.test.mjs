import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { once } from 'node:events';
import { access, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { request } from 'node:https';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { test } from 'node:test';
import { setTimeout as delay } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';

test('worker authenticates one isolated broker process at a time', { timeout: 10_000 }, async () => {
  const root = await mkdtemp(join(tmpdir(), 'stock-broker-test-'));
  const workerPath = new URL('../app/broker-worker.mjs', import.meta.url);
  const key = join(root, 'tls.key');
  const cert = join(root, 'tls.crt');
  const tokenPath = join(root, 'token');
  const token = 'a'.repeat(64);
  const entry = join(root, 'mcp.mjs');
  const data = join(root, 'sessions');
  const version = 'v'.repeat(43);
  let worker;
  try {
    execFileSync('openssl', ['req', '-x509', '-newkey', 'ec', '-pkeyopt',
      'ec_paramgen_curve:P-256', '-nodes', '-days', '1', '-subj', '/CN=localhost',
      '-addext', 'subjectAltName=IP:127.0.0.1', '-keyout', key, '-out', cert]);
    await writeFile(tokenPath, token);
    await writeFile(entry, `
      import { createInterface } from 'node:readline';
      import { access, writeFile } from 'node:fs/promises';
      import { setTimeout as delay } from 'node:timers/promises';
      for await (const line of createInterface({ input: process.stdin })) {
        const message = JSON.parse(line);
        if (!message.id) continue;
        let result = {};
        if (message.method === 'tools/call') {
          const { brokerId, forceRefresh } = message.params.arguments;
          const user = process.env.SAMSUNGPOP_USER_ID ?? null;
          if (user === 'cancelled') process.once('SIGTERM', () => {});
          await writeFile('started', '');
          if (user === 'first') {
            while (!await access('release').then(() => true, () => false)) await delay(10);
          }
          if (user === 'cancelled') await delay(60_000);
          result = { structuredContent: {
            brokerId, user, forceRefresh, directory: process.env.STOCK_MCP_DATA_DIR,
            inheritedSecret: process.env.OUTSIDE_SECRET ?? null,
          } };
        }
        console.log(JSON.stringify({ jsonrpc: '2.0', id: message.id, result }));
      }
    `);
    const ca = await readFile(cert);
    worker = spawn(process.execPath, [fileURLToPath(workerPath)], {
      env: {
        ...process.env, WORKER_PORT: '0', WORKER_DATA_DIR: data, WORKER_MCP_ENTRY: entry,
        WORKER_TLS_CERT_FILE: cert, WORKER_TLS_KEY_FILE: key, WORKER_TOKEN_FILE: tokenPath,
        OUTSIDE_SECRET: 'only-on-worker',
      },
      stdio: ['ignore', 'pipe', 'inherit'],
    });
    const lines = createInterface({ input: worker.stdout });
    const [startup] = await Promise.race([
      once(lines, 'line'),
      once(worker, 'exit').then(() => { throw new Error('Worker exited before startup'); }),
    ]);
    const port = Number(startup.match(/port (\d+)/)?.[1]);
    assert.ok(port > 0);

    const lookup = (body, authorization = token, signal) => new Promise((resolve, reject) => {
      const client = request({ host: '127.0.0.1', port, ca, method: 'POST', path: '/holdings',
        headers: { authorization: `Bearer ${authorization}`, 'content-type': 'application/json' },
        signal,
      }, async response => {
        try {
          const chunks = [];
          for await (const chunk of response) chunks.push(chunk);
          resolve({ status: response.statusCode, body: JSON.parse(Buffer.concat(chunks).toString()) });
        } catch (error) {
          reject(error);
        }
      });
      client.on('error', reject);
      client.end(JSON.stringify(body));
    });
    const credentials = (portfolioId, user) => ({
      portfolioId, brokerId: 'samsungpop', credentialVersion: version,
      environment: { SAMSUNGPOP_AUTH_MODE: 'credentials', SAMSUNGPOP_USER_ID: user, SAMSUNGPOP_USER_PASSWORD: `pw-${user}` },
    });
    const first = credentials('1', 'first');
    const second = credentials('2', 'second');
    const waitUntilStarted = async portfolioId => {
      const marker = join(data, portfolioId, 'samsungpop', version, 'started');
      for (let attempt = 0; ; attempt += 1) {
        if (await access(marker).then(() => true, () => false)) return;
        assert.ok(attempt < 100, 'broker process did not start');
        await delay(10);
      }
    };
    assert.equal((await lookup(first, 'b'.repeat(64))).status, 401);
    assert.equal((await lookup({ ...first, environment: { ...first.environment, NODE_OPTIONS: '--bad' } })).status, 400);
    const firstResult = lookup(first);
    await waitUntilStarted('1');
    assert.equal((await lookup(second)).status, 503);
    await writeFile(join(data, '1', 'samsungpop', version, 'release'), '');
    assert.deepEqual(await firstResult, { status: 200, body: {
      brokerId: 'samsungpop', user: 'first', forceRefresh: true,
      directory: join(data, '1', 'samsungpop', version), inheritedSecret: null,
    } });
    assert.deepEqual(await lookup(second), { status: 200, body: {
      brokerId: 'samsungpop', user: 'second', forceRefresh: true,
      directory: join(data, '2', 'samsungpop', version), inheritedSecret: null,
    } });
    assert.deepEqual(await lookup({
      ...first, credentialVersion: null, environment: { SAMSUNGPOP_AUTH_MODE: 'manual_session' },
    }), { status: 200, body: {
      brokerId: 'samsungpop', user: null, forceRefresh: false,
      directory: join(data, '1', 'samsungpop', 'manual'), inheritedSecret: null,
    } });

    const cancellation = new AbortController();
    const cancelled = assert.rejects(lookup(credentials('3', 'cancelled'), token, cancellation.signal), { name: 'AbortError' });
    await waitUntilStarted('3');
    cancellation.abort();
    await cancelled;
    for (let attempt = 0; ; attempt += 1) {
      const result = await lookup(second);
      if (result.status === 200) break;
      assert.equal(result.status, 503);
      assert.ok(attempt < 50, 'worker did not release the cancelled lookup');
      await delay(100);
    }
  } finally {
    if (worker && worker.exitCode === null && worker.signalCode === null) {
      const exited = once(worker, 'exit');
      worker.kill();
      await exited;
    }
    await rm(root, { force: true, recursive: true });
  }
});
