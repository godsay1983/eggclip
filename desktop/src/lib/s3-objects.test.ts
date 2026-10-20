import { describe, it, expect } from 'vitest';
import { createHash, createHmac, createPrivateKey, createPublicKey, sign, verify, createCipheriv, createDecipheriv } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import ts from 'typescript';
import vector from '../../../protocol/test-vectors/s3/objects.json';
import schema from '../../../protocol/s3/objects.schema.json';
import scopeVector from '../../../protocol/test-vectors/s3/transfer-scope.json';
import membershipVector from '../../../protocol/test-vectors/s3/membership.json';
import membershipSchema from '../../../protocol/s3/membership.schema.json';

type Member = typeof membershipVector.owner;
type Roster = typeof membershipVector.membership;
type MemberStore={read():Promise<string|null>;compareAndSet(old:string|null,next:string):Promise<void>};
type MemberTransport={get(path:string):Promise<{wire:string;etag:string}|null>;put(path:string,wire:string,etag:string|null):Promise<void>};
type MembershipService={
  open(wire:string,space:string,version:number,owner:Member):Promise<Roster>;
  cached(s:MemberStore,space:string,version:number,owner:Member,local:Member):Promise<Member[]>;
  refresh(t:MemberTransport,s:MemberStore,space:string,version:number,owner:Member,local:Member):Promise<Member[]>;
};

type Header = typeof vector.event.header;
type Sealed = typeof vector.event;
type Event = typeof vector.eventData;
type Index = typeof vector.indexData;
type Ack = typeof vector.ackData;
type Context = Pick<Header,'kind'|'spaceId'|'keyVersion'|'deviceId'|'objectId'> & {identity:string};
type Checkpoint = {path:string;revision:number;signature:string};
type JournalState = {outbox:{event:string;index:{wire:string;etag:string|null}|null}[];seen:unknown[];latest:string|null;history:string[];acknowledgements:unknown[];receipts:string[];checkpoints:unknown[];publishedSeq:number;expiredEvents?:string[]};
const cache = new Map<string, unknown>();
// Module loader is shared by wire, context and native-storage contract tests.
function load<T>(file:string):T {
  const path=resolve(file); if(cache.has(path)) return cache.get(path) as T;
  const exports:Record<string,unknown>={}; cache.set(path,exports);
  const js=ts.transpileModule(readFileSync(path,'utf8'),{compilerOptions:{module:ts.ModuleKind.CommonJS,target:ts.ScriptTarget.ES2020}}).outputText;
  new Function('exports','require',js)(exports,(id:string) => {
    if(id==='@ohos.security.cryptoFramework') return {};
    if(!id.startsWith('.')) throw new Error('Unexpected SDK dependency');
    return load(resolve(dirname(path),id+'.ets'));
  }); return exports as T;
}
const bytes=(v:string)=>Buffer.from(v,'base64url');
const key=(v:string,privatePart:boolean)=>privatePart ?
  createPrivateKey({format:'der',type:'pkcs8',key:Buffer.concat([Buffer.from('302e020100300506032b657004220420','hex'),bytes(v)])}) :
  createPublicKey({format:'der',type:'spki',key:Buffer.concat([Buffer.from('302a300506032b6570032100','hex'),bytes(v)])});
let nonce=vector.event.nonce;
const crypto={
  async rootMac(ref:string,m:Uint8Array) { return new Uint8Array(createHmac('sha256',bytes(ref)).update(m).digest()); },
  async hmac(k:Uint8Array,m:Uint8Array) { return new Uint8Array(createHmac('sha256',k).update(m).digest()); },
  async randomNonce() { return nonce; },
  async sign(ref:string,m:string) { return sign(null,Buffer.from(m),key(ref,true)).toString('base64url'); },
  async verify(ref:string,m:string,s:string) { return verify(null,Buffer.from(m),key(ref,false),bytes(s)); },
  async encrypt(k:Uint8Array,n:string,aad:string,text:string) {
    const c=createCipheriv('aes-256-gcm',k,bytes(n)); c.setAAD(Buffer.from(aad));
    return {body:Buffer.concat([c.update(text,'utf8'),c.final()]).toString('base64url'),tag:c.getAuthTag().toString('base64url')};
  },
  async decrypt(k:Uint8Array,n:string,aad:string,body:string,tag:string) {
    const c=createDecipheriv('aes-256-gcm',k,bytes(n)); c.setAAD(Buffer.from(aad)); c.setAuthTag(bytes(tag));
    return new TextDecoder('utf8',{fatal:true}).decode(Buffer.concat([c.update(bytes(body)),c.final()]));
  }
};
type Protocol = {
  eventData(h:Header,text:string,counter:number,ref:string):Promise<Event>;
  sealEvent(h:Header,text:string,counter:number,ref:string,id:string):Promise<Sealed>;
  sealIndex(h:Header,d:Index,ref:string,id:string):Promise<Sealed>;
  sealAck(h:Header,d:Ack,ref:string,id:string):Promise<Sealed>;
  openEvent(w:string,c:Context,ref:string,now:number):Promise<{object:Sealed;data:Event}>;
  openIndex(w:string,c:Context,ref:string,now:number):Promise<{object:Sealed;data:Index}>;
  openAck(w:string,c:Context,ref:string,now:number,previous:number,published:number):Promise<{object:Sealed;data:Ack}>;
};
const core=load<{
  S3ObjectProtocol:new (c:typeof crypto)=>Protocol;
  parseObject(w:string):Sealed; objectPath(h:Header):string; eventText(d:Event):string;
  validateIndex(h:Header,d:Index):void;
  nextCheckpoint(v:Sealed,p:Checkpoint|null):Checkpoint;
}>('../harmony/entry/src/main/ets/services/relay/S3ObjectProtocol.ets');
const p=new core.S3ObjectProtocol(crypto),root=vector.root,id=vector.seed,now=vector.event.header.createdAt;
const wire=JSON.stringify;
function context(v:Sealed):Context { const h=v.header; return {kind:h.kind,spaceId:h.spaceId,keyVersion:h.keyVersion,deviceId:h.deviceId,objectId:h.objectId,identity:vector.identity}; }
describe('S3-05 actual ArkTS / Rust / independent Node shared objects',()=>{
  it('keeps schema field contracts and generated native vectors in sync',()=>{
    for(const kind of ['event','index','ack'] as const) {
      expect(Object.keys(vector[kind])).toEqual(schema.required);
      expect(Object.keys(vector[kind].header)).toEqual(schema.$defs.header.required);
    }
    expect(Object.keys(vector.eventData)).toEqual(schema.$defs.eventData.required);
    expect(Object.keys(vector.indexData)).toEqual(schema.$defs.indexData.required);
    expect(Object.keys(vector.ackData)).toEqual(schema.$defs.ackData.required);
    const source=readFileSync('../harmony/entry/src/ohosTest/ets/test/S3ObjectVector.ets','utf8');
    for(const kind of ['event','index','ack'] as const) expect(source).toContain(JSON.stringify(wire(vector[kind])));
  });
  it('matches exact event ciphertext, MAC, signature and Unicode plaintext',async()=>{
    nonce=vector.event.nonce;
    expect(await p.eventData(vector.event.header,vector.text,3,root)).toEqual(vector.eventData);
    expect(await p.sealEvent(vector.event.header,vector.text,3,root,id)).toEqual(vector.event);
    const opened=await p.openEvent(wire(vector.event),context(vector.event),root,now);
    expect(opened.data).toEqual(vector.eventData); expect(core.eventText(opened.data)).toBe(vector.text);
  });
  it('matches independently signed/encrypted index and ACK',async()=>{
    nonce=vector.index.nonce;
    expect(await p.sealIndex(vector.index.header,vector.indexData,root,id)).toEqual(vector.index);
    expect((await p.openIndex(wire(vector.index),context(vector.index),root,now)).data).toEqual(vector.indexData);
    nonce=vector.ack.nonce;
    expect(await p.sealAck(vector.ack.header,vector.ackData,root,id)).toEqual(vector.ack);
    expect((await p.openAck(wire(vector.ack),context(vector.ack),root,now,0,2)).data).toEqual(vector.ackData);
  });
  it.each(['nonce','body','tag','signature'] as const)('rejects %s tampering',async field=>{
    const o=structuredClone(vector.event); o[field]=(o[field][0]==='A'?'B':'A')+o[field].slice(1);
    await expect(p.openEvent(wire(o),context(o),root,now)).rejects.toThrow();
  });
  it('rejects wrong keys, identity substitution, scope and key epoch changes',async()=>{
    const o=vector.event,c=context(o);
    await expect(p.openEvent(wire(o),c,vector.seed,now)).rejects.toThrow('crypto');
    await expect(p.openEvent(wire(o),{...c,identity:root},root,now)).rejects.toThrow();
    for(const override of [{keyVersion:2},{spaceId:vector.ack.header.objectId},{deviceId:vector.ack.header.objectId},{objectId:vector.ack.header.objectId}]) {
      await expect(p.openEvent(wire(o),{...c,...override},root,now)).rejects.toThrow('target');
    }
    await expect(p.openEvent(wire({...o,header:{...o.header,revision:3}}),c,root,now)).rejects.toThrow('signature');
  });
  it('rejects malformed envelopes, numeric aliases, future versions and TTL',async()=>{
    const o=vector.event,c=context(o);
    for(const w of [' '+wire(o),wire(o).replace('"revision":2','"revision":2,"revision":2'),wire(o).replace('"revision":2','"revision":2.0'),wire({...o,extra:true}),' '.repeat(524289)]) {
      expect(()=>core.parseObject(w)).toThrow();
    }
    expect(()=>core.parseObject(wire({...o,header:{...o.header,relayVersion:2}}))).toThrow('version');
    await expect(p.openEvent(wire(o),c,root,o.header.expiresAt)).rejects.toThrow('expired');
    await expect(p.openEvent(wire(o),c,root,now-300001)).rejects.toThrow('future');
  });
  it('bounds decoded text, rejects unpaired surrogates and accepts 256 KiB control text',async()=>{
    const h=vector.event.header;
    nonce=vector.event.nonce;
    for(const text of ['', 'a'.repeat(262145), '\ud800']) await expect(p.sealEvent(h,text,3,root,id)).rejects.toThrow();
    const sealed=await p.sealEvent(h,'\0'.repeat(262144),3,root,id);
    expect(wire(sealed).length).toBeLessThan(524288);
    expect(core.eventText((await p.openEvent(wire(sealed),context(sealed),root,now)).data)).toHaveLength(262144);
    expect(()=>core.eventText({...vector.eventData,textBase64:'_w'})).toThrow();
  });
  it('rejects oversized, unordered, repeated and wrong-page indexes',()=>{
    const h=vector.index.header,e=vector.indexData.entries[0];
    for(const entries of [[e,e],[{...e,seq:129}],[{...e,seq:0}],Array(129).fill(e),[{...e,eventId:'../other'}]]) expect(()=>core.validateIndex(h,{entries})).toThrow();
    expect(()=>core.objectPath({...h,objectId:'00'})).toThrow();
    expect(()=>core.objectPath({...h,objectId:'../0'})).toThrow();
  });
  it('rejects known rollback/equivocation and impossible or regressing ACKs',async()=>{
    const o=(await p.openIndex(wire(vector.index),context(vector.index),root,now)).object;
    const old=core.nextCheckpoint(o,null); expect(core.nextCheckpoint(o,old)).toEqual(old);
    nonce=vector.index.nonce;
    const rollback=await p.sealIndex({...o.header,revision:3},vector.indexData,root,id);
    expect(()=>core.nextCheckpoint(rollback,old)).toThrow('rollback');
    const fork=await p.sealIndex(o.header,{entries:[]},root,id);
    expect(()=>core.nextCheckpoint(fork,old)).toThrow('equivocation');
    for(const [previous,published] of [[3,10],[0,1]]) await expect(p.openAck(wire(vector.ack),context(vector.ack),root,now,previous,published)).rejects.toThrow('rollback');
    for(const data of [{fromSeq:0,throughSeq:2},{fromSeq:3,throughSeq:2}]) await expect(p.sealAck(vector.ack.header,data,root,id)).rejects.toThrow();
    const later=await p.sealAck({...vector.ack.header,revision:6},{fromSeq:9,throughSeq:10},root,id);
    expect((await p.openAck(wire(later),context(later),root,now,2,10)).data.fromSeq).toBe(9);
  });
  it('separates device and epoch cipher keys while preserving space content deduplication',async()=>{
    nonce=vector.event.nonce;
    const h=vector.event.header;
    const other=await p.sealEvent({...h,deviceId:vector.ack.header.objectId},vector.text,3,root,id);
    const data=(await p.openEvent(wire(other),context(other),root,now)).data;
    expect(data.contentMac).toBe(vector.eventData.contentMac); expect(other.body).not.toBe(vector.event.body);
    const epoch=await p.eventData({...h,keyVersion:2},vector.text,3,root);
    expect(epoch.contentMac).not.toBe(data.contentMac);
  });
});

type Transfer = {
  retireExpired(now:number):Promise<void>;
  enqueue(v:Sealed,now:number,limit?:number,cutoff?:number):Promise<void>;uploadOne(now:number):Promise<boolean>;
  receivePage(device:string,identity:string,page:number,now:number,history:number):Promise<number>;
  flushAck(now:number):Promise<boolean>;receiveAck(device:string,identity:string,now:number):Promise<boolean>;
};
const errors=load<{JoinError:new (code:string)=>Error}>('../harmony/entry/src/main/ets/services/relay/S3BootstrapProtocol.ets');
class JournalMemory {
  value:string|null=null; fail=false;
  async read(){return this.value;}
  async compareAndSet(old:string|null,next:string){if(this.fail)throw new errors.JoinError('storage');if(this.value!==old)throw new errors.JoinError('stale');this.value=next;}
  state():JournalState {return JSON.parse(this.value!) as JournalState;}
}
class ObjectMemory {
  values=new Map<string,{wire:string;etag:string}>(); counter=0; lose=false; offline=false;
  async get(path:string){return this.values.get(path)??null;}
  async put(path:string,w:string,etag:string|null){
    if(this.offline)throw new errors.JoinError('network');
    if((this.values.get(path)?.etag??null)!==etag)throw new errors.JoinError('conflict');
    this.values.set(path,{wire:w,etag:`"${++this.counter}"`});
    if(this.lose){this.lose=false;throw new errors.JoinError('network');}
  }
}
const transferCore=load<{S3TransferService:new (store:JournalMemory,network:ObjectMemory,p:Protocol,local:{spaceId:string;keyVersion:number;deviceId:string;publicKey:string;identityRef:string;rootRef:string})=>Transfer}>('../harmony/entry/src/main/ets/services/sync/S3TransferService.ets');
const otherId=vector.ack.header.objectId;
const otherSeed=Buffer.alloc(32,12).toString('base64url');
const otherPublic=createPublicKey(key(otherSeed,true)).export({format:'der',type:'spki'}).subarray(-32).toString('base64url');
function transfer(store:JournalMemory,network:ObjectMemory,other=false){return new transferCore.S3TransferService(store,network,p,{
  spaceId:vector.event.header.spaceId,keyVersion:1,deviceId:other?otherId:vector.event.header.deviceId,
  publicKey:other?otherPublic:vector.identity,identityRef:other?otherSeed:id,rootRef:root
});}
type RelayScope=typeof scopeVector.scope;
type SettingsMemory={value:string|null;read():Promise<string|null>;compareAndSet(old:string|null,next:string):Promise<void>};
type LocalTransferIdentity={deviceId:string;publicKey:string;identityRef:string};
type RestoredContext={namespace:string;scope:RelayScope;peers:{deviceId:string;identity:string}[];ensureCurrent(m:SettingsMemory):Promise<void>};
type ScopeHash={sha256(bytes:Uint8Array):Promise<Uint8Array>};
type ContextKeys={verify(ref:string,expected:Uint8Array|null):Promise<void>;write(ref:string,bytes:Uint8Array):Promise<void>;remove(ref:string):Promise<void>};
type ContextVault={read(ref:string):Promise<{accessKey:string;secretKey:string}|null>;write(ref:string,pair:{accessKey:string;secretKey:string}):Promise<void>;remove(ref:string):Promise<void>};
const contextCore=load<{
  transferNamespace(s:RelayScope,h:ScopeHash):Promise<string>;
  S3TransferContextService:new(m:SettingsMemory,v:ContextVault,k:ContextKeys,h:ScopeHash)=>{restore(local:LocalTransferIdentity):Promise<RestoredContext|null>};
}>('../harmony/entry/src/main/ets/services/relay/S3TransferContext.ets');
const scopeHash:ScopeHash={async sha256(bytes){return new Uint8Array(createHash('sha256').update(bytes).digest());}};
function recoveryFixture(){
  const scope=scopeVector.scope;
  const record={generation:1,enabled:true,config:scope.config,credentialRef:'eggclip.s3.11111111-1111-4111-8111-111111111111',joinedSpace:{version:1,
    spaceId:scope.spaceId,ownerId:vector.event.header.deviceId,ownerIdentity:vector.identity,deviceId:scope.deviceId,deviceIdentity:scope.identity,
    keyVersion:1,keyRef:'huks://eggclip/space-key/11111111-1111-4111-8111-111111111111/v1',invitationId:'22222222-2222-4222-8222-222222222222',requestBinding:vector.identity,importGeneration:1}};
  const m=new JournalMemory();m.value=JSON.stringify(record);
  const vault:ContextVault={async read(){return {accessKey:'syntheticAK',secretKey:'syntheticSK'};},async write(){throw new Error('must not write');},async remove(){throw new Error('must not remove');}};
  const keys:ContextKeys={async verify(){},async write(){throw new Error('must not write');},async remove(){throw new Error('must not remove');}};
  const local={deviceId:scope.deviceId,publicKey:scope.identity,identityRef:'synthetic-local-alias'};
  const service=new contextCore.S3TransferContextService(m,vault,keys,scopeHash);
  return {m,record,vault,keys,local,service};
}
describe('actual ArkTS bound transfer recovery',()=>{
  it('matches the Rust namespace vector and isolates public target and identity',async()=>{
    expect(await contextCore.transferNamespace(scopeVector.scope,scopeHash)).toBe(scopeVector.namespace);
    for(const changed of [{...scopeVector.scope,keyVersion:2},{...scopeVector.scope,deviceId:vector.event.header.deviceId},
      {...scopeVector.scope,identity:vector.identity},{...scopeVector.scope,config:{...scopeVector.scope.config,prefix:'eggclip/other/'}}]) {
      expect(await contextCore.transferNamespace(changed,scopeHash)).not.toBe(scopeVector.namespace);
    }
  });
  it('restores pinned owner and stable namespace without writing or creating identities',async()=>{
    const f=recoveryFixture();const original=f.m.value;
    const result=(await f.service.restore(f.local))!;expect(f.m.value).toBe(original);
    expect(result.namespace).toBe(scopeVector.namespace);expect(result.peers[0].identity).toBe(vector.identity);
    f.record.generation=2;f.m.value=JSON.stringify(f.record);
    await expect(result.ensureCurrent(f.m)).rejects.toThrow('stale');
    expect((await f.service.restore(f.local))?.namespace).toBe(result.namespace);
    f.record.enabled=false;f.m.value=JSON.stringify(f.record);
    expect(await f.service.restore(f.local)).toBeNull();
  });
  it('fails closed on identity/key/credential errors and an in-flight settings change',async()=>{
    const f=recoveryFixture(),raw=f.m.value;
    await expect(f.service.restore({...f.local,publicKey:vector.identity})).rejects.toThrow('identity');
    f.vault.read=async()=>null;await expect(f.service.restore(f.local)).rejects.toThrow('credentials');expect(f.m.value).toBe(raw);
    f.vault.read=async()=>({accessKey:'syntheticAK',secretKey:'syntheticSK'});
    f.keys.verify=async()=>{throw new errors.JoinError('spaceKey');};await expect(f.service.restore(f.local)).rejects.toThrow('spaceKey');expect(f.m.value).toBe(raw);
    f.keys.verify=async()=>{f.record.generation++;f.m.value=JSON.stringify(f.record);};
    await expect(f.service.restore(f.local)).rejects.toThrow('stale');
  });
});

describe('actual ArkTS durable transfer closure',()=>{
  it('captures immutable input before asynchronous crypto and storage',async()=>{
    const s=new JournalMemory(),net=new ObjectMemory(),a=transfer(s,net);
    const event=JSON.parse(wire(vector.event)) as Sealed;
    const pending=a.enqueue(event,now);
    event.header.revision=99;
    await pending;
    expect(core.parseObject(s.state().outbox[0].event).header.revision).toBe(2);
    await a.enqueue(vector.event,now);
    expect(s.state().outbox).toHaveLength(1);
  });
  it('queues offline, retries ambiguous writes and receives without history before ACK',async()=>{
    const net=new ObjectMemory(),sa=new JournalMemory(),sb=new JournalMemory();const a=transfer(sa,net),b=transfer(sb,net,true);
    await a.enqueue(vector.event,now);expect(net.counter).toBe(0);expect(sa.value).not.toContain(vector.text);
    net.lose=true;await expect(a.uploadOne(now)).rejects.toThrow('network');expect(sa.state().outbox).toHaveLength(1);
    await a.uploadOne(now);expect(sa.state().outbox).toHaveLength(0);expect(sa.state().receipts).toHaveLength(0);
    expect(await b.receivePage(vector.event.header.deviceId,vector.identity,0,now,0)).toBe(1);
    expect(sb.state().history).toHaveLength(0);expect(sb.state().latest).not.toBeNull();
    await b.flushAck(now);await a.receiveAck(otherId,otherPublic,now);expect(sa.state().receipts).toHaveLength(1);
    expect(await b.receivePage(vector.event.header.deviceId,vector.identity,0,now,50)).toBe(0);
    expect(sb.state().seen).toHaveLength(1);
  });
  it('retains staged index bytes after lost response and restart',async()=>{
    const net=new ObjectMemory(),s=new JournalMemory();const a=transfer(s,net);
    await a.enqueue(vector.event,now);
    const put=net.put.bind(net);net.put=async(path,w,etag)=>{if(path.includes('/indexes/'))net.lose=true;await put(path,w,etag);};
    await expect(a.uploadOne(now)).rejects.toThrow('network');const staged=s.state().outbox[0].index!.wire;
    net.put=put;const restarted=transfer(s,net);await restarted.uploadOne(now);
    expect(net.values.get(core.objectPath(JSON.parse(staged).header))?.wire).toBe(staged);expect(s.state().outbox).toHaveLength(0);
  });
  it('retires expired heads durably, then uploads and receives fresh events after restart',async()=>{
    const net=new ObjectMemory(),sa=new JournalMemory(),sb=new JournalMemory();
    const a=transfer(sa,net),b=transfer(sb,net,true),later=vector.event.header.expiresAt+1;
    await a.enqueue(vector.event,now,50);
    const fresh=await p.sealEvent({...vector.event.header,revision:3,objectId:'55555555-5555-4555-8555-555555555555',
      createdAt:later,expiresAt:later+86400000},'fresh synthetic',0,root,id);
    await a.enqueue(fresh,later,50);
    expect(sa.state().outbox).toHaveLength(1);
    expect(sa.state().expiredEvents).toEqual([vector.event.header.objectId]);
    const restarted=transfer(sa,net);
    await restarted.uploadOne(later);
    expect(net.values.has(core.objectPath(vector.event.header))).toBe(false);
    expect(sa.state().outbox).toHaveLength(0);
    expect(sa.state().expiredEvents).toEqual([vector.event.header.objectId]);
    expect(sa.state().publishedSeq).toBe(3);
    expect(await b.receivePage(vector.event.header.deviceId,vector.identity,0,later,50)).toBe(1);
    await b.flushAck(later);
    expect(await restarted.receiveAck(otherId,otherPublic,later)).toBe(true);
  });
  it('does not report an expired task as uploaded or retain it with history disabled',async()=>{
    const net=new ObjectMemory(),s=new JournalMemory(),a=transfer(s,net);
    await a.enqueue(vector.event,now,0);
    expect(await a.uploadOne(vector.event.header.expiresAt)).toBe(false);
    expect(net.counter).toBe(0);
    expect(s.state().publishedSeq).toBe(0);
    expect(s.state().outbox).toHaveLength(0);
    expect(s.state().history).toHaveLength(0);
    expect(s.state().expiredEvents??[]).toHaveLength(0);
  });
  it('preserves pending work on retirement CAS failure and retries safely',async()=>{
    const net=new ObjectMemory(),s=new JournalMemory(),a=transfer(s,net);
    await a.enqueue(vector.event,now,50);s.fail=true;
    await expect(a.uploadOne(vector.event.header.expiresAt)).rejects.toThrow('storage');
    expect(s.state().outbox).toHaveLength(1);expect(net.counter).toBe(0);
    s.fail=false;expect(await transfer(s,net).uploadOne(vector.event.header.expiresAt)).toBe(false);
    expect(s.state().expiredEvents).toEqual([vector.event.header.objectId]);
  });
  it('does not retire an expired envelope whose authenticated fields were tampered with',async()=>{
    const net=new ObjectMemory(),s=new JournalMemory(),a=transfer(s,net);
    await a.enqueue(vector.event,now,50);
    const state=s.state(),bad=JSON.parse(state.outbox[0].event) as Sealed;
    bad.header.revision++;
    state.outbox[0].event=wire(bad);s.value=JSON.stringify(state);
    await expect(a.uploadOne(vector.event.header.expiresAt)).rejects.toThrow('signature');
    expect(s.state().outbox).toHaveLength(1);expect(s.state().expiredEvents??[]).toHaveLength(0);
    expect(net.counter).toBe(0);
  });
  it('rebuilds an expired staged ACK from fresh received ranges without replaying old bytes',async()=>{
    const net=new ObjectMemory(),sa=new JournalMemory(),sb=new JournalMemory();
    const a=transfer(sa,net),b=transfer(sb,net,true),later=vector.event.header.expiresAt+1;
    await a.enqueue(vector.event,now);await a.uploadOne(now);
    await b.receivePage(vector.event.header.deviceId,vector.identity,0,now,50);
    const old=sb.state().acknowledgements[0] as {wire:string};
    const fresh=await p.sealEvent({...vector.event.header,revision:3,objectId:'55555555-5555-4555-8555-555555555555',
      createdAt:later,expiresAt:later+86400000},'fresh synthetic',0,root,id);
    await a.enqueue(fresh,later);await a.uploadOne(later);
    await b.receivePage(vector.event.header.deviceId,vector.identity,0,later,50);
    await transfer(sb,net,true).flushAck(later);
    expect(sb.state().acknowledgements).toHaveLength(0);
    const ack=net.values.get(core.objectPath(core.parseObject(old.wire).header))!;
    expect(ack.wire).not.toBe(old.wire);
    expect(core.parseObject(ack.wire).header.revision).toBeGreaterThan(core.parseObject(old.wire).header.revision);
    expect(await a.receiveAck(otherId,otherPublic,later)).toBe(true);
  });
  it('archives encrypted sends atomically, keeps them after upload, and honors retention without losing pending work',async()=>{
    const net=new ObjectMemory(),s=new JournalMemory(),a=transfer(s,net);
    await a.enqueue(vector.event,now,1);
    expect(s.state().history).toEqual([wire(vector.event)]);expect(s.state().latest).toBeNull();
    expect(s.value).not.toContain(vector.text);
    net.offline=true;await expect(a.uploadOne(now)).rejects.toThrow('network');
    expect(s.state().history).toHaveLength(1);expect(s.state().outbox).toHaveLength(1);
    net.offline=false;await transfer(s,net).uploadOne(now);
    expect(s.state().outbox).toHaveLength(0);expect(s.state().history).toHaveLength(1);
    const second=await p.sealEvent({...vector.event.header,revision:3,objectId:'55555555-5555-4555-8555-555555555555'},'second',0,root,id);
    await a.enqueue(second,now,0);
    expect(s.state().history).toHaveLength(0);expect(s.state().outbox).toHaveLength(1);
    await a.uploadOne(now);expect(s.state().history).toHaveLength(0);
    const failed=new JournalMemory();failed.fail=true;
    await expect(transfer(failed,net).enqueue(vector.event,now,50)).rejects.toThrow('storage');expect(failed.value).toBeNull();
  });
  it('does not advance receive checkpoint or ACK on unavailable event or storage failure',async()=>{
    const net=new ObjectMemory(),sa=new JournalMemory(),sb=new JournalMemory();const a=transfer(sa,net),b=transfer(sb,net,true);
    await a.enqueue(vector.event,now);await a.uploadOne(now);
    const path=core.objectPath(vector.event.header),saved=net.values.get(path)!;net.values.delete(path);
    await expect(b.receivePage(vector.event.header.deviceId,vector.identity,0,now,50)).rejects.toThrow('notFound');expect(sb.value).toBeNull();
    net.values.set(path,saved);sb.fail=true;
    await expect(b.receivePage(vector.event.header.deviceId,vector.identity,0,now,50)).rejects.toThrow('storage');expect(sb.value).toBeNull();
    sb.fail=false;await b.receivePage(vector.event.header.deviceId,vector.identity,0,now,50);expect(sb.state().history).toHaveLength(1);
  });
  it('CAS preserves concurrent copies and rejects duplicate-origin conflicts',async()=>{
    const s=new JournalMemory(),net=new ObjectMemory(),a=transfer(s,net);
    const second=await p.sealEvent({...vector.event.header,revision:3,objectId:'55555555-5555-4555-8555-555555555555'},'second',0,root,id);
    await Promise.all([a.enqueue(vector.event,now),a.enqueue(second,now)]);expect(s.state().outbox).toHaveLength(2);
    await a.enqueue(vector.event,now);expect(s.state().outbox).toHaveLength(2);
    const conflict=await p.sealEvent({...vector.event.header,objectId:second.header.objectId},'conflict',0,root,id);
    await expect(a.enqueue(conflict,now)).rejects.toThrow('equivocation');
    net.offline=true;await expect(a.uploadOne(now)).rejects.toThrow('network');expect(s.state().outbox).toHaveLength(2);
  });
  it('merges authenticated concurrent index updates without unconditional overwrite',async()=>{
    const net=new ObjectMemory(),s=new JournalMemory(),a=transfer(s,net);await a.enqueue(vector.event,now);
    const original=net.put.bind(net);let conflict=true;
    net.put=async(path,w,etag)=>{
      if(path.includes('/indexes/') && conflict){
        conflict=false;const proposed=JSON.parse(w) as Sealed;
        const competing=await p.sealIndex({...proposed.header,revision:3},{entries:[]},root,id);
        net.values.set(path,{wire:wire(competing),etag:'"competing"'});
        throw new errors.JoinError('conflict');
      }
      await original(path,w,etag);
    };
    await expect(a.uploadOne(now)).rejects.toThrow('conflict');expect(s.state().outbox[0].index).toBeNull();
    await a.uploadOne(now);expect(s.state().outbox).toHaveLength(0);
    const published=[...net.values.values()].map(v=>core.parseObject(v.wire)).find(v=>v.header.kind==='index')!;
    expect(published.header.revision).toBe(4);
    expect((await p.openIndex(wire(published),context(published),root,now)).data.entries[0].seq).toBe(2);
  });
});

type Rows = {read(k:string):Promise<string|null>;compareAndSet(k:string,old:string|null,next:string):Promise<void>;remove(k:string):Promise<void>};
type ChunkJournal = {read():Promise<string|null>;compareAndSet(old:string|null,next:string):Promise<void>};
const chunked=load<{S3ChunkedJournal:new(rows:Rows,key:string,random:()=>string)=>ChunkJournal}>('../harmony/entry/src/main/ets/services/sync/S3ChunkedJournal.ets');
function rowFixture(){
  const values=new Map<string,string>();let serial=0;let writes=0;let failAt=0;
  const rows:Rows={
    async read(k){return values.get(k)??null;},
    async compareAndSet(k,old,next){writes++;if(writes===failAt)throw new Error('synthetic storage failure');if((values.get(k)??null)!==old)throw new Error('stale');values.set(k,next);},
    async remove(k){values.delete(k);}
  };
  return {values,rows,journal:()=>new chunked.S3ChunkedJournal(rows,'synthetic-journal',()=>`00000000-0000-4000-8000-${(++serial).toString().padStart(12,'0')}`),
    failNext:(offset:number)=>{failAt=writes+offset;}};
}

describe('actual ArkTS manual receive and generation guards',()=>{
  it('keeps newest local received text when pages arrive out of order and clears only history',async()=>{
    const journal=load<{recordReceived(s:JournalState,w:string,n:number):void;retainReceived(s:JournalState,n:number,cutoff:number):void}>('../harmony/entry/src/main/ets/services/sync/S3Journal.ets');
    const newer=JSON.parse(wire(vector.event)) as Sealed;newer.header.createdAt++;newer.header.expiresAt++;newer.header.revision++;
    const state:JournalState={outbox:[],seen:[],latest:null,history:[],acknowledgements:[],receipts:[],checkpoints:[],publishedSeq:0};
    journal.recordReceived(state,wire(newer),1);journal.recordReceived(state,wire(vector.event),1);
    expect(state.latest).toBe(wire(newer));expect(state.history).toEqual([wire(newer)]);
    journal.retainReceived(state,0,0);expect(state.history).toEqual([]);expect(state.latest).toBe(wire(newer));
    journal.retainReceived(state,0,newer.header.createdAt+1);expect(state.latest).toBeNull();
  });
  it('rejects stale network responses and prevents stopped journal commits',async()=>{
    type Download={wire:string;etag:string};
    type Network={get(p:string):Promise<Download|null>;put(p:string,w:string,e:string|null):Promise<void>};
    const guard=load<{GuardedS3Journal:new(s:ChunkJournal,c:()=>Promise<void>)=>ChunkJournal;GuardedS3Transport:new(n:Network,c:()=>Promise<void>)=>Network}>('../harmony/entry/src/main/ets/services/sync/S3TransferGuard.ets');
    let active=true;const check=async()=>{if(!active)throw new Error('stale');};
    const net=new guard.GuardedS3Transport({async get(){active=false;return {wire:'synthetic',etag:'e'};},async put(){}},check);
    await expect(net.get('synthetic')).rejects.toThrow('stale');
    let writes=0;const j=new guard.GuardedS3Journal({async read(){return null;},async compareAndSet(){writes++;}},check);
    await expect(j.compareAndSet(null,'{}')).rejects.toThrow('stale');expect(writes).toBe(0);
  });
});

describe('actual ArkTS chunked native journal contract',()=>{
  it('keeps published chunks when a successful head write loses its response',async()=>{
    const f=rowFixture();const base=f.rows.compareAndSet;
    f.rows.compareAndSet=async(k,old,next)=>{await base(k,old,next);if(k==='synthetic-journal')throw new Error('lost commit response');};
    await f.journal().compareAndSet(null,'a'.repeat(150000));
    expect(await f.journal().read()).toBe('a'.repeat(150000));expect(f.values.size).toBe(4);
  });
  it('roundtrips the full 16 MiB cap through bounded cursor rows and reopens',async()=>{
    const f=rowFixture(),j=f.journal(),value='a'.repeat(16777216);
    await j.compareAndSet(null,value);expect(await f.journal().read()).toBe(value);
    expect([...f.values.values()].every(v=>v.length<=65536)).toBe(true);
    await j.compareAndSet(value,'{}');expect(await f.journal().read()).toBe('{}');expect(f.values.size).toBe(2);
    await expect(j.compareAndSet('{}',value+'a')).rejects.toBeDefined();
  });
  it('rolls back staged chunks when a write or head commit fails',async()=>{
    for(const offset of [2,4]){
      const f=rowFixture(),j=f.journal();await j.compareAndSet(null,'{}');f.failNext(offset);
      await expect(j.compareAndSet('{}','b'.repeat(150000))).rejects.toBeDefined();
      expect(await f.journal().read()).toBe('{}');expect(f.values.size).toBe(2);
    }
  });
  it('preserves one CAS winner and never deletes its blocks',async()=>{
    const f=rowFixture(),a=f.journal(),b=f.journal();
    const result=await Promise.allSettled([a.compareAndSet(null,'a'.repeat(140000)),b.compareAndSet(null,'b'.repeat(140000))]);
    expect(result.filter(v=>v.status==='fulfilled')).toHaveLength(1);
    const value=await f.journal().read();expect([140000]).toContain(value?.length);
    expect(f.values.size).toBe(4);await expect(a.compareAndSet(null,'{}')).rejects.toBeDefined();
  });
  it('migrates legacy journals without resetting them and fails closed on malformed heads',async()=>{
    const f=rowFixture(),j=f.journal();f.values.set('synthetic-journal','{"version":1}');
    expect(await j.read()).toBe('{"version":1}');await j.compareAndSet('{"version":1}','{"version":2}');
    expect(await f.journal().read()).toBe('{"version":2}');
    for(const bad of ['null','[]','{"journalChunks":1,"token":"../bad","count":1,"length":1}']){
      f.values.set('synthetic-journal',bad);await expect(j.read()).rejects.toBeDefined();
    }
  });
});

type MembershipModule={S3MembershipService:new(c:typeof crypto)=>MembershipService;membershipCanonical(v:Roster):string;membershipAdvance(next:Roster,old:Roster|null):void;membershipPeers(v:Roster,local:Member):Member[]};
const membership=load<MembershipModule>('../harmony/entry/src/main/ets/services/relay/S3Membership.ets');
const roster=membershipVector.membership,owner=membershipVector.owner;
const memberService=()=>new membership.S3MembershipService(crypto);
function membershipFixture(){
  let raw:string|null=null,remote:string|null=null,fail=false;
  const store:MemberStore={read:async()=>raw,compareAndSet:async(old,next)=>{if(fail)throw new Error('storage');if(raw!==old)throw new Error('stale');raw=next;}};
  const transport:MemberTransport={get:async()=>remote===null?null:{wire:remote,etag:'"version"'},put:async()=>{throw new Error('unexpected PUT');}};
  return {store,transport,set:(v:Roster|null)=>{remote=v===null?null:wire(v);},fail:(v:boolean)=>{fail=v;},refresh:()=>memberService().refresh(transport,store,roster.spaceId,1,owner,roster.members[1])};
}
describe('S3 owner-signed membership / actual ArkTS and Rust shared vectors',()=>{
  it('uses identical canonical bytes, schema fields and independent signature',async()=>{
    expect(Object.keys(roster)).toEqual(membershipSchema.required);
    expect(membership.membershipCanonical(roster)).toBe(membershipVector.canonical);
    expect(await crypto.sign(membershipVector.seed,membershipVector.canonical)).toBe(roster.signature);
    expect(await memberService().open(wire(roster),roster.spaceId,1,owner)).toEqual(roster);
  });
  it('allows all five devices to verify one another without trusting object-declared keys',async()=>{
    const v=membershipVector.five;const verified=await memberService().open(wire(v),v.spaceId,1,owner);
    for(let sender=0;sender<5;sender++){
      const from=v.members[sender];
      const h={...vector.event.header,spaceId:v.spaceId,deviceId:from.deviceId};
      nonce=vector.event.nonce;
      const sealed=await p.sealEvent(h,'synthetic member text',0,root,Buffer.alloc(32,sender+7).toString('base64url'));
      for(const to of v.members.filter(m=>m.deviceId!==from.deviceId)){
        const peers=membership.membershipPeers(verified,to);expect(peers).toHaveLength(4);
        const pinned=peers.find(m=>m.deviceId===from.deviceId)!;
        expect(core.eventText((await p.openEvent(wire(sealed),{...context(sealed),identity:pinned.identity},root,now)).data)).toBe('synthetic member text');
      }
    }
  });
  it('rejects tampering, wrong owner/epoch and unknown version',async()=>{
    const service=memberService();const bad=structuredClone(roster);bad.members[1].identity=membershipVector.five.members[4].identity;
    await expect(service.open(wire(bad),roster.spaceId,1,owner)).rejects.toThrow('identity');
    await expect(service.open(wire(roster),roster.spaceId,2,owner)).rejects.toThrow('target');
    await expect(service.open(wire(roster),roster.spaceId,1,roster.members[1])).rejects.toThrow('target');
    await expect(service.open(wire({...roster,version:2}),roster.spaceId,1,owner)).rejects.toThrow('version');
  });
  it('rejects duplicate IDs/keys, extra fields and more than five members',async()=>{
    for(const bad of [null,[],{...roster,extra:true},{...roster,members:[...roster.members,roster.members[0]]},
      {...roster,members:roster.members.map(m=>({...m,identity:owner.identity}))},{...membershipVector.five,members:[...membershipVector.five.members,owner]}]){
      await expect(memberService().open(wire(bad),roster.spaceId,1,owner)).rejects.toBeDefined();
    }
  });
  it('rejects rollback, revision forks and removal without key rotation',()=>{
    expect(()=>membership.membershipAdvance(roster,membershipVector.five)).toThrow('rollback');
    expect(()=>membership.membershipAdvance({...membershipVector.five,revision:1},roster)).toThrow('rollback');
    expect(()=>membership.membershipAdvance({...roster,revision:3,members:roster.members.slice(0,2)},roster)).toThrow('rotationRequired');
  });
  it('retains old-coordinator compatibility only before a signed roster is observed',async()=>{
    const f=membershipFixture();expect(await f.refresh()).toEqual([owner]);f.set(roster);
    expect(await f.refresh()).toEqual([roster.members[0],roster.members[2]]);f.set(null);
    await expect(f.refresh()).rejects.toThrow('membershipMissing');
    expect(await memberService().cached(f.store,roster.spaceId,1,owner,roster.members[1])).toHaveLength(2);
  });
  it('recovers failed persistence and pins revisions across service restarts',async()=>{
    const f=membershipFixture();f.set(roster);f.fail(true);await expect(f.refresh()).rejects.toThrow('storage');expect(await f.store.read()).toBeNull();
    f.fail(false);await f.refresh();f.set(membershipVector.five);expect(await f.refresh()).toHaveLength(4);
    f.set(roster);await expect(f.refresh()).rejects.toThrow('rollback');
    expect(await memberService().cached(f.store,roster.spaceId,1,owner,roster.members[1])).toHaveLength(4);
  });
});
