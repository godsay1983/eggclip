import { afterEach,describe,it,expect,vi } from 'vitest';
import { readFileSync } from 'node:fs';
import ts from 'typescript';

interface Result {status:string;fingerprint:string;}
interface Runner {setForeground(value:boolean):void;wake():void;dispose():void;}
const exports:Record<string,unknown>={};
const source=readFileSync('../harmony/entry/src/main/ets/services/sync/S3Polling.ets','utf8');
new Function('exports',ts.transpileModule(source,{compilerOptions:{module:ts.ModuleKind.CommonJS,target:ts.ScriptTarget.ES2020}}).outputText)(exports);
const Policy=exports.S3Polling as new()=>{delay(status:string,changed:boolean,jitter:number):number};
const RunnerClass=exports.S3PollingRunner as new(pass:(active:()=>boolean)=>Promise<Result>,changed:(status:string)=>void)=>Runner;
const ok=(fingerprint='one'):Result=>({status:'synced',fingerprint});
afterEach(()=>vi.useRealTimers());

describe('S3 automatic receive/retry policy',()=>{
  it('notifies mounted views when only the roster changes, including same-count replacements',async()=>{
    const fingerprint=exports.memberFingerprint as (members:{deviceId:string;local:boolean;owner:boolean}[])=>string;
    const owner={deviceId:'owner',local:false,owner:true},self={deviceId:'self',local:true,owner:false},old={deviceId:'old',local:false,owner:false};
    expect(fingerprint([owner,self,old])).toBe(fingerprint([old,self,owner]));
    expect(fingerprint([owner,self,old])).not.toBe(fingerprint([owner,self,{...old,deviceId:'new'}]));
    vi.useFakeTimers();let members=[owner,self,old];
    const changed=vi.fn(),runner=new RunnerClass(async()=>ok(fingerprint(members)),changed);
    runner.setForeground(true);await vi.advanceTimersByTimeAsync(0);expect(changed).toHaveBeenCalledTimes(1);
    members=[owner,self];await vi.advanceTimersByTimeAsync(3100);expect(changed).toHaveBeenCalledTimes(2);runner.dispose();
  });
  it('reports durable outbox progress before LIST/ACK, never after a failed upload',async()=>{
    class JoinError extends Error {constructor(readonly code:string){super(code);}}
    const module:Record<string,unknown>={};let pending=1;
    const native=readFileSync('../harmony/entry/src/main/ets/services/sync/S3ManualService.ets','utf8');
    new Function('exports','require',ts.transpileModule(native,{compilerOptions:{module:ts.ModuleKind.CommonJS,target:ts.ScriptTarget.ES2020}}).outputText)(module,
      (path:string)=>path.endsWith('S3BootstrapProtocol')?{JoinError}:path.endsWith('S3ObjectProtocol')?{parseObject:()=>({header:{objectId:'synthetic-event'}})}:path==='./S3Journal'?{loadJournal:async()=>({state:{outbox:Array(pending).fill({event:'synthetic'})}})}:{});
    const ServiceClass=module.S3ManualService as new(context:object,active:()=>boolean)=>{sync(n:unknown,policy:unknown,uploaded:(pending:number)=>void):Promise<void>};
    const service=new ServiceClass({},()=>true);const progress=vi.fn();let rejectList!:(error:Error)=>void;
    const upload=vi.fn(async()=>false).mockImplementationOnce(async()=>{pending=0;return true;});
    const pass={store:{},refreshMembers:vi.fn(async()=>{}),check:vi.fn(async()=>{}),service:{retireExpired:vi.fn(async()=>{}),uploadOne:upload},
      context:{scope:{config:{prefix:'eggclip/'},spaceId:'synthetic',keyVersion:1},peers:[{deviceId:'peer',identity:'synthetic'}]},
      client:{listPrefix:vi.fn(()=>new Promise<never>((_r,reject)=>rejectList=reject))}};
    const running=service.sync(pass,{autoReceiveEnabled:true,historyEnabled:true},progress);
    await vi.waitFor(()=>expect(pass.client.listPrefix).toHaveBeenCalledOnce());
    expect(progress).toHaveBeenCalledExactlyOnceWith(0,'synthetic-event',true);
    rejectList(new JoinError('network'));await expect(running).rejects.toMatchObject({code:'network'});
    progress.mockClear();upload.mockRejectedValueOnce(new JoinError('network'));pending=1;
    pass.client.listPrefix.mockRejectedValueOnce(new JoinError('network'));
    await expect(service.sync(pass,{autoReceiveEnabled:true},progress)).rejects.toMatchObject({code:'network'});expect(progress).not.toHaveBeenCalled();
    upload.mockResolvedValueOnce(true);pass.check.mockRejectedValueOnce(new JoinError('stale'));
    await expect(service.sync(pass,{autoReceiveEnabled:true},progress)).rejects.toMatchObject({code:'stale'});expect(progress).not.toHaveBeenCalled();
    upload.mockClear();pass.refreshMembers.mockRejectedValueOnce(new JoinError('rollback'));
    await expect(service.sync(pass,{autoReceiveEnabled:true},progress)).rejects.toMatchObject({code:'rollback'});expect(upload).not.toHaveBeenCalled();
  });
  it('matches the same vectors as Rust for idle slowdown, jitter and capped backoff',()=>{
    const vectors=JSON.parse(readFileSync('../protocol/test-vectors/s3/polling.json','utf8')) as {status:string;changed:boolean;jitter:number;delay:number}[][];
    for(const steps of vectors){const policy=new Policy();for(const step of steps)expect(policy.delay(step.status,step.changed,step.jitter)).toBe(step.delay);}
  });
  it('starts only in foreground, runs independently of page mounting and stops on background/disposal',async()=>{
    vi.useFakeTimers();const pass=vi.fn(async()=>ok()),changed=vi.fn();const runner=new RunnerClass(pass,changed);
    await vi.advanceTimersByTimeAsync(60000);expect(pass).not.toHaveBeenCalled();
    runner.setForeground(true);await vi.advanceTimersByTimeAsync(0);expect(pass).toHaveBeenCalledOnce();
    await vi.advanceTimersByTimeAsync(3100);expect(pass).toHaveBeenCalledTimes(2);expect(changed).toHaveBeenCalledOnce();
    runner.setForeground(false);await vi.advanceTimersByTimeAsync(60000);expect(pass).toHaveBeenCalledTimes(2);
    runner.setForeground(true);await vi.advanceTimersByTimeAsync(0);expect(pass).toHaveBeenCalledTimes(3);
    runner.dispose();runner.wake();runner.setForeground(true);await vi.advanceTimersByTimeAsync(60000);expect(pass).toHaveBeenCalledTimes(3);
  });
  it('invalidates a slow old target and waits for it to unwind before starting the new one',async()=>{
    vi.useFakeTimers();let release!:(r:Result)=>void;let oldActive!:()=>boolean;
    const pass=vi.fn(async(active:()=>boolean)=>{oldActive=active;return new Promise<Result>(resolve=>release=resolve);});
    const changed=vi.fn();const runner=new RunnerClass(pass,changed);
    runner.setForeground(true);await vi.advanceTimersByTimeAsync(0);expect(oldActive()).toBe(true);
    runner.wake();expect(oldActive()).toBe(false);await vi.advanceTimersByTimeAsync(10000);expect(pass).toHaveBeenCalledOnce();
    pass.mockImplementation(async()=>ok('new'));release(ok('old'));
    await vi.advanceTimersByTimeAsync(1);expect(pass).toHaveBeenCalledTimes(2);expect(changed).toHaveBeenCalledOnce();
    runner.dispose();
  });
  it('suppresses a background result, including a quick return to foreground before it completes',async()=>{
    vi.useFakeTimers();let release!:(r:Result)=>void;let active!:()=>boolean;
    const pass=vi.fn(async(guard:()=>boolean)=>{active=guard;return new Promise<Result>(r=>release=r);});
    const changed=vi.fn();const runner=new RunnerClass(pass,changed);
    runner.setForeground(true);await vi.advanceTimersByTimeAsync(0);
    runner.setForeground(false);runner.setForeground(true);expect(active()).toBe(false);
    runner.setForeground(false);release(ok());await vi.advanceTimersByTimeAsync(60000);
    expect(changed).not.toHaveBeenCalled();expect(pass).toHaveBeenCalledOnce();runner.dispose();
  });
  it('backs off failures and settings changes wake a paused scheduler immediately',async()=>{
    vi.useFakeTimers();const pass=vi.fn(async()=>({status:'paused',fingerprint:'paused'}));
    const runner=new RunnerClass(pass,vi.fn());runner.setForeground(true);await vi.advanceTimersByTimeAsync(0);
    await vi.advanceTimersByTimeAsync(29999);expect(pass).toHaveBeenCalledOnce();
    runner.wake();pass.mockResolvedValue({status:'network',fingerprint:'network'});await vi.advanceTimersByTimeAsync(0);
    expect(pass).toHaveBeenCalledTimes(2);await vi.advanceTimersByTimeAsync(4999);expect(pass).toHaveBeenCalledTimes(2);
    await vi.advanceTimersByTimeAsync(501);expect(pass).toHaveBeenCalledTimes(3);
    await vi.advanceTimersByTimeAsync(9499);expect(pass).toHaveBeenCalledTimes(3);runner.dispose();
  });
  it('serializes native sync passes without blocking local enqueue and releases the slot after failures',async()=>{
    // Only test the actual service's concurrency wrapper; replace the SDK-heavy pass boundary.
    class JoinError extends Error {constructor(readonly code:string){super(code);}}
    const module:Record<string,unknown>={};
    const native=readFileSync('../harmony/entry/src/main/ets/services/sync/S3ManualService.ets','utf8');
    new Function('exports','require',ts.transpileModule(native,{compilerOptions:{module:ts.ModuleKind.CommonJS,target:ts.ScriptTarget.ES2020}}).outputText)(module,
      (path:string)=>path.endsWith('S3BootstrapProtocol')?{JoinError}:{});
    interface Service {run(action:string):Promise<{status:string}>;perform(action:string):Promise<{status:string}>;}
    const ServiceClass=module.S3ManualService as new(context:object,active:()=>boolean)=>Service;
    const first=new ServiceClass({},()=>true),second=new ServiceClass({},()=>true);
    let reject!:(e:Error)=>void;
    first.perform=vi.fn(()=>new Promise<{status:string}>((_resolve,r)=>reject=r));
    second.perform=vi.fn(async()=>({status:'queued'}));
    const pending=first.run('sync');
    await expect(second.run('sync')).rejects.toMatchObject({code:'busy'});
    await expect(second.run('send')).resolves.toEqual({status:'queued'});
    reject(new JoinError('network'));await expect(pending).rejects.toMatchObject({code:'network'});
    await expect(second.run('sync')).resolves.toEqual({status:'queued'});
  });
  it('returns disabled/not-joined/paused before constructing any native identity or network dependency',async()=>{
    class JoinError extends Error {constructor(readonly code:string){super(code);}}
    const module:Record<string,unknown>={};
    let relay:{config:object|null;enabled:boolean;joinedSpace?:object}={config:null,enabled:false};
    const deps:Record<string,unknown>={
      '../relay/S3BootstrapProtocol':{JoinError},
      '../../data/repositories/S3SettingsRdbRepository':{S3SettingsRdbRepository:class{async read(){return null;}}},
      '../relay/S3SettingsService':{decodeRelaySettings:()=>relay},
      '../../data/repositories/RdbRepositories':{SettingsRdbRepository:class{async loadAppSettings(){return {syncEnabled:false};}}}
    };
    const native=readFileSync('../harmony/entry/src/main/ets/services/sync/S3ManualService.ets','utf8');
    new Function('exports','require',ts.transpileModule(native,{compilerOptions:{module:ts.ModuleKind.CommonJS,target:ts.ScriptTarget.ES2020}}).outputText)(module,
      (path:string)=>deps[path]??{});
    const ServiceClass=module.S3ManualService as new(context:object,active:()=>boolean)=>{run(action:string):Promise<{status:string}>};
    const service=new ServiceClass({},()=>true);
    expect((await service.run('sync')).status).toBe('notJoined');
    relay={config:{},enabled:false,joinedSpace:{}};expect((await service.run('sync')).status).toBe('disabled');
    relay={config:{},enabled:true};expect((await service.run('sync')).status).toBe('notJoined');
    relay.joinedSpace={};await expect(service.run('sync')).rejects.toMatchObject({code:'paused'});
  });
});
