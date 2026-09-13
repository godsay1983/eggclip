import { describe, expect, it } from 'vitest';
import { createHmac, createPrivateKey, createPublicKey, sign, verify, diffieHellman, createCipheriv, createDecipheriv } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import ts from 'typescript';
import vector from '../../../protocol/test-vectors/s3/bootstrap.json';

type Invitation = typeof vector.invitation;
type Request = typeof vector.request;
type Response = typeof vector.response;
type Grant = typeof vector.grant;
const bytes = (s: string) => Buffer.from(s, 'base64url');
function privateKey(kind: 'ed' | 'x', seed: string) {
  return createPrivateKey({ format: 'der', type: 'pkcs8', key: Buffer.concat([
    Buffer.from(kind === 'ed' ? '302e020100300506032b657004220420' : '302e020100300506032b656e04220420', 'hex'), bytes(seed)]) });
}
function publicKey(kind: 'ed' | 'x', raw: string) {
  return createPublicKey({ format: 'der', type: 'spki', key: Buffer.concat([
    Buffer.from(kind === 'ed' ? '302a300506032b6570032100' : '302a300506032b656e032100', 'hex'), bytes(raw)]) });
}
// Execute actual ArkTS protocol, replacing ONLY OS SDK primitives on this host.
const cache = new Map<string, unknown>();
function load<T>(file: string): T {
  const path = resolve(file);
  if (cache.has(path)) return cache.get(path) as T;
  const js = ts.transpileModule(readFileSync(path, 'utf8'), { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2020 } }).outputText;
  const exports: Record<string, unknown> = {}; cache.set(path, exports);
  new Function('exports', 'require', js)(exports, (id: string) => {
    if (id === '@ohos.security.cryptoFramework') return {};
    if (!id.startsWith('.')) throw new Error('unexpected SDK import');
    return load(resolve(dirname(path), id + '.ets'));
  });
  return exports as T;
}
const crypto = {
  async hmac(key: Uint8Array, message: Uint8Array) { return new Uint8Array(createHmac('sha256', key).update(message).digest()); },
  async sign(seed: string, message: string) { return sign(null, Buffer.from(message), privateKey('ed', seed)).toString('base64url'); },
  async verify(key: string, message: string, signature: string) { return verify(null, Buffer.from(message), publicKey('ed', key), bytes(signature)); },
  async agree(key: string, peer: string) { return new Uint8Array(diffieHellman({ privateKey: privateKey('x', key), publicKey: publicKey('x', peer) })); },
  async publicKey(key: string) { return createPublicKey(privateKey('x', key)).export({ format: 'der', type: 'spki' }).subarray(-32).toString('base64url'); },
  async encrypt(key: Uint8Array, nonce: string, aad: string, plaintext: string) {
    const cipher = createCipheriv('aes-256-gcm', key, bytes(nonce)); cipher.setAAD(Buffer.from(aad));
    return { body: Buffer.concat([cipher.update(plaintext, 'utf8'), cipher.final()]).toString('base64url'), tag: cipher.getAuthTag().toString('base64url') };
  },
  async decrypt(key: Uint8Array, nonce: string, aad: string, body: string, tag: string) {
    const cipher = createDecipheriv('aes-256-gcm', key, bytes(nonce)); cipher.setAAD(Buffer.from(aad)); cipher.setAuthTag(bytes(tag));
    return Buffer.concat([cipher.update(bytes(body)), cipher.final()]).toString('utf8');
  }
};
type Protocol = {
  signRequest(i: Invitation, r: Request, seed: string, now: number): Promise<Request>;
  verifyRequest(i: Invitation, r: Request, now: number): Promise<string>;
  confirmationCode(i: Invitation, r: Request, now: number): Promise<string>;
  requestBinding(i: Invitation, r: Request, now: number): Promise<string>;
  sealGrant(i: Invitation, r: Request, key: string, seed: string, grant: Grant, nonce: string, now: number): Promise<Response>;
  openGrant(i: Invitation, r: Request, response: Response, key: string, now: number): Promise<Grant>;
};
const core = load<{
  S3BootstrapProtocol: new (provider: typeof crypto) => Protocol;
  parseJoinInvitation(wire: string, now: number): Invitation;
  validateJoinGrantTarget(grant: Grant, i: Invitation): void;
}>('../harmony/entry/src/main/ets/services/relay/S3BootstrapProtocol.ets');
const protocol = new core.S3BootstrapProtocol(crypto);
const i = vector.invitation, r = vector.request, now = i.createdAt;

describe('S3 bootstrap Rust / actual ArkTS shared vectors', () => {
  it('matches signed request, confirmation, binding and exact encrypted delivery', async () => {
    expect(core.parseJoinInvitation(JSON.stringify(i), now)).toEqual(i);
    expect(await protocol.signRequest(i, r, vector.keys.clientSeed, now)).toEqual(r);
    expect(await protocol.confirmationCode(i, r, now)).toBe(vector.confirmationCode);
    expect(await protocol.requestBinding(i, r, now)).toBe(vector.binding);
    expect(await protocol.sealGrant(i, r, vector.keys.ownerPrivate, vector.keys.ownerSeed, vector.grant, vector.response.nonce, now)).toEqual(vector.response);
    expect(await protocol.openGrant(i, r, vector.response, vector.keys.clientPrivate, now)).toEqual(vector.grant);
  });
  it('rejects expiry, future timestamps, unknown versions and excessive data', () => {
    expect(() => core.parseJoinInvitation(JSON.stringify(i), i.expiresAt)).toThrow('expired');
    expect(() => core.parseJoinInvitation(JSON.stringify(i), now - 1)).toThrow('expired');
    expect(() => core.parseJoinInvitation(JSON.stringify({ ...i, version: 2 }), now)).toThrow('version');
    expect(() => core.parseJoinInvitation(' '.repeat(8193), now)).toThrow('tooLarge');
    expect(() => core.parseJoinInvitation(JSON.stringify({ ...i, extra: true }), now)).toThrow('invalid');
  });
  it.each([
    i.requestUrl.replace('https:', 'http:'), i.requestUrl.replace('s3.example.com', 'user@s3.example.com'),
    i.requestUrl + '&X-Amz-Expires=300', i.requestUrl + '#fragment',
    i.requestUrl.replace('/eggclip/', '/eggclip/../eggclip/'), i.requestUrl.replace('Expires=300', 'Expires=3600')
  ])('rejects invalid capability shape %#', (url) => {
    expect(() => core.parseJoinInvitation(JSON.stringify({ ...i, requestUrl: url }), now)).toThrow('invalid');
  });
  it('rejects grant target and access key substitution', () => {
    expect(() => core.validateJoinGrantTarget({ ...vector.grant, config: { ...vector.grant.config, bucket: 'other-bucket' } }, i)).toThrow('target');
    expect(() => core.validateJoinGrantTarget({ ...vector.grant, accessKey: 'otherAK' }, i)).toThrow('target');
  });
  it('rejects request/response tampering and wrong keys', async () => {
    await expect(protocol.verifyRequest(i, { ...r, clientId: i.spaceId }, now)).rejects.toThrow();
    await expect(protocol.verifyRequest(i, { ...r, proof: Buffer.alloc(32).toString('base64url') }, now)).rejects.toThrow('proof');
    await expect(protocol.openGrant(i, r, { ...vector.response, body: 'A' + vector.response.body.substring(1) }, vector.keys.clientPrivate, now)).rejects.toThrow();
    await expect(protocol.openGrant(i, r, vector.response, vector.keys.ownerPrivate, now)).rejects.toThrow();
    await expect(protocol.openGrant({ ...i, ownerIdentity: r.clientIdentity }, r, vector.response, vector.keys.clientPrivate, now)).rejects.toThrow();
  });
});

type LedgerStore = { read(id: string): Promise<string | null>; compareAndSet(id: string, previous: string | null, next: string): Promise<void> };
type Ledger = {
  register(i: Invitation, generation: number): Promise<void>; cancel(id: string): Promise<void>;
  approve(i: Invitation, r: Request, confirmed: string, generation: number, seal: () => Promise<Response>): Promise<Response>;
};
const { S3BootstrapLedger } = load<{ S3BootstrapLedger: new (store: LedgerStore, protocol: Protocol, clock: () => number) => Ledger }>(
  '../harmony/entry/src/main/ets/services/relay/S3BootstrapLedger.ets');
function ledgerFixture() {
  const rows = new Map<string, string>();
  const control = { now, fail: false };
  const store: LedgerStore = {
    async read(id) { return rows.get(id) ?? null; },
    async compareAndSet(id, previous, next) {
      if (control.fail) throw new Error('storage');
      if ((rows.get(id) ?? null) !== previous) throw new Error('stale');
      rows.set(id, next);
    }
  };
  const clock = () => control.now;
  return { rows, control, store, clock, ledger: new S3BootstrapLedger(store, protocol, clock) };
}
describe('actual ArkTS durable approval gate', () => {
  it('reuses one ciphertext after recreation, never authorizes another request', async () => {
    const f = ledgerFixture(); await f.ledger.register(i, 1);
    await f.ledger.approve(i, r, vector.binding, 1, async () => vector.response);
    const wire = f.rows.get(i.invitationId)!;
    for (const secret of [i.secret, i.requestUrl, vector.keys.ownerPrivate, vector.grant.secretKey, vector.grant.spaceKey]) expect(wire).not.toContain(secret);
    const restarted = new S3BootstrapLedger(f.store, protocol, f.clock);
    expect(await restarted.approve(i, r, vector.binding, 1, async () => { throw new Error('must not seal again'); })).toEqual(vector.response);
    await expect(restarted.cancel(i.invitationId)).rejects.toThrow('consumed');
    const other = await protocol.signRequest(i, { ...r, nonce: Buffer.alloc(32, 10).toString('base64url') }, vector.keys.clientSeed, now);
    const binding = await protocol.requestBinding(i, other, now);
    await expect(restarted.approve(i, other, binding, 1, async () => vector.response)).rejects.toThrow('consumed');
  });
  it('lets cancel win an in-flight encryption and refuses cancelled retry', async () => {
    const f = ledgerFixture(); await f.ledger.register(i, 1);
    await expect(f.ledger.approve(i, r, vector.binding, 1, async () => {
      await f.ledger.cancel(i.invitationId); return vector.response;
    })).rejects.toThrow('stale');
    await expect(f.ledger.approve(i, r, vector.binding, 1, async () => vector.response)).rejects.toThrow('cancelled');
  });
  it('only commits one of two concurrent approvals', async () => {
    const f = ledgerFixture(); await f.ledger.register(i, 1);
    const results = await Promise.allSettled([1, 2].map(() => f.ledger.approve(i, r, vector.binding, 1, async () => vector.response)));
    expect(results.filter((r) => r.status === 'fulfilled')).toHaveLength(1);
    expect(results.filter((r) => r.status === 'rejected')).toHaveLength(1);
  });
  it('does not release on failed storage, changed generation, missing confirmation or expired crypto', async () => {
    const f = ledgerFixture(); await f.ledger.register(i, 1);
    await expect(f.ledger.register(i, 1)).rejects.toThrow('stale');
    await expect(f.ledger.approve(i, r, '', 1, async () => vector.response)).rejects.toThrow('confirmation');
    await expect(f.ledger.approve(i, r, vector.binding, 2, async () => vector.response)).rejects.toThrow('stale');
    f.control.fail = true;
    await expect(f.ledger.approve(i, r, vector.binding, 1, async () => vector.response)).rejects.toThrow('storage');
    f.control.fail = false;
    await expect(f.ledger.approve(i, r, vector.binding, 1, async () => {
      f.control.now = i.expiresAt; return vector.response;
    })).rejects.toThrow('expired');
  });
});
