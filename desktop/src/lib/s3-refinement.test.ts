import { describe,it,expect } from 'vitest';
import { readFileSync } from 'node:fs';
import { resolve,dirname } from 'node:path';
import { createPublicKey,verify } from 'node:crypto';
import ts from 'typescript';
import vector from '../../../protocol/test-vectors/s3/objects.json';
import qrVector from '../../../protocol/test-vectors/s3/qr.json';
import qrSchema from '../../../protocol/s3/qr.schema.json';
import { matchesClipboardText, clipboardExcerpt } from './utils/clipboard-search';
const cache=new Map<string,unknown>();
function load<T>(file:string):T {
  const path=resolve('../harmony/entry/src/main/ets',file);
  if(cache.has(path))return cache.get(path) as T;
  const exports:Record<string,unknown>={};cache.set(path,exports);
  const source=ts.transpileModule(readFileSync(path,'utf8'),{compilerOptions:{module:ts.ModuleKind.CommonJS,target:ts.ScriptTarget.ES2020}}).outputText;
  new Function('exports','require',source)(exports,(id:string)=>{
    if(id==='@kit.ArkTS')return {util:{TextDecoder:{create:()=>({decodeToString:(b:Uint8Array)=>new TextDecoder().decode(b)})}}};
    if(id==='@ohos.security.cryptoFramework')return {};
    if(!id.startsWith('.'))throw Error('Unexpected SDK import');
    return load(resolve(dirname(path),id+'.ets'));
  });return exports as T;
}
type Sealed=typeof vector.event;
const crypto={async verify(identity:string,message:string,signature:string){
  const key=createPublicKey({format:'der',type:'spki',key:Buffer.concat([Buffer.from('302a300506032b6570032100','hex'),Buffer.from(identity,'base64url')])});
  return verify(null,Buffer.from(message),key,Buffer.from(signature,'base64url'));
}};
const core=load<{S3ObjectProtocol:new(c:typeof crypto)=>unknown;objectPath(h:Sealed['header']):string}>('services/relay/S3ObjectProtocol.ets');
const protocol=new core.S3ObjectProtocol(crypto);
const scope={config:{prefix:'eggclip/'},spaceId:vector.event.header.spaceId,deviceId:vector.event.header.deviceId,keyVersion:vector.event.header.keyVersion,identity:vector.identity};
type Store={read():Promise<string|null>;compareAndSet(old:string|null,next:string):Promise<void>};
type Client={listPrefix(prefix:string,token:string|null):Promise<{keys:string[];nextToken:string|null}>;get(key:string):Promise<{body:Uint8Array;etag:string}>;deleteMatching(key:string,etag:string):Promise<void>};
const cleanup=load<{cleanupEligible(p:unknown,w:string,path:string,s:typeof scope,published:number,now:number):Promise<boolean>;cleanupStep(c:Client,p:unknown,store:Store,s:typeof scope,published:number,now:number,check:()=>Promise<void>):Promise<void>}>('services/relay/S3Cleanup.ets');
describe('S3 refinement safety',()=>{
  it('searches local full text consistently across platforms without regex interpretation',()=>{
    const ark=load<{matchesClipboardText(text:string,query:string):boolean;clipboardExcerpt(text:string,query:string):string}>('utils/ClipboardSearch.ets');
    for(const [text,query,expected] of [
      ['Hello 文本',' hello ',true],['剪贴板测试','贴板',true],['a.b','a.b',true],['acb','a.b',false],
      ['abc','   ',true],['abc','missing',false],['first\nSecond','SECOND',true],
      ['x'.repeat(2000)+'target','TARGET',true]
    ] as const){expect(matchesClipboardText(text,query)).toBe(expected);expect(ark.matchesClipboardText(text,query)).toBe(expected);}
    const text='x'.repeat(2000)+'target';expect(clipboardExcerpt(text,'target')).toContain('target');
    expect(ark.clipboardExcerpt(text,'target')).toBe(clipboardExcerpt(text,'target'));
    expect(matchesClipboardText(null,'secret')).toBe(false);
  });
  it('reassembles the same QR framing vector emitted by Rust',()=>{
    for(const frame of qrVector.frames){expect(frame.length).toBeLessThanOrEqual(qrSchema.maxLength);expect(frame).toMatch(new RegExp(qrSchema.pattern));}
    const {S3QrCollector}=load<{S3QrCollector:new()=>{accept(value:string,now:number):string|null}}>('services/relay/S3QrCollector.ets');
    const collector=new S3QrCollector();expect(collector.accept(qrVector.frames[1],1)).toBeNull();
    expect(collector.accept(qrVector.frames[0],2)).toBe(qrVector.text);
  });
  it('defaults to S3, fails closed on corrupt settings and invalidates off/on work',()=>{
    const m=load<{parseSyncMode(v:string|null):string;SyncModeState:new()=>{mode:string;epoch:number;isS3():boolean;isLan():boolean;apply(mode:string):void}}>('services/sync/SyncMode.ets');
    expect(m.parseSyncMode(null)).toBe('s3');expect(()=>m.parseSyncMode('bad')).toThrow();
    const state=new m.SyncModeState();expect(state.isS3()).toBe(false);state.apply('s3');const epoch=state.epoch;
    state.apply('lan');expect(state.isS3()).toBe(false);expect(state.isLan()).toBe(true);state.apply('s3');expect(state.epoch).toBeGreaterThan(epoch);
  });
  it('reassembles bounded QR pages out of order, rejects mixing and expires partial invites',()=>{
    const Q=load<{S3QrCollector:new()=>{accept(v:string,now:number):string|null;progress():string}}>('services/relay/S3QrCollector.ets').S3QrCollector;
    const q=new Q(),id='00000000-0000-4000-8000-000000000001',prefix=`eggclip-s3-qr:1:${id}`;
    expect(q.accept(`${prefix}:1:2:ABC`,1)).toBe(null);
    expect(()=>q.accept(`${prefix.replace(/1$/,'2')}:0:2:eggclip-s3://join/`,2)).toThrow();
    expect(q.accept(`${prefix}:0:2:eggclip-s3://join/`,3)).toBe('eggclip-s3://join/ABC');
    q.accept(`${prefix}:1:2:ABC`,4);expect(()=>q.accept(`${prefix}:0:2:eggclip-s3://join/`,300005)).toThrow();
  });
  it('authenticates expiry, protects active index/ACK and never accepts another path',async()=>{
    for(const kind of ['event','index','ack'] as const){
      const object=vector[kind],wire=JSON.stringify(object),path=core.objectPath(object.header),expires=object.header.expiresAt;
      expect(await cleanup.cleanupEligible(protocol,wire,path,scope,1,expires-1)).toBe(false);
      expect(await cleanup.cleanupEligible(protocol,wire,path,scope,1,expires)).toBe(kind==='event');
      expect(await cleanup.cleanupEligible(protocol,wire,path,scope,10000,expires)).toBe(kind!=='ack');
      expect(await cleanup.cleanupEligible(protocol,wire,path,{...scope,keyVersion:scope.keyVersion+1},1,expires)).toBe(true);
      await expect(cleanup.cleanupEligible(protocol,wire,'spaces/other',scope,10000,expires)).rejects.toThrow();
      await expect(cleanup.cleanupEligible(protocol,JSON.stringify({...object,signature:'A'.repeat(86)}),path,scope,10000,expires)).rejects.toThrow();
    }
  });
  it('resumes deletion failures, pins ETag and does no network work before the next sweep',async()=>{
    let raw:string|null=null,fail=true,lists=0,deletes=0;
    const path=scope.config.prefix+core.objectPath(vector.event.header);
    const store:Store={async read(){return raw;},async compareAndSet(old,next){expect(raw).toBe(old);raw=next;}};
    const client:Client={async listPrefix(){lists++;return {keys:[path],nextToken:null};},async get(){return {body:Buffer.from(JSON.stringify(vector.event)),etag:'"v1"'};},async deleteMatching(key,etag){expect(key).toBe(path);expect(etag).toBe('"v1"');if(fail)throw Error('offline');deletes++;}};
    const now=vector.event.header.expiresAt;
    await expect(cleanup.cleanupStep(client,protocol,store,scope,1,now,async()=>{})).rejects.toThrow();expect(deletes).toBe(0);
    fail=false;await cleanup.cleanupStep(client,protocol,store,scope,1,now+60001,async()=>{});expect(deletes).toBe(1);
    const count=lists;await cleanup.cleanupStep(client,protocol,store,scope,1,now+60002,async()=>{});expect(lists).toBe(count);
    await expect(cleanup.cleanupStep(client,protocol,store,scope,1,now+960002,async()=>{throw Error('stale');})).rejects.toThrow();expect(deletes).toBe(1);
  });
});
