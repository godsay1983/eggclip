import { describe, expect, it } from 'vitest';
import { createHash, createHmac, createPrivateKey, createPublicKey, sign, verify, diffieHellman, createCipheriv, createDecipheriv, randomBytes, randomUUID } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import ts from 'typescript';
import vector from '../../../protocol/test-vectors/s3/bootstrap.json';
import rotationVector from '../../../protocol/test-vectors/s3/rotation.json';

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
  async sha256(message: Uint8Array) { return new Uint8Array(createHash('sha256').update(message).digest()); },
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

type RotationHead=typeof rotationVector.head;
type RecoveryRequest=typeof rotationVector.registration;
type RotationOwner=typeof rotationVector.owner;
type RotationCore={
  head(wire:string,space:string,owner:RotationOwner,minimum:number,old:RotationHead|null):Promise<RotationHead>;
  register(head:RotationHead,self:RotationOwner,id:string,secret:string):Promise<RecoveryRequest>;
  open(wire:string,head:RotationHead,owner:RotationOwner,request:RecoveryRequest,secret:string):Promise<Uint8Array>;
};
const rotation=new (load<{S3Rotation:new(c:typeof crypto,h:typeof crypto)=>RotationCore}>('../harmony/entry/src/main/ets/services/relay/S3Rotation.ets').S3Rotation)(crypto,crypto);
type HeadStore={read():Promise<string|null>;compareAndSet(old:string|null,next:string):Promise<void>};
type RotationTransport={get(path:string):Promise<{wire:string;etag:string}|null>;put(path:string,wire:string,etag:string|null):Promise<void>};
type RotationRefresh=(p:RotationCore,s:HeadStore,t:RotationTransport,space:string,epoch:number,owner:RotationOwner,self:RotationOwner,id:string,recovery:()=>Promise<string>,importKey:(head:RotationHead,root:Uint8Array)=>Promise<void>)=>Promise<void>;
const rotationRefresh=load<{refreshRotation:RotationRefresh}>('../harmony/entry/src/main/ets/services/relay/S3RotationRefresh.ets').refreshRotation;
describe('S3 rotation Rust / actual ArkTS / independent Node vectors',()=>{
  const v=rotationVector;
  it('shows the verified 5-to-4 member change while key recovery is still pending, without changing transfer peers',async()=>{
    const old:RotationHead={...v.head,keyVersion:1,members:[...v.head.members]};
    for(let n=4;n<=6;n++)old.members.push({deviceId:`00000000-0000-4000-8000-00000000000${n}`,identity:createPublicKey(privateKey('ed',Buffer.alloc(32,n).toString('base64url'))).export({format:'der',type:'spki'}).subarray(-32).toString('base64url')});
    const signHead=async(h:RotationHead)=>({...h,signature:await crypto.sign(v.keys.ownerSeed,JSON.stringify(['eggclip-relay-members-v1',h.spaceId,h.keyVersion,h.ownerId,h.revision,h.members.map(p=>[p.deviceId,p.identity])]))});
    const before=await signHead(old);const after=await signHead({...old,keyVersion:2,members:old.members.slice(0,4)});
    let head=JSON.stringify(after);const trusted=JSON.stringify(before);
    const store=(read:()=>string):HeadStore=>({async read(){return read();},async compareAndSet(){throw new Error('display must not write');}});
    const Service=load<{S3MemberSnapshot:new(c:typeof crypto)=>{read(h:HeadStore,m:HeadStore,space:string,epoch:number,owner:RotationOwner,self:RotationOwner):Promise<{members:RotationOwner[];status:string}>}}>('../harmony/entry/src/main/ets/services/relay/S3MemberSnapshot.ets').S3MemberSnapshot;
    const service=new Service(crypto),read=()=>service.read(store(()=>head),store(()=>trusted),v.head.spaceId,1,v.owner,v.client);
    expect(await read()).toEqual({members:after.members,status:'keyPending'});expect(JSON.parse(trusted).members).toHaveLength(5);
    const removed=await signHead({...after,members:after.members.filter(p=>p.deviceId!==v.client.deviceId)});head=JSON.stringify(removed);
    expect(await read()).toEqual({members:removed.members,status:'revoked'});
    head=JSON.stringify({...removed,revision:2});await expect(read()).rejects.toThrow('identity');
  });
  it('imports only after secure readback and cleans uncommitted keys on CAS failure',async()=>{
    const oldRef='huks://eggclip/space-key/00000000-0000-4000-8000-000000000011/v1';
    const nextId='00000000-0000-4000-8000-000000000012';
    const original=JSON.stringify({generation:1,enabled:true,config:vector.grant.config,credentialRef:'eggclip.s3.00000000-0000-4000-8000-000000000013',
      joinedSpace:{version:1,spaceId:v.head.spaceId,ownerId:v.owner.deviceId,ownerIdentity:v.owner.identity,deviceId:v.client.deviceId,deviceIdentity:v.client.identity,
        keyVersion:1,keyRef:oldRef,invitationId:vector.invitation.invitationId,requestBinding:vector.binding,importGeneration:1}});
    let raw=original,failReadback=true,failCommit=false;
    const saved=new Map<string,Uint8Array>([[oldRef,new Uint8Array(32)]]);
    const metadata={async read(){return raw;},async compareAndSet(old:string|null,next:string){expect(old).toBe(raw);if(failCommit)throw new Error('stale');raw=next;}};
    const vault={async write(ref:string,root:Uint8Array){saved.set(ref,root.slice());},async verify(ref:string,expected:Uint8Array|null){if(failReadback)throw new Error('spaceKey');expect(saved.get(ref)).toEqual(expected);},async remove(ref:string){saved.delete(ref);}};
    const Service=load<{S3RotationImportService:new(m:typeof metadata,k:typeof vault,id:()=>string,check:()=>Promise<void>)=>{apply(h:RotationHead,r:Uint8Array):Promise<void>}}>('../harmony/entry/src/main/ets/services/relay/S3RotationImportService.ets').S3RotationImportService;
    const service=new Service(metadata,vault,()=>nextId,async()=>{}),root=new Uint8Array(bytes(v.keys.root));
    await expect(service.apply(v.head,root)).rejects.toThrow('spaceKey');expect(raw).toBe(original);expect(saved.size).toBe(1);
    failReadback=false;failCommit=true;
    await expect(service.apply(v.head,root)).rejects.toThrow('stale');expect(raw).toBe(original);expect(saved.size).toBe(1);
    failCommit=false;await service.apply(v.head,root);
    expect(JSON.parse(raw).generation).toBe(2);expect(JSON.parse(raw).joinedSpace.keyVersion).toBe(2);
    expect(JSON.parse(raw).joinedSpace.keyRef).toBe(`huks://eggclip/space-key/${nextId}/v1`);expect(saved.has(oldRef)).toBe(true);
    expect(raw).not.toContain(v.keys.root);await expect(service.apply(v.head,root)).rejects.toThrow('rollback');
  });
  it('verifies head and exact recovery signature and decrypts recipient-only packet',async()=>{
    expect(await rotation.head(JSON.stringify(v.head),v.head.spaceId,v.owner,1,null)).toEqual(v.head);
    expect(await rotation.register(v.head,v.client,v.keys.clientSeed,v.keys.clientPrivate)).toEqual(v.registration);
    expect(Buffer.from(await rotation.open(JSON.stringify(v.packet),v.head,v.owner,v.registration,v.keys.clientPrivate)).toString('base64url')).toBe(v.keys.root);
  });
  it('rejects rollback, owner substitution, tampering, wrong recipient, and unknown fields',async()=>{
    await expect(rotation.head(JSON.stringify(v.head),v.head.spaceId,v.owner,3,null)).rejects.toThrow('rollback');
    await expect(rotation.head(JSON.stringify(v.head),v.head.spaceId,v.client,1,null)).rejects.toThrow();
    for(const packet of [{...v.packet,extra:true},{...v.packet,keyVersion:1},{...v.packet,tag:Buffer.alloc(16).toString('base64url')},{...v.packet,recipientKey:v.packet.ephemeralKey}])
      await expect(rotation.open(JSON.stringify(packet),v.head,v.owner,v.registration,v.keys.clientPrivate)).rejects.toThrow();
    await expect(rotation.open(JSON.stringify(v.packet),v.head,v.owner,v.registration,v.keys.ephemeralPrivate)).rejects.toThrow('target');
  });
  it('registers while owner is offline, retries storage failure, imports once packet arrives, and blocks missing head',async()=>{
    let cache:string|null=null;const objects=new Map<string,string>();const headPath=`spaces/${v.head.spaceId}/head.json`;
    objects.set(headPath,JSON.stringify(v.head));
    const store:HeadStore={async read(){return cache;},async compareAndSet(old,next){expect(old).toBe(cache);cache=next;}};
    const transport:RotationTransport={async get(path){const wire=objects.get(path);return wire===undefined?null:{wire,etag:'etag'};},async put(path,wire,etag){expect(etag!==null).toBe(objects.has(path));objects.set(path,wire);}};
    let imports=0,fail=true;
    const run=()=>rotationRefresh(rotation,store,transport,v.head.spaceId,1,v.owner,v.client,v.keys.clientSeed,async()=>v.keys.clientPrivate,async(head,root)=>{
      expect(head).toEqual(v.head);expect(Buffer.from(root).toString('base64url')).toBe(v.keys.root);if(fail)throw new Error('spaceKey');imports++;
    });
    await expect(run()).rejects.toThrow('keyPending');expect(imports).toBe(0);
    expect(JSON.parse(objects.get(`spaces/${v.head.spaceId}/v2/recovery/${v.client.deviceId}.json`)!)).toEqual(v.registration);
    objects.set(`spaces/${v.head.spaceId}/v2/keys/${v.client.deviceId}/${v.registration.recipientKey}.json`,JSON.stringify(v.packet));
    await expect(run()).rejects.toThrow('spaceKey');expect(imports).toBe(0);fail=false;
    await expect(run()).rejects.toThrow('keyUpdated');expect(imports).toBe(1);
    await rotationRefresh(rotation,store,transport,v.head.spaceId,2,v.owner,v.client,v.keys.clientSeed,async()=>{throw new Error('must not use recovery');},async()=>{throw new Error('must not import');});
    objects.delete(headPath);await expect(run()).rejects.toThrow('membershipMissing');
  });
  it('persists a revoked head without registering or uploading any recovery material',async()=>{
    const head={...v.head,members:[v.owner]};
    head.signature=await crypto.sign(v.keys.ownerSeed,JSON.stringify(['eggclip-relay-members-v1',head.spaceId,head.keyVersion,head.ownerId,head.revision,head.members.map(p=>[p.deviceId,p.identity])]));
    let cache:string|null=null;
    await expect(rotationRefresh(rotation,{async read(){return cache;},async compareAndSet(_,next){cache=next;}},
      {async get(){return {wire:JSON.stringify(head),etag:'tag'};},async put(){throw new Error('must not upload');}},head.spaceId,1,v.owner,v.client,v.keys.clientSeed,
      async()=>{throw new Error('must not access vault');},async()=>{throw new Error('must not import');})).rejects.toThrow('revoked');
    expect(cache).toBe(JSON.stringify(head));
  });
});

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

type HttpRequest = { url: string; method: string; headers: { name: string; value: string }[]; body: Uint8Array };
type HttpResponse = { status: number; etag: string | null; body: Uint8Array };
type Http = { send(request: HttpRequest): Promise<HttpResponse> };
type Transport = { submit(i: Invitation, r: Request): Promise<void>; receive(i: Invitation, r: Request): Promise<Response | null> };
const transportCore = load<{
  S3BootstrapTransport: new (http: Http, protocol: Protocol, clock: () => number) => Transport;
  invitationString(i: Invitation, now: number): string;
  parseInvitationString(value: string, now: number): Invitation;
}>('../harmony/entry/src/main/ets/services/relay/S3BootstrapTransport.ets');
type Identity = { deviceId: string; publicKey: string; privateKeyRef: string };
type Random = { bytes(length: number): Promise<Uint8Array>; uuid(): string };
type Owner = { invitationString(): string; pollRequest(): Promise<Request | null>; confirmation(r: Request): Promise<{ code: string; binding: string }>;
  approveAndDeliver(r: Request, binding: string, generation: number): Promise<void>; cancel(): Promise<void>; cleanup(): Promise<void> };
type Joining = { submit(): Promise<void>; confirmationCode(): Promise<string>; pollGrant(): Promise<Grant | null>; pollAndImport(): Promise<string | null> };
const flow = load<{
  S3OwnerEnrollment: { start(grant: Grant, spaceId: string, identity: Identity, generation: number, store: LedgerStore, client: unknown,
    provider: typeof crypto, random: Random, clock: () => number): Promise<Owner> };
  S3JoiningEnrollment: {
    fromString(value: string, identity: Identity, provider: typeof crypto, random: Random, transport: Transport, clock: () => number): Promise<Joining>;
    forImport(value: string, identity: Identity, provider: typeof crypto, random: Random, transport: Transport, clock: () => number, importer: Importer): Promise<Joining>;
  };
}>('../harmony/entry/src/main/ets/services/relay/S3EnrollmentService.ets');
const { S3RelayClient: RelayClient } = load<{ S3RelayClient: new (...args: unknown[]) => unknown }>('../harmony/entry/src/main/ets/services/relay/S3RelayClient.ets');
const random: Random = { async bytes(n) { return new Uint8Array(randomBytes(n)); }, uuid: randomUUID };

describe('actual ArkTS invitation-string enrollment flow', () => {
  it('exchanges requests and encrypted delivery without joiner credentials, and retries the same ciphertext', async () => {
    const objects = new Map<string, Uint8Array>();
    const seen: HttpRequest[] = [];
    let failResponse = false;
    const http: Http = { async send(req) {
      seen.push(req);
      const target = new URL(req.url);
      const key = target.pathname;
      const signed = req.headers.some((h) => h.name === 'authorization');
      if (!signed) {
        expect(target.searchParams.has('X-Amz-Signature')).toBe(true);
        expect(req.method === 'PUT' ? key.endsWith('/request') : key.endsWith('/response')).toBe(true);
      }
      if (req.method === 'PUT') {
        if (req.headers.some((h) => h.name === 'if-none-match') && objects.has(key)) return { status: 412, etag: null, body: new Uint8Array() };
        objects.set(key, req.body.slice());
        if (failResponse && key.endsWith('/response')) { failResponse = false; throw new Error('synthetic lost response'); }
        return { status: 200, etag: null, body: new Uint8Array() };
      }
      if (req.method === 'DELETE') { objects.delete(key); return { status: 204, etag: null, body: new Uint8Array() }; }
      return { status: objects.has(key) ? 200 : 404, etag: null, body: objects.get(key)?.slice() ?? new Uint8Array() };
    } };
    const f = ledgerFixture();
    const client = new RelayClient(vector.grant.config, { accessKey: vector.grant.accessKey, secretKey: vector.grant.secretKey }, crypto, http, {});
    const owner = await flow.S3OwnerEnrollment.start(vector.grant, i.spaceId, { deviceId: i.ownerId, publicKey: i.ownerIdentity, privateKeyRef: vector.keys.ownerSeed },
      1, f.store, client, crypto, random, f.clock);
    expect(await owner.pollRequest()).toBeNull();
    const uri = owner.invitationString();
    expect(uri.startsWith('eggclip-s3://join/')).toBe(true);
    const invite = transportCore.parseInvitationString(uri, now);
    expect(invite.requestUrl).toContain('syntheticAK');
    expect(JSON.stringify(invite)).not.toContain(vector.grant.secretKey);
    expect(JSON.stringify(invite)).not.toContain(vector.grant.spaceKey);
    const transport = new transportCore.S3BootstrapTransport(http, protocol, f.clock);
    const storage = importFixture();
    const joiner = await flow.S3JoiningEnrollment.forImport(uri, { deviceId: r.clientId, publicKey: r.clientIdentity, privateKeyRef: vector.keys.clientSeed }, crypto, random, transport, f.clock, storage.service());
    await joiner.submit();
    await expect(joiner.submit()).rejects.toThrow('conflict');
    expect(await joiner.pollGrant()).toBeNull();
    const request = (await owner.pollRequest())!;
    const approval = await owner.confirmation(request);
    expect(approval.code).toBe(await joiner.confirmationCode());
    await expect(owner.approveAndDeliver(request, '', 1)).rejects.toThrow('confirmation');
    failResponse = true;
    await expect(owner.approveAndDeliver(request, approval.binding, 1)).rejects.toThrow('network');
    await owner.approveAndDeliver(request, approval.binding, 1);
    const deliveries = seen.filter((req) => req.method === 'PUT' && new URL(req.url).pathname.endsWith('/response'));
    expect(deliveries).toHaveLength(2);
    expect(deliveries[0].body).toEqual(deliveries[1].body);
    expect(await joiner.pollAndImport()).toBe('imported');
    expect(await storage.service().restore()).toMatchObject({ spaceId: i.spaceId, ownerId: i.ownerId, deviceId: r.clientId });
    expect(await joiner.pollAndImport()).toBe('alreadyImported');
    for (const object of objects.values()) expect(Buffer.from(object).toString('utf8')).not.toContain(vector.grant.secretKey);
    await expect(owner.cancel()).rejects.toThrow('consumed');
    await owner.cleanup(); expect(objects.size).toBe(0);
  });
  it('rejects redirects, oversize bodies and responses arriving after expiry', async () => {
    const f = ledgerFixture(); let status = 302; let body = new Uint8Array();
    const http: Http = { async send() { return { status, etag: null, body }; } };
    const transport = new transportCore.S3BootstrapTransport(http, protocol, f.clock);
    await expect(transport.receive(i, r)).rejects.toThrow('redirect');
    status = 200; body = new Uint8Array(8193);
    await expect(transport.receive(i, r)).rejects.toThrow('tooLarge');
    const slow: Http = { async send() { f.control.now = i.expiresAt; return { status: 404, etag: null, body: new Uint8Array() }; } };
    await expect(new transportCore.S3BootstrapTransport(slow, protocol, f.clock).receive(i, r)).rejects.toThrow('expired');
  });
});

type Pair = { accessKey: string; secretKey: string };
type ImportMetadata = { read(): Promise<string | null>; compareAndSet(previous: string | null, next: string): Promise<void> };
type ImportVault = { read(ref: string): Promise<Pair | null>; write(ref: string, pair: Pair): Promise<void>; remove(ref: string): Promise<void> };
type KeyVault = { write(ref: string, key: Uint8Array): Promise<void>; verify(ref: string, expected: Uint8Array | null): Promise<void>; remove(ref: string): Promise<void> };
type Ticket = { raw: string | null; generation: number };
type Joined = { spaceId: string; keyRef: string; keyVersion: number; invitationId: string };
type Importer = { capture(): Promise<Ticket>; restore(): Promise<Joined | null>;
  apply(ticket: Ticket, i: Invitation, r: Request, grant: Grant, protocol: Protocol, clock: () => number): Promise<string> };
const { S3JoinedImportService } = load<{ S3JoinedImportService: new (metadata: ImportMetadata, vault: ImportVault, keys: KeyVault, uuid: () => string) => Importer }>('../harmony/entry/src/main/ets/services/relay/S3JoinedImportService.ets');
function importFixture() {
  let raw: string | null = null;
  const pairs = new Map<string, Pair>(), keys = new Map<string, Uint8Array>();
  const faults = { commit: false, key: false, verify: false, credential: false, cleanup: false, race: false };
  const metadata: ImportMetadata = { async read() { return raw; }, async compareAndSet(previous, next) {
    if (faults.commit) throw new Error('storage');
    if (faults.race) raw = JSON.stringify({ generation: 1, enabled: false, config: null, credentialRef: null });
    if (raw !== previous) throw new Error('stale'); raw = next;
  } };
  const vault: ImportVault = { async read(ref) { return pairs.get(ref) ?? null; }, async write(ref, pair) {
    if (faults.credential) throw new Error('credentials'); pairs.set(ref, { ...pair });
  }, async remove(ref) { if (faults.cleanup) throw new Error('cleanup'); pairs.delete(ref); } };
  const keyVault: KeyVault = { async write(ref, key) { if (faults.key) throw new Error('spaceKey'); keys.set(ref, key.slice()); },
    async verify(ref, expected) { if (faults.verify || !keys.has(ref) || (expected !== null && !Buffer.from(keys.get(ref)!).equals(expected))) throw new Error('spaceKey'); },
    async remove(ref) { if (faults.cleanup) throw new Error('cleanup'); keys.delete(ref); } };
  return { service: () => new S3JoinedImportService(metadata, vault, keyVault, randomUUID), faults, pairs, keys,
    raw: () => raw, replace: (next: string) => { raw = next; }, metadata, vault };
}
describe('actual ArkTS durable joined-space import', () => {
  it('restores from a new instance, excludes secrets and handles duplicate delivery without enabling a disabled relay', async () => {
    const f = importFixture(), ticket = await f.service().capture();
    expect(await f.service().apply(ticket, i,r,vector.grant,protocol,() => now)).toBe('imported');
    for (const secret of [vector.grant.secretKey, vector.grant.spaceKey, i.secret, i.requestUrl]) expect(f.raw()).not.toContain(secret);
    const restored = await f.service().restore(); expect(restored).toMatchObject({ spaceId: i.spaceId, keyVersion: vector.grant.keyVersion });
    const settings = load<{ S3SettingsService: new (metadata: ImportMetadata, vault: ImportVault, probe: { run(): Promise<void> }, uuid: () => string) => { disable(generation: number): Promise<unknown>; load(): Promise<unknown> } }>('../harmony/entry/src/main/ets/services/relay/S3SettingsService.ets');
    const service = new settings.S3SettingsService(f.metadata, f.vault, { async run() {} }, randomUUID);
    await service.disable(1); const disabled = f.raw();
    expect(await f.service().apply(ticket,i,r,vector.grant,protocol,() => now)).toBe('alreadyImported');
    expect(f.raw()).toBe(disabled); expect(f.keys.size).toBe(1); expect(f.pairs.size).toBe(1);
    expect(await service.load()).toMatchObject({ enabled: false, credentialsConfigured: true });
    f.keys.delete(restored!.keyRef);
    await expect(f.service().restore()).rejects.toThrow('spaceKey'); expect(f.raw()).toBe(disabled);
  });
  it.each(['credential', 'key', 'verify', 'commit', 'race'] as const)('rolls back only staged secrets on %s failure', async (fault) => {
    const f = importFixture(), ticket = await f.service().capture(); f.faults[fault] = true;
    f.keys.set('old-unrelated-key', new Uint8Array(32));
    await expect(f.service().apply(ticket,i,r,vector.grant,protocol,() => now)).rejects.toThrow();
    expect([...f.keys.keys()]).toEqual(['old-unrelated-key']); expect(f.pairs.size).toBe(0);
    if (fault === 'race') expect(JSON.parse(f.raw()!).generation).toBe(1); else expect(f.raw()).toBeNull();
  });
  it('rejects expiry during staging, and cannot rebase a ticket after settings replacement', async () => {
    const f = importFixture(), ticket = await f.service().capture(); let calls = 0;
    await expect(f.service().apply(ticket,i,r,vector.grant,protocol,() => calls++ === 0 ? now : i.expiresAt)).rejects.toThrow('expired');
    expect(f.raw()).toBeNull(); expect(f.keys.size + f.pairs.size).toBe(0);
    f.replace(JSON.stringify({ generation: 1, enabled: false, config: null, credentialRef: null }));
    await expect(f.service().apply(ticket,i,r,vector.grant,protocol,() => now)).rejects.toThrow('stale');
  });
  it('rejects a second request binding for the consumed invitation', async () => {
    const f = importFixture(), ticket = await f.service().capture();
    await f.service().apply(ticket,i,r,vector.grant,protocol,() => now);
    const second = await protocol.signRequest(i, { ...r, nonce: randomBytes(32).toString('base64url') }, vector.keys.clientSeed, now);
    await expect(f.service().apply(ticket,i,second,vector.grant,protocol,() => now)).rejects.toThrow('consumed');
    expect(f.keys.size).toBe(1);
  });
  it('preserves a previous configuration on failure and does not roll back a committed import when cleanup fails', async () => {
    const f = importFixture();
    const ref = `eggclip.s3.${randomUUID()}`;
    const previous = JSON.stringify({ generation: 5, enabled: false, config: vector.grant.config, credentialRef: ref });
    f.replace(previous); f.pairs.set(ref, { accessKey: 'oldAK', secretKey: 'oldSK' });
    const ticket = await f.service().capture(); f.faults.verify = true;
    await expect(f.service().apply(ticket,i,r,vector.grant,protocol,() => now)).rejects.toThrow('spaceKey');
    expect(f.raw()).toBe(previous); expect(f.pairs.get(ref)?.secretKey).toBe('oldSK'); expect(f.keys.size).toBe(0);
    f.faults.verify = false; f.faults.cleanup = true;
    expect(await f.service().apply(ticket,i,r,vector.grant,protocol,() => now)).toBe('imported');
    expect(await f.service().restore()).toMatchObject({ spaceId: i.spaceId });
    expect(JSON.parse(f.raw()!).credentialRef).not.toBe(ref);
  });
});

type JoinSnapshot = { phase: string; code: string; expiresAt: number; error: string };
type JoinSession = { expiresAt(): number; confirmationCode(): Promise<string>; submit(): Promise<void>; pollAndImport(): Promise<string | null> };
type JoinController = { run(action: string, input?: string): Promise<JoinSnapshot>; dispose(): void };
const { S3JoinController } = load<{ S3JoinController: new (factory: (value: string) => Promise<JoinSession>, clock: () => number) => JoinController }>('../harmony/entry/src/main/ets/services/relay/S3JoinController.ets');
describe('actual Harmony join controller', () => {
  it('requires an explicit request, handles ambiguous retry and finishes only after import', async () => {
    let sent = 0, poll = 0, ready = false, time = 1;
    const controller = new S3JoinController(async () => ({ expiresAt: () => 100, confirmationCode: async () => '123456',
      submit: async () => { sent++; throw new Error('conflict'); }, pollAndImport: async () => { poll++; return ready ? 'imported' : null; } }), () => time);
    expect(await controller.run('join','private')).toMatchObject({ phase: 'review', code: '123456' });
    await controller.run('poll'); expect(sent + poll).toBe(0);
    expect(await controller.run('confirm')).toMatchObject({ phase: 'receiving' });
    expect(await controller.run('poll')).toMatchObject({ phase: 'receiving' });
    ready = true; expect(await controller.run('poll')).toMatchObject({ phase: 'joined' });
    time = 200; expect(await controller.run('poll')).toMatchObject({ phase: 'joined', error: '' });
    expect(await controller.run('cancel')).toMatchObject({ phase: '', code: '' });
  });
  it('drops late callbacks after disposal, rejects expiry and masks unexpected exceptions', async () => {
    let release!: () => void;
    const session: JoinSession = { expiresAt: () => 100, confirmationCode: async () => '123456', submit: async () => {}, pollAndImport: async () => null };
    const controller = new S3JoinController(async () => { await new Promise<void>(r => { release = r; }); return session; }, () => 1);
    const pending = controller.run('join', 'private'); controller.dispose(); release();
    expect(await pending).toMatchObject({ phase: '', code: '' });
    const expired = new S3JoinController(async () => session, () => 200);
    await expired.run('join'); expect(await expired.run('confirm')).toMatchObject({ error: 'expired', phase: 'review' });
    const broken = new S3JoinController(async () => { throw new Error('secret URL'); }, () => 1);
    expect(await broken.run('join')).toMatchObject({ error: 'initialization', phase: '' });
  });
  it('distinguishes local preparation and confirmation failures from network requests',async()=>{
    for (const reason of ['settingsRead','identityRead','identityKey','random','keyAgreement','signing','requestProof']) {
      const controller=new S3JoinController(async()=>{throw new Error(reason);},()=>1);
      expect(await controller.run('join')).toMatchObject({phase:'',error:reason});
    }
    const preparation=new S3JoinController(async()=>{throw new Error('crypto');},()=>1);
    expect(await preparation.run('join')).toMatchObject({error:'initialization'});
    let submitted=0;
    const confirmation=new S3JoinController(async()=>({expiresAt:()=>100,confirmationCode:async()=>{throw new Error('crypto');},
      submit:async()=>{submitted++;},pollAndImport:async()=>null}),()=>1);
    expect(await confirmation.run('join')).toMatchObject({phase:'',error:'confirmation'});expect(submitted).toBe(0);
    const network=new S3JoinController(async()=>({expiresAt:()=>100,confirmationCode:async()=>'123456',
      submit:async()=>{throw new Error('private SDK diagnostic');},pollAndImport:async()=>null}),()=>1);
    await network.run('join');expect(await network.run('confirm')).toMatchObject({phase:'review',error:'network'});
  });
  it('preserves safe space-key failure stages after encrypted delivery and never reports joined',async()=>{
    for(const stage of ['spaceKeyImport','spaceKeyImportAes','spaceKeyImportHmac','spaceKeyRandom','spaceKeyEncrypt',
      'spaceKeyDecrypt','spaceKeyMac','spaceKeyReadback','spaceKeyMacMatch']) {
      const controller=new S3JoinController(async()=>({expiresAt:()=>100,confirmationCode:async()=>'123456',
        submit:async()=>{},pollAndImport:async()=>{throw new Error(stage);}}),()=>1);
      await controller.run('join');await controller.run('confirm');
      expect(await controller.run('poll')).toMatchObject({phase:'receiving',error:stage});
    }
  });
});
