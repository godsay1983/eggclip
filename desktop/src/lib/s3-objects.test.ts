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
