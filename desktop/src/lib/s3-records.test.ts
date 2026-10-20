import { describe, it, expect, vi } from 'vitest';
import { readFileSync } from 'node:fs';
import ts from 'typescript';

type Header={objectId:string;deviceId:string;createdAt:number;expiresAt:number};
type Row={id:string;text:string;direction:string;delivery:string};
type View={pending:number;received:Row[];status:string;members:{deviceId:string;local:boolean;owner:boolean}[]};
type Journal={history:string[];latest:string|null;outbox:{event:string}[];expiredEvents?:string[]};
const now=Date.now();
const event=(id:string,deviceId:string,createdAt=now,expiresAt=now+100000)=>JSON.stringify({header:{objectId:id,deviceId,createdAt,expiresAt}});

function fixture(state:Journal){
  const module:Record<string,unknown>={};
  const source=readFileSync('../harmony/entry/src/main/ets/services/sync/S3ManualService.ets','utf8');
  new Function('exports','require',ts.transpileModule(source,{compilerOptions:{module:ts.ModuleKind.CommonJS,target:ts.ScriptTarget.ES2020}}).outputText)(module,
    (path:string)=>path==='./S3Journal'?{loadJournal:async()=>({state})}:path.endsWith('S3ObjectProtocol')?{
      parseObject:(wire:string)=>JSON.parse(wire),eventText:()=> 'synthetic preview'
    }:{});
  const Service=module.S3ManualService as new(context:object,active:()=>boolean)=>{
    view(native:unknown,status:string,policy:unknown):Promise<View>;
  };
  const openEvent=vi.fn(async(_wire:string,_context:unknown)=>({data:{}}));
  const native={context:{scope:{deviceId:'local',identity:'local-pinned',spaceId:'space',keyVersion:1},
    peers:[{deviceId:'peer',identity:'peer-pinned'}],owner:()=>({deviceId:'peer',identity:'peer-pinned'}),rootRef:'reference'},store:{},protocol:{openEvent},check:vi.fn(async()=>{}),
    readMembers:vi.fn(async()=>({members:[{deviceId:'peer',identity:'peer-pinned'},{deviceId:'local',identity:'local-pinned'}],status:'ready'}))};
  return {openEvent,native,read:(historyEnabled=true,historyLimit=50,status='network')=>new Service({},()=>true).view(native,status,{historyEnabled,historyLimit,retentionDays:7})};
}

describe('Harmony unified S3 record view',()=>{
  it('keeps retired expiry distinct from upload and applies ordinary retention',async()=>{
    const expired=event('expired','local',now-200000,now-1),fresh=event('fresh','peer');
    const f=fixture({history:[expired,fresh],latest:fresh,outbox:[],expiredEvents:['expired']});
    const v=await f.read(true,50,'synced');
    expect(v.pending).toBe(0);expect(v.status).toBe('synced');
    expect(v.received.find(r=>r.id==='expired')?.delivery).toBe('expired');
    expect((await f.read(true,1,'synced')).received.map(r=>r.id)).toEqual(['fresh']);
    expect((await f.read(false)).received.map(r=>r.id)).toEqual(['fresh']);
  });
  it('refreshes member display independently of the decryption epoch and retains revoked state on local reads',async()=>{
    const f=fixture({history:[],latest:null,outbox:[]});
    f.native.readMembers.mockResolvedValue({members:[{deviceId:'peer',identity:'peer-pinned'}],status:'revoked'});
    const v=await f.read(true,50,'ready');expect(v.status).toBe('revoked');
    expect(v.members).toEqual([{deviceId:'peer',local:false,owner:true}]);
    expect(f.native.context.peers).toEqual([{deviceId:'peer',identity:'peer-pinned'}]);
    f.native.readMembers.mockResolvedValue({members:[{deviceId:'peer',identity:'peer-pinned'},{deviceId:'local',identity:'local-pinned'}],status:'keyPending'});
    expect((await f.read(true,50,'ready')).status).toBe('keyPending');
    expect((await f.read(true,50,'recoveryKey')).status).toBe('recoveryKey');
  });
  it('shows both directions with pinned identities and distinguishes pending, uploaded and expired',async()=>{
    const uploaded=event('uploaded','local'),pending=event('pending','local'),remote=event('remote','peer');
    const expired=event('expired','local',now-200000,now-1);
    const f=fixture({history:[uploaded,pending,remote,event('unknown','untrusted')],latest:remote,outbox:[{event:pending},{event:expired}]});
    const v=await f.read();expect(v.pending).toBe(2);expect(v.received).toHaveLength(4);
    expect(v.received.find(r=>r.id==='uploaded')).toMatchObject({direction:'sent',delivery:'uploaded',text:'synthetic preview'});
    expect(v.received.find(r=>r.id==='pending')?.delivery).toBe('pending');
    expect(v.received.find(r=>r.id==='expired')?.delivery).toBe('expired');
    expect(v.received.find(r=>r.id==='remote')).toMatchObject({direction:'received',delivery:'received'});
    for(const [wire,context] of f.openEvent.mock.calls){
      const h=(JSON.parse(wire) as {header:Header}).header;
      expect(context).toMatchObject({deviceId:h.deviceId,identity:h.deviceId==='local'?'local-pinned':'peer-pinned'});
    }
  });
  it('hides retained history when disabled but preserves current remote and every pending row',async()=>{
    const remote=event('remote','peer'),pending=event('pending','local');
    const state:Journal={history:[event('old','local'),remote],latest:remote,outbox:[{event:pending}]};
    const f=fixture(state);expect((await f.read(false)).received.map(v=>v.id).sort()).toEqual(['pending','remote']);
    state.outbox=[];expect((await f.read(false)).received.map(v=>v.id)).toEqual(['remote']);
  });
  it('applies history age/limit without hiding expired unsent work',async()=>{
    const ancient=event('ancient','peer',now-8*86400000),pending=event('expired','local',now-8*86400000,now-1);
    const f=fixture({history:[ancient,event('one','local',now-10),event('two','local')],latest:ancient,outbox:[{event:pending}]});
    expect((await f.read(true,1)).received.map(v=>v.id)).toEqual(['two','expired']);
  });
});
