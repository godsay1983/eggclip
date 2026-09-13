import { describe, it, expect } from 'vitest';
import { createHmac, createPrivateKey, createPublicKey, sign, verify, createCipheriv, createDecipheriv } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import ts from 'typescript';
import vector from '../../../protocol/test-vectors/s3/objects.json';
import schema from '../../../protocol/s3/objects.schema.json';
type Header = typeof vector.event.header;
type Sealed = typeof vector.event;
type Event = typeof vector.eventData;
type Index = typeof vector.indexData;
type Ack = typeof vector.ackData;
type Context = Pick<Header,'kind'|'spaceId'|'keyVersion'|'deviceId'|'objectId'> & {identity:string};
type Checkpoint = {path:string;revision:number;signature:string};
type JournalState = {outbox:{event:string;index:{wire:string;etag:string|null}|null}[];seen:unknown[];latest:string|null;history:string[];acknowledgements:unknown[];receipts:string[];checkpoints:unknown[];publishedSeq:number};
const cache = new Map<string, unknown>();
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
  enqueue(v:Sealed,now:number):Promise<void>;uploadOne(now:number):Promise<boolean>;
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
