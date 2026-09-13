import { S3RelayConfig, validateS3RelayConfig } from '../../models/S3RelayConfig';
import { decodeBase64Url, encodeBase64Url } from '../crypto/CryptoVectorService';
import { validateRelayCredentials } from './S3SettingsService';
import { S3Credentials, s3Target } from './S3Protocol';

export interface JoinInvitation {
  version: number; invitationId: string; spaceId: string; ownerId: string; ownerIdentity: string;
  ownerEphemeral: string; createdAt: number; expiresAt: number; secret: string; requestUrl: string; responseUrl: string;
}
export interface JoinRequest {
  version: number; invitationId: string; clientId: string; clientIdentity: string; clientEphemeral: string;
  nonce: string; signature: string; proof: string;
}
export interface JoinResponse { version: number; invitationId: string; nonce: string; body: string; tag: string; signature: string; }
export interface JoinGrant { config: S3RelayConfig; accessKey: string; secretKey: string; spaceKey: string; keyVersion: number; }
export interface JoinCipher { body: string; tag: string; }
export interface JoinCrypto {
  hmac(key: Uint8Array, bytes: Uint8Array): Promise<Uint8Array>;
  sign(reference: string, message: string): Promise<string>;
  verify(publicKey: string, message: string, signature: string): Promise<boolean>;
  agree(privateKey: string, peer: string): Promise<Uint8Array>;
  publicKey(privateKey: string): Promise<string>;
  encrypt(key: Uint8Array, nonce: string, aad: string, plaintext: string): Promise<JoinCipher>;
  decrypt(key: Uint8Array, nonce: string, aad: string, body: string, tag: string): Promise<string>;
}
export class JoinError extends Error { readonly code: string; constructor(code: string) { super(code); this.code = code; } }
export function joinBytes(value: string): Uint8Array {
  // All canonical transcript fields are validated ASCII; JSON plaintext is encoded by the native adapter.
  const bytes = new Uint8Array(value.length);
  for (let i = 0; i < value.length; i++) { if (value.charCodeAt(i) > 127) throw new JoinError('invalid'); bytes[i] = value.charCodeAt(i); }
  return bytes;
}
export function joinFixed(value: string, size: number): Uint8Array {
  if (typeof value !== 'string' || value.length > Math.ceil(size * 4 / 3)) throw new JoinError('invalid');
  const bytes = decodeBase64Url(value);
  if (bytes === null || bytes.length !== size || encodeBase64Url(bytes) !== value) throw new JoinError('invalid');
  return bytes;
}
function uuid(value: string): void {
  if (typeof value !== 'string' || !/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(value)) throw new JoinError('invalid');
}
function keys(value: Object, expected: string[]): void {
  if (value === null || Object.keys(value).length !== expected.length || Object.keys(value).some((key: string) => !expected.includes(key))) throw new JoinError('invalid');
}
export function parseJoinInvitation(wire: string, now: number): JoinInvitation {
  if (wire.length > 8192) throw new JoinError('tooLarge');
  try { const invite = JSON.parse(wire) as JoinInvitation; validateJoinInvitation(invite, now); return invite; }
  catch (error) { if (error instanceof JoinError) throw error; throw new JoinError('invalid'); }
}
function capability(value: string, invite: JoinInvitation, leaf: string): string {
  if (typeof value !== 'string' || value.length > 2048 || /[^\x21-\x7e]/.test(value)) throw new JoinError('invalid');
  const parts = /^https:\/\/([a-z0-9.-]+)(?::([1-9][0-9]{0,4}))?(\/[A-Za-z0-9_./-]+)\?([^#]+)$/.exec(value);
  if (parts === null || parts[2] === '443') throw new JoinError('invalid');
  const endpoint = `https://${parts[1]}${parts[2] === undefined ? '' : ':' + parts[2]}`;
  const dummy: S3RelayConfig = { schemaVersion: 1, endpoint, region: 'test', bucket: 'test-bucket', prefix: 'eggclip/', pathStyle: true };
  if (validateS3RelayConfig(dummy) !== 'ok') throw new JoinError('invalid');
  const path = parts[3];
  if (!path.endsWith(`bootstrap/${invite.invitationId}/${leaf}`) || !path.includes('/eggclip/') || path.includes('//') ||
    path.split('/').some((part: string) => part === '.' || part === '..') || parts[4].includes('+')) throw new JoinError('invalid');
  const fields: Map<string, string> = new Map();
  try {
    for (const pair of parts[4].split('&')) {
      const index = pair.indexOf('='); if (index < 1) throw new JoinError('invalid');
      const name = decodeURIComponent(pair.substring(0, index));
      if (fields.has(name)) throw new JoinError('invalid');
      fields.set(name, decodeURIComponent(pair.substring(index + 1)));
    }
  } catch (_) { throw new JoinError('invalid'); }
  const allowed: string[] = ['X-Amz-Algorithm', 'X-Amz-Credential', 'X-Amz-Date', 'X-Amz-Expires', 'X-Amz-SignedHeaders', 'X-Amz-Signature'];
  if (fields.size !== 6 || allowed.some((name: string) => !fields.has(name))) throw new JoinError('invalid');
  const date = new Date(invite.createdAt).toISOString().replace(/[-:]/g, '').substring(0, 15) + 'Z';
  if (fields.get('X-Amz-Algorithm') !== 'AWS4-HMAC-SHA256' || fields.get('X-Amz-Date') !== date ||
    fields.get('X-Amz-Expires') !== '300' || fields.get('X-Amz-SignedHeaders') !== 'host' ||
    !/^[0-9a-f]{64}$/.test(fields.get('X-Amz-Signature') ?? '')) throw new JoinError('invalid');
  const scope = (fields.get('X-Amz-Credential') ?? '').split('/');
  if (scope.length !== 5 || !/^[A-Za-z0-9_-]{1,128}$/.test(scope[0]) || scope[1] !== date.substring(0, 8) ||
    !/^[A-Za-z0-9-]{1,64}$/.test(scope[2]) || scope[3] !== 's3' || scope[4] !== 'aws4_request') throw new JoinError('invalid');
  return `${endpoint}${path.substring(0, path.length - leaf.length)}\n${fields.get('X-Amz-Credential')}`;
}
export function validateJoinInvitation(i: JoinInvitation, now: number): void {
  keys(i, ['version', 'invitationId', 'spaceId', 'ownerId', 'ownerIdentity', 'ownerEphemeral', 'createdAt', 'expiresAt', 'secret', 'requestUrl', 'responseUrl']);
  if (i.version !== 1) throw new JoinError('version');
  if (!Number.isSafeInteger(i.createdAt) || i.createdAt <= 0 || i.createdAt % 1000 !== 0 ||
    !Number.isSafeInteger(i.expiresAt) || i.expiresAt !== i.createdAt + 300000 || i.expiresAt > 253402300799000) throw new JoinError('invalid');
  if (!Number.isSafeInteger(now) || now < i.createdAt || now >= i.expiresAt) throw new JoinError('expired');
  uuid(i.invitationId); uuid(i.spaceId); uuid(i.ownerId);
  joinFixed(i.ownerIdentity, 32); joinFixed(i.ownerEphemeral, 32); joinFixed(i.secret, 32);
  if (capability(i.requestUrl, i, 'request') !== capability(i.responseUrl, i, 'response')) throw new JoinError('invalid');
}
function transcript(i: JoinInvitation, r: JoinRequest, now: number): string {
  validateJoinInvitation(i, now);
  keys(r, ['version', 'invitationId', 'clientId', 'clientIdentity', 'clientEphemeral', 'nonce', 'signature', 'proof']);
  if (r.version !== 1 || r.invitationId !== i.invitationId || r.clientId === i.ownerId) throw new JoinError('invalid');
  uuid(r.clientId); joinFixed(r.clientIdentity, 32); joinFixed(r.clientEphemeral, 32); joinFixed(r.nonce, 32);
  return ['EggClip S3 join v1', i.invitationId, i.spaceId, i.ownerId, i.ownerIdentity, i.ownerEphemeral,
    i.createdAt.toString(), i.expiresAt.toString(), i.requestUrl, i.responseUrl, r.clientId, r.clientIdentity, r.clientEphemeral, r.nonce, ''].join('\n');
}
function equal(a: Uint8Array, b: Uint8Array): boolean {
  if (a.length !== b.length) return false;
  let difference = 0; for (let n = 0; n < a.length; n++) difference |= a[n] ^ b[n]; return difference === 0;
}
export function validateJoinGrant(grant: JoinGrant): void {
  keys(grant, ['config', 'accessKey', 'secretKey', 'spaceKey', 'keyVersion']);
  keys(grant.config, ['schemaVersion', 'endpoint', 'region', 'bucket', 'prefix', 'pathStyle']);
  if (validateS3RelayConfig(grant.config) !== 'ok' || typeof grant.config.pathStyle !== 'boolean' ||
    !Number.isInteger(grant.keyVersion) || grant.keyVersion <= 0 || grant.keyVersion > 4294967295) throw new JoinError('invalid');
  const credentials: S3Credentials = { accessKey: grant.accessKey, secretKey: grant.secretKey };
  try { validateRelayCredentials(credentials); } catch (_) { throw new JoinError('invalid'); }
  joinFixed(grant.spaceKey, 32);
}
export function validateJoinGrantTarget(grant: JoinGrant, i: JoinInvitation): void {
  validateJoinGrant(grant);
  const target = s3Target(grant.config, `${grant.config.prefix}bootstrap/${i.invitationId}/request`);
  const parts = capability(i.requestUrl, i, 'request').split('\n');
  const scope = parts[1].split('/');
  if (parts[0] !== `https://${target.host}${target.path.substring(0, target.path.length - 7)}` ||
    scope[0] !== grant.accessKey || scope[2] !== grant.config.region) throw new JoinError('target');
}

export class S3BootstrapProtocol {
  private crypto: JoinCrypto;
  constructor(crypto: JoinCrypto) { this.crypto = crypto; }
  async signRequest(i: JoinInvitation, request: JoinRequest, identityRef: string, now: number): Promise<JoinRequest> {
    const r: JoinRequest = { version: request.version, invitationId: request.invitationId, clientId: request.clientId,
      clientIdentity: request.clientIdentity, clientEphemeral: request.clientEphemeral, nonce: request.nonce, signature: '', proof: '' };
    const text = transcript(i, r, now);
    r.signature = await this.crypto.sign(identityRef, `${text}request-signature\n`);
    if (!(await this.crypto.verify(r.clientIdentity, `${text}request-signature\n`, r.signature))) throw new JoinError('identity');
    r.proof = encodeBase64Url(await this.crypto.hmac(joinFixed(i.secret, 32), joinBytes(`${text}request-proof\n`)));
    return r;
  }
  async verifyRequest(i: JoinInvitation, r: JoinRequest, now: number): Promise<string> {
    const text = transcript(i, r, now); joinFixed(r.signature, 64);
    if (!(await this.crypto.verify(r.clientIdentity, `${text}request-signature\n`, r.signature))) throw new JoinError('identity');
    if (!equal(joinFixed(r.proof, 32), await this.crypto.hmac(joinFixed(i.secret, 32), joinBytes(`${text}request-proof\n`)))) throw new JoinError('proof');
    return text;
  }
  async confirmationCode(i: JoinInvitation, r: JoinRequest, now: number): Promise<string> {
    const text = await this.verifyRequest(i, r, now);
    const bytes = await this.crypto.hmac(joinFixed(i.secret, 32), joinBytes(`${text}confirmation\n`));
    return ((bytes[0] * 16777216 + bytes[1] * 65536 + bytes[2] * 256 + bytes[3]) % 1000000).toString().padStart(6, '0');
  }
  async requestBinding(i: JoinInvitation, r: JoinRequest, now: number): Promise<string> {
    const text = await this.verifyRequest(i, r, now);
    return encodeBase64Url(await this.crypto.hmac(joinFixed(i.secret, 32), joinBytes(`${text}consume\n`)));
  }
  private async key(privateKey: string, peer: string, i: JoinInvitation, text: string): Promise<Uint8Array> {
    const shared = await this.crypto.agree(privateKey, peer);
    if (shared.length !== 32 || shared.every((value: number) => value === 0)) throw new JoinError('crypto');
    const salt = await this.crypto.hmac(joinFixed(i.secret, 32), joinBytes(text));
    let prk = new Uint8Array(0);
    try {
      prk = await this.crypto.hmac(salt, shared);
      return await this.crypto.hmac(prk, joinBytes('EggClip S3 join delivery v1\x01'));
    } finally { shared.fill(0); salt.fill(0); prk.fill(0); }
  }
  async sealGrant(i: JoinInvitation, r: JoinRequest, ephemeral: string, identityRef: string,
    grant: JoinGrant, nonce: string, now: number): Promise<JoinResponse> {
    validateJoinGrantTarget(grant, i); joinFixed(nonce, 12);
    if (await this.crypto.publicKey(ephemeral) !== i.ownerEphemeral) throw new JoinError('identity');
    const text = await this.verifyRequest(i, r, now); const key = await this.key(ephemeral, r.clientEphemeral, i, text);
    const aad = `${text}response\n${nonce}\n`; const plaintext = JSON.stringify(grant);
    if (plaintext.length > 4096) { key.fill(0); throw new JoinError('tooLarge'); }
    let cipher: JoinCipher;
    try { cipher = await this.crypto.encrypt(key, nonce, aad, plaintext); } finally { key.fill(0); }
    const signed = `${aad}${cipher.body}\n${cipher.tag}\n`;
    const signature = await this.crypto.sign(identityRef, signed);
    if (!(await this.crypto.verify(i.ownerIdentity, signed, signature))) throw new JoinError('identity');
    return { version: 1, invitationId: i.invitationId, nonce, body: cipher.body, tag: cipher.tag, signature };
  }
  async verifyResponse(i: JoinInvitation, r: JoinRequest, response: JoinResponse, now: number): Promise<string> {
    const text = await this.verifyRequest(i, r, now);
    keys(response, ['version', 'invitationId', 'nonce', 'body', 'tag', 'signature']);
    if (response.version !== 1 || response.invitationId !== i.invitationId) throw new JoinError('invalid');
    if (typeof response.body !== 'string' || response.body.length > 5500) throw new JoinError('tooLarge');
    joinFixed(response.nonce, 12); joinFixed(response.tag, 16); joinFixed(response.signature, 64);
    const aad = `${text}response\n${response.nonce}\n`;
    if (!(await this.crypto.verify(i.ownerIdentity, `${aad}${response.body}\n${response.tag}\n`, response.signature))) throw new JoinError('identity');
    const body = decodeBase64Url(response.body);
    if (body === null || encodeBase64Url(body) !== response.body) throw new JoinError('invalid');
    return text;
  }
  async openGrant(i: JoinInvitation, r: JoinRequest, response: JoinResponse, ephemeral: string, now: number): Promise<JoinGrant> {
    const text = await this.verifyResponse(i, r, response, now);
    if (await this.crypto.publicKey(ephemeral) !== r.clientEphemeral) throw new JoinError('identity');
    const aad = `${text}response\n${response.nonce}\n`;
    const key = await this.key(ephemeral, i.ownerEphemeral, i, text);
    try {
      const plaintext = await this.crypto.decrypt(key, response.nonce, aad, response.body, response.tag);
      if (plaintext.length > 4096) throw new JoinError('tooLarge');
      joinBytes(plaintext);
      const grant = JSON.parse(plaintext) as JoinGrant; validateJoinGrantTarget(grant, i); return grant;
    } catch (error) { if (error instanceof JoinError) throw error; throw new JoinError('crypto'); }
    finally { key.fill(0); }
  }
}
