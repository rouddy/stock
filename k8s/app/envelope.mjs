// 서버가 보낸 필드 이름과 원장·공급자를 암호문 인증에 사용한다.
import { createDecipheriv, createHash, createPrivateKey, createPublicKey, privateDecrypt } from 'node:crypto';
import { readFileSync } from 'node:fs';

const secrets = new Set(['app_key', 'app_secret', 'api_key', 'user_password', 'account_password']);
const suffix = new Map([
  ['app_key', 'APP_KEY'], ['app_secret', 'SECRET_KEY'], ['user_id', 'USER_ID'],
  ['user_password', 'USER_PASSWORD'], ['account_password', 'ACCOUNT_PASSWORD'],
  ['account_number', 'ACCOUNT_NUMBER'], ['product_code', 'ACCOUNT_PRODUCT_CODE'],
]);

export function loadKey(file, publicFile) {
  const key = createPrivateKey(readFileSync(file));
  const der = createPublicKey(key).export({ format: 'der', type: 'spki' });
  if (key.asymmetricKeyType !== 'rsa' || key.asymmetricKeyDetails.modulusLength !== 3072
      || !der.equals(readFileSync(publicFile))) throw new Error('연동 키 쌍이 일치하지 않습니다');
  return { key, id: createHash('sha256').update(der).digest('base64') };
}

function open({ key, id }, value, context) {
  const parts = value.split('.');
  if (parts.length !== 5 || parts[0] !== 'v1' || parts[1] !== id) throw new Error('연동 키 오류');
  const [wrapped, nonce, data] = parts.slice(2).map(s => Buffer.from(s, 'base64'));
  if (wrapped.length !== 384 || nonce.length !== 12 || data.length <= 16 || data.length > 528) {
    throw new Error('암호문 길이 오류');
  }
  const dek = privateDecrypt({ key, oaepHash: 'sha256' }, wrapped);
  try {
    const cipher = createDecipheriv('aes-256-gcm', dek, nonce);
    cipher.setAAD(Buffer.from(`stock:v1:${id}:${context}`));
    cipher.setAuthTag(data.subarray(-16));
    return Buffer.concat([cipher.update(data.subarray(0, -16)), cipher.final()]).toString('utf8');
  } finally {
    dek.fill(0);
  }
}

export function integrationRequest(keys, { portfolioId, provider, operation, input, fields }) {
  if (typeof portfolioId !== 'string' || !/^(0|[1-9][0-9]{0,18})$/.test(portfolioId)
      || typeof provider !== 'string' || !/^[a-z]*$/.test(provider)
      || !fields || typeof fields !== 'object' || Array.isArray(fields)) throw new Error('연동 요청 오류');
  const binding = createHash('sha256').update(JSON.stringify([portfolioId, provider, fields])).digest('base64url');
  const clear = Object.create(null);
  for (const [name, value] of Object.entries(fields)) {
    if ((!suffix.has(name) && name !== 'api_key') || typeof value !== 'string') throw new Error('연동 필드 오류');
    clear[name] = secrets.has(name) ? open(keys, value, `${portfolioId}:${provider}:${name}`) : value;
  }
  if (operation !== 'holdings') return { provider, operation, input, fields: clear, binding };
  const prefix = provider.toUpperCase();
  const api = provider === 'korsec' || provider === 'kiwoom';
  if (api && (!clear.app_key || !clear.app_secret)) throw new Error('API 키 누락');
  if (!!clear.user_id !== !!clear.user_password) throw new Error('로그인 정보 누락');
  const mode = api ? 'api' : clear.user_id ? 'credentials' : 'manual_session';
  const environment = { [prefix + '_AUTH_MODE']: mode };
  for (const [key, value] of Object.entries(clear)) {
    const variable = key === 'account_number' && provider === 'samsungpop' ? 'ACCOUNT_NUMBER_HINT' : suffix.get(key);
    environment[prefix + '_' + variable] = value;
  }
  return { brokerId: provider, portfolioId, environment, credentialVersion: mode === 'manual_session' ? null : binding };
}
