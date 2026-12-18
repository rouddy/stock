import { createCipheriv, createHash, generateKeyPairSync, publicEncrypt, randomBytes } from 'node:crypto';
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
  const { privateKey, publicKey } = generateKeyPairSync('rsa', { modulusLength: 3072 });
  const der = publicKey.export({ type: 'spki', format: 'der' });
  const id = createHash('sha256').update(der).digest('base64');
  const privateFile = join(root, 'private.pem');
  const publicFile = join(root, 'public.der');
  const versions = new Map();
  const accountNumber = 'secret-account-number';
  let diagnostics = '';
  let worker;
  try {
    execFileSync('openssl', ['req', '-x509', '-newkey', 'ec', '-pkeyopt',
      'ec_paramgen_curve:P-256', '-nodes', '-days', '1', '-subj', '/CN=localhost',
      '-addext', 'subjectAltName=IP:127.0.0.1', '-keyout', key, '-out', cert]);
    await writeFile(privateFile, privateKey.export({ type: 'pkcs8', format: 'pem' }));
    await writeFile(publicFile, der);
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
          const prefix = brokerId.toUpperCase();
          const user = process.env[prefix + '_USER_ID'] ?? null;
          if (user && process.env[prefix + '_USER_PASSWORD'] !== 'pw-' + user) process.exit(1);
          if (user === 'account-rejected' || user === 'login-rejected' || user === 'unknown-error') {
            const reason = user === 'account-rejected' ? '삼성증권 계좌인증 실패'
              : user === 'login-rejected' ? '미래에셋증권 자동 로그인에 실패했습니다' : 'unexpected error';
            const text = reason + ': ' + process.env[prefix + '_USER_PASSWORD'] + ' ${accountNumber}';
            console.error(text);
            console.log(JSON.stringify({ jsonrpc: '2.0', id: message.id, result: {
              isError: true, content: [{ type: 'text', text }],
            } }));
            continue;
          }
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
        WORKER_PRIVATE_KEY_FILE: privateFile, STOCK_PUBLIC_KEY_FILE: publicFile,
        OUTSIDE_SECRET: 'only-on-worker',
      },
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    worker.stderr.setEncoding('utf8').on('data', chunk => { diagnostics += chunk; });
    const lines = createInterface({ input: worker.stdout });
    const [startup] = await Promise.race([
      once(lines, 'line'),
      once(worker, 'exit').then(() => { throw new Error('Worker exited before startup'); }),
    ]);
    const port = Number(startup.match(/port (\d+)/)?.[1]);
    assert.ok(port > 0);

    const lookup = (body, authorization = token, signal) => new Promise((resolve, reject) => {
      const client = request({ host: '127.0.0.1', port, ca, method: 'POST', path: '/integration',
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
    const credentials = (portfolioId, user, provider = 'samsungpop') => {
      const dek = randomBytes(32);
      const nonce = randomBytes(12);
      const cipher = createCipheriv('aes-256-gcm', dek, nonce);
      cipher.setAAD(Buffer.from(`stock:v1:${id}:${portfolioId}:${provider}:user_password`));
      const data = Buffer.concat([cipher.update('pw-' + user), cipher.final(), cipher.getAuthTag()]);
      const wrapped = publicEncrypt({ key: publicKey, oaepHash: 'sha256' }, dek);
      const password = ['v1', id, ...[wrapped, nonce, data].map(v => v.toString('base64'))].join('.');
      const fields = { user_id: user, user_password: password };
      versions.set(portfolioId, createHash('sha256').update(JSON.stringify([portfolioId, provider, fields])).digest('base64url'));
      return { portfolioId, provider, operation: 'holdings', fields };
    };
    const first = credentials('1', 'first');
    const second = credentials('2', 'second');
    const waitUntilStarted = async portfolioId => {
      const marker = join(data, portfolioId, 'samsungpop', versions.get(portfolioId), 'started');
      for (let attempt = 0; ; attempt += 1) {
        if (await access(marker).then(() => true, () => false)) return;
        assert.ok(attempt < 100, 'broker process did not start');
        await delay(10);
      }
    };
    assert.equal((await lookup(first, 'b'.repeat(64))).status, 401);
    assert.equal((await lookup({ ...first, fields: { ...first.fields, NODE_OPTIONS: '--bad' } })).status, 400);
    for (const invalid of [
      { ...first, portfolioId: '2' }, { ...first, provider: 'nhsec' },
      { ...first, fields: { ...first.fields, account_password: first.fields.user_password } },
      { ...first, fields: { ...first.fields, user_password: 'plaintext' } },
      { ...first, fields: { ...first.fields, user_password: first.fields.user_password.slice(0, -5) + 'AAAAA' } },
    ]) assert.equal((await lookup(invalid)).status, 400);
    const firstResult = lookup(first);
    await waitUntilStarted('1');
    assert.equal((await lookup(second)).status, 503);
    await writeFile(join(data, '1', 'samsungpop', versions.get('1'), 'release'), '');
    assert.deepEqual(await firstResult, { status: 200, body: {
      brokerId: 'samsungpop', user: 'first', forceRefresh: true,
      directory: join(data, '1', 'samsungpop', versions.get('1')), inheritedSecret: null,
    } });
    assert.deepEqual(await lookup(second), { status: 200, body: {
      brokerId: 'samsungpop', user: 'second', forceRefresh: true,
      directory: join(data, '2', 'samsungpop', versions.get('2')), inheritedSecret: null,
    } });
    assert.deepEqual(await lookup({
      ...first, fields: {},
    }), { status: 200, body: {
      brokerId: 'samsungpop', user: null, forceRefresh: false,
      directory: join(data, '1', 'samsungpop', 'manual'), inheritedSecret: null,
    } });

    for (const [provider, user, stage, errorType] of [
      ['samsungpop', 'account-rejected', 'account_verification', 'account_verification_failed'],
      ['miraeasset', 'login-rejected', 'login', 'login_failed'],
      ['samsungpop', 'unknown-error', 'broker_lookup', 'unclassified_tool_error'],
    ]) {
      assert.deepEqual(await lookup(credentials('4', user, provider)), {
        status: 502, body: { error: 'broker lookup failed' },
      });
      const expected = '[broker-worker] ' + JSON.stringify({
        operation: 'holdings', provider, mode: 'credentials', stage, error_type: errorType,
      });
      for (let attempt = 0; !diagnostics.includes(expected); attempt += 1) {
        assert.ok(attempt < 100, 'missing failure diagnostic');
        await delay(10);
      }
      assert.ok(!diagnostics.includes('pw-' + user));
    }
    assert.ok(!diagnostics.includes(accountNumber));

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
