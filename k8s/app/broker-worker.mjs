import { integrationRequest, loadKey } from './envelope.mjs';
import { spawn } from 'node:child_process';
import { timingSafeEqual } from 'node:crypto';
import { readFileSync, watchFile } from 'node:fs';
import { mkdir, readFile } from 'node:fs/promises';
import { createServer } from 'node:https';
import { join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';

const keys = loadKey(process.env.WORKER_PRIVATE_KEY_FILE, process.env.STOCK_PUBLIC_KEY_FILE);
const providers = new Set(['samsungpop', 'shinhansec', 'miraeasset', 'nhsec', 'korsec', 'kiwoom']);
const apiProviders = new Set(['koreaexim', 'hana']);
const operations = new Set(['holdings', 'verify', 'kb', 'quote', 'fx']);
const brokerVariables = [
  'AUTH_MODE', 'USER_ID', 'USER_PASSWORD', 'ACCOUNT_PASSWORD', 'ACCOUNT_NUMBER_HINT',
  'APP_KEY', 'SECRET_KEY', 'ACCOUNT_NUMBER', 'ACCOUNT_PRODUCT_CODE',
];
const environmentKeys = ['PATH', 'PLAYWRIGHT_BROWSERS_PATH', 'NODE_EXTRA_CA_CERTS'];
const maxRequest = 16 * 1024;
const maxMessage = 16 * 1024 * 1024;
const timeoutMs = 180_000;
const dataDir = process.env.WORKER_DATA_DIR ?? '/data';
const entry = process.env.WORKER_MCP_ENTRY ?? '/app/dist/index.js';
const certFile = process.env.WORKER_TLS_CERT_FILE ?? '/run/stock-tls/tls.crt';
const keyFile = process.env.WORKER_TLS_KEY_FILE ?? '/run/stock-tls/tls.key';
const tokenFile = process.env.WORKER_TOKEN_FILE ?? '/run/stock-auth/token';

class LookupFailure extends Error {
  constructor(stage, errorType, httpStatus) {
    super(errorType);
    this.stage = stage;
    this.errorType = errorType;
    this.httpStatus = httpStatus;
  }
}

function logFailure(details, stage, errorType, httpStatus) {
  // 오류 원문과 요청 필드는 인증 정보나 계좌번호를 포함할 수 있다.
  console.error('[broker-worker]', JSON.stringify({ ...details, stage, error_type: errorType, http_status: httpStatus }));
}

function toolFailure(content, mode) {
  const text = Array.isArray(content)
    ? content.filter(item => item?.type === 'text' && typeof item.text === 'string').map(item => item.text).join('\n')
    : '';
  // MCP는 오류 유형을 별도로 반환하지 않는다. 확인 가능한 문구만 고정된 유형으로 바꾼다.
  if (/browserType\.launch/i.test(text)) {
    return new LookupFailure('browser_launch', 'browser_launch_failed');
  }
  if (/세션이 만료되었거나 유효하지 않습니다/.test(text)) {
    return new LookupFailure('session_restore', 'invalid_session');
  }
  if (/계좌\s*인증 실패|계좌\s*인증 팝업|#selAcctNo|#acctNoPop/.test(text)) {
    return new LookupFailure('account_verification', 'account_verification_failed');
  }
  if (/계좌\s*비밀번호가 필요합니다/.test(text)) {
    return new LookupFailure('account_verification', 'missing_account_password');
  }
  if (/계좌\s*비밀번호[^\n]*(?:오류|불일치|일치하지)/.test(text)) {
    return new LookupFailure('account_verification', 'account_password_rejected');
  }
  if (/인증 정보가 없|인증 정보를 찾지 못|계정 정보가 부족|저장된 세션 또는 .*필요합니다|(?:APP_KEY|SECRET_KEY).*필요합니다/.test(text)) {
    return mode === 'manual_session'
      ? new LookupFailure('session_restore', 'missing_session')
      : new LookupFailure('credential_validation', 'missing_credentials');
  }
  if (/토큰 발급|토큰 응답/.test(text)) {
    return new LookupFailure('token_issue', 'token_issue_failed');
  }
  if (/로그인 입력 필드|#inpCustomerUseridText|가상키보드/.test(text)) {
    return new LookupFailure('login', 'login_form_error');
  }
  if (/자동 로그인에 실패|증권 인증에 실패/.test(text)) {
    return new LookupFailure('login', 'login_failed');
  }
  if (/페이지 인증에 실패|보호 페이지|추가 인증이 필요/.test(text)) {
    return new LookupFailure('protected_page', 'access_failed');
  }
  if (/net::ERR_|fetch failed|ECONN|ENOTFOUND/.test(text)) {
    return new LookupFailure('broker_lookup', 'connection_failed');
  }
  if (/timeout|시간이 초과/i.test(text)) {
    return new LookupFailure('broker_lookup', 'timeout');
  }
  return new LookupFailure('broker_lookup', 'unclassified_tool_error');
}

function authToken(secret) {
  const token = secret.trim();
  if (!/^[0-9a-fA-F]{64}$/.test(token)) throw new Error('Invalid worker token');
  return Buffer.from(`Bearer ${token}`);
}

async function authorized(header) {
  const expected = authToken(await readFile(tokenFile, 'utf8'));
  const actual = Buffer.from(header ?? '');
  return actual.length === expected.length && timingSafeEqual(actual, expected);
}

async function requestBody(request) {
  let size = 0;
  const chunks = [];
  for await (const chunk of request) {
    size += chunk.length;
    if (size > maxRequest) throw new Error('Request too large');
    chunks.push(chunk);
  }
  return JSON.parse(Buffer.concat(chunks).toString('utf8'));
}

function brokerRequest(body) {
  const { portfolioId, brokerId, credentialVersion, environment } = body ?? {};
  if (typeof portfolioId !== 'string' || !/^(0|[1-9][0-9]{0,18})$/.test(portfolioId)
    || !providers.has(brokerId)
    || !environment || typeof environment !== 'object' || Array.isArray(environment)) {
    throw new Error('Invalid broker request');
  }
  const prefix = brokerId.toUpperCase();
  const mode = environment[`${prefix}_AUTH_MODE`];
  const variables = brokerVariables.map(key => `${prefix}_${key}`);
  for (const [key, value] of Object.entries(environment)) {
    if (!variables.includes(key) || typeof value !== 'string' || /[\u0000-\u001f\u007f-\u009f]/u.test(value)
      || Buffer.byteLength(value) > 512) {
      throw new Error('Invalid broker environment');
    }
  }
  const apiBroker = brokerId === 'korsec' || brokerId === 'kiwoom';
  const validMode = apiBroker ? mode === 'api' : mode === 'credentials' || mode === 'manual_session';
  const validVersion = mode === 'manual_session' ? credentialVersion === null
    : typeof credentialVersion === 'string' && /^[A-Za-z0-9_-]{43}$/.test(credentialVersion);
  if (!validMode || !validVersion) throw new Error('Invalid broker session');
  return {
    brokerId, environment, mode,
    directory: join(dataDir, portfolioId, brokerId, credentialVersion ?? 'manual'),
  };
}

async function* messages(stream) {
  let parts = [];
  let size = 0;
  for await (const chunk of stream) {
    let start = 0;
    while (start < chunk.length) {
      const newline = chunk.indexOf(10, start);
      const end = newline < 0 ? chunk.length : newline;
      const part = chunk.subarray(start, end);
      size += part.length;
      if (size > maxMessage) throw new Error('MCP response too large');
      parts.push(part);
      if (newline < 0) break;
      const text = Buffer.concat(parts, size).toString('utf8');
      parts = [];
      size = 0;
      start = newline + 1;
      let message;
      try {
        message = JSON.parse(text);
      } catch {
        continue;
      }
      yield message;
    }
  }
  if (size) throw new Error('Incomplete MCP response');
}

function send(child, message) {
  return new Promise((resolve, reject) => {
    child.stdin.write(JSON.stringify({ jsonrpc: '2.0', ...message }) + '\n',
      error => error ? reject(error) : resolve());
  });
}

async function receive(output, id, stage) {
  for (let line = 0; line < 100; line += 1) {
    const { value, done } = await output.next();
    if (done) break;
    if (value?.id === id) {
      if (!value.result || value.error) throw new LookupFailure(stage, 'mcp_request_failed');
      return value.result;
    }
  }
  throw new LookupFailure(stage, 'missing_mcp_response');
}

function signalChild(child, signal) {
  if (child.pid === undefined) return;
  try {
    process.kill(-child.pid, signal);
  } catch (error) {
    if (error.code !== 'ESRCH') throw error;
  }
}

async function fetchHoldings({ brokerId, environment, mode, directory }, signal, setStage) {
  setStage('session_prepare');
  await mkdir(directory, { recursive: true, mode: 0o700 });
  signal.throwIfAborted();
  const runtime = Object.fromEntries(environmentKeys
    .filter(key => process.env[key] !== undefined)
    .map(key => [key, process.env[key]]));
  setStage('mcp_start');
  const child = spawn(process.execPath, [entry], {
    cwd: directory,
    env: { ...runtime, ...environment, HOME: directory, BROWSER_HEADLESS: 'true', STOCK_MCP_DATA_DIR: directory },
    detached: true,
    stdio: ['pipe', 'pipe', 'ignore'],
  });
  // EPIPE/ENOENT are also reflected in the failed handshake or the closed stdout.
  child.stdin.on('error', () => {});
  let processError = false;
  child.on('error', () => { processError = true; });
  const closed = new Promise(resolve => child.once('close', () => resolve(true)));
  const output = messages(child.stdout);
  const { promise: aborted, reject } = Promise.withResolvers();
  const abort = () => reject(signal.reason);
  signal.addEventListener('abort', abort, { once: true });
  const lookup = async () => {
    setStage('mcp_initialize');
    await send(child, {
      id: 1, method: 'initialize',
      params: { protocolVersion: '2024-11-05', capabilities: {}, clientInfo: { name: 'stock-broker-worker', version: '1' } },
    });
    await receive(output, 1, 'mcp_initialize');
    await send(child, { method: 'notifications/initialized' });
    setStage('broker_lookup');
    await send(child, {
      id: 2, method: 'tools/call',
      params: {
        name: 'get_normalized_holdings',
        arguments: { brokerId, allAccounts: true, headless: true, forceRefresh: mode !== 'manual_session' },
      },
    });
    const result = await receive(output, 2, 'broker_lookup');
    if (result.isError) throw toolFailure(result.content, mode);
    const data = result.structuredContent;
    if (data?.brokerId !== brokerId) throw new LookupFailure('broker_lookup', 'invalid_response');
    return data;
  };
  let failed = false;
  try {
    return await Promise.race([lookup(), aborted]);
  } catch (error) {
    failed = true;
    if (processError) throw new LookupFailure('mcp_start', 'process_error');
    throw error;
  } finally {
    signal.removeEventListener('abort', abort);
    child.stdin.end();
    child.stdout.resume();
    try {
      if (!await Promise.race([closed, delay(1_000, false, { ref: false })])) {
        signalChild(child, 'SIGTERM');
        if (!await Promise.race([closed, delay(2_000, false, { ref: false })])) {
          signalChild(child, 'SIGKILL');
          await closed;
        }
      }
      await output.return();
    } catch {
      if (!failed) throw new LookupFailure('mcp_cleanup', 'process_cleanup_failed');
      logFailure({ provider: brokerId, operation: 'holdings', mode }, 'mcp_cleanup', 'process_cleanup_failed');
    }
  }
}

function sendJson(response, status, value) {
  if (response.destroyed) return;
  response.writeHead(status, { 'Content-Type': 'application/json', 'Cache-Control': 'no-store' });
  response.end(JSON.stringify(value));
}

async function lookupApi(job, signal) {
  const response = await fetch('http://127.0.0.1:8123/', {
    method: 'POST', redirect: 'error', signal,
    headers: { 'content-type': 'application/json' }, body: JSON.stringify(job),
  });
  if (!response.ok) throw new LookupFailure('api_gateway', 'http_error', response.status);
  try {
    return await response.json();
  } catch {
    throw new LookupFailure('api_gateway', 'invalid_response');
  }
}

let active;
let stopping = false;
async function handle(request, response) {
  if (request.method === 'GET' && request.url === '/health') {
    sendJson(response, stopping ? 503 : 200, { ready: !stopping });
    return;
  }
  if (request.method !== 'POST' || request.url !== '/integration') {
    sendJson(response, 404, { error: 'not found' });
    return;
  }
  let validToken;
  try {
    validToken = await authorized(request.headers.authorization);
  } catch {
    logFailure({}, 'worker_authentication', 'auth_configuration_error');
    sendJson(response, 500, { error: 'worker lookup unavailable' });
    return;
  }
  if (!validToken) {
    logFailure({}, 'worker_authentication', 'invalid_token');
    sendJson(response, 401, { error: 'unauthorized' });
    return;
  }
  let input;
  const details = {};
  let stage = 'request_body';
  try {
    const body = await requestBody(request);
    if (operations.has(body?.operation)) details.operation = body.operation;
    if (providers.has(body?.provider) || apiProviders.has(body?.provider)) details.provider = body.provider;
    if (body?.provider === '' && (details.operation === 'kb' || details.operation === 'verify')) details.provider = 'kb';
    stage = 'credential_preparation';
    const job = integrationRequest(keys, body);
    input = body.operation !== 'holdings' ? { api: job } : brokerRequest(job);
  } catch {
    logFailure(details, stage, 'invalid_request');
    sendJson(response, 400, { error: 'invalid request' });
    return;
  }
  if (stopping || active) {
    sendJson(response, 503, { error: 'worker unavailable' });
    return;
  }
  if (response.destroyed) return;
  if (!input.api) details.mode = input.mode;

  const cancellation = new AbortController();
  const deadline = AbortSignal.timeout(timeoutMs);
  const disconnected = () => cancellation.abort();
  active = cancellation;
  response.once('close', disconnected);
  try {
    const signal = AbortSignal.any([cancellation.signal, deadline]);
    stage = 'api_gateway';
    const data = input.api ? await lookupApi(input.api, signal) : await fetchHoldings(input, signal, value => { stage = value; });
    sendJson(response, 200, data);
  } catch (error) {
    if (deadline.aborted) logFailure(details, stage, 'timeout');
    else if (cancellation.signal.aborted) logFailure(details, stage, 'cancelled');
    else if (error instanceof LookupFailure) logFailure(details, error.stage, error.errorType, error.httpStatus);
    else logFailure(details, stage, input.api ? 'connection_failed' : 'worker_error');
    sendJson(response, deadline.aborted ? 504 : 502, { error: 'broker lookup failed' });
  } finally {
    response.off('close', disconnected);
    active = undefined;
  }
}

const tlsOptions = () => ({ cert: readFileSync(certFile), key: readFileSync(keyFile), minVersion: 'TLSv1.2' });
authToken(readFileSync(tokenFile, 'utf8'));
const server = createServer({ ...tlsOptions(), headersTimeout: 10_000, requestTimeout: 15_000 }, (request, response) => {
  handle(request, response).catch(() => {
    logFailure({}, 'worker_request', 'internal_error');
    sendJson(response, 500, { error: 'worker lookup unavailable' });
  });
});
for (const file of [certFile, keyFile]) {
  watchFile(file, { persistent: false, interval: 5_000 }, () => {
    try {
      server.setSecureContext(tlsOptions());
    } catch {
      console.error('Broker worker could not reload its TLS certificate');
    }
  });
}
for (const signal of ['SIGTERM', 'SIGINT']) {
  process.once(signal, () => {
    stopping = true;
    active?.abort();
    server.close();
  });
}
server.listen(Number(process.env.WORKER_PORT ?? 8443), () => {
  console.log(`Broker worker listening on port ${server.address().port}`);
});
