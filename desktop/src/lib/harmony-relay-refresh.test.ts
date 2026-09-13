import { describe,it,expect,vi } from 'vitest';
import { readFileSync } from 'node:fs';
import ts from 'typescript';

type View={configured:boolean;status:string;pending:number;received:unknown[]};
const view=(configured=true,status='ready'):View=>({configured,status,pending:0,received:[]});
class JoinError extends Error { constructor(readonly code:string){super(code);} }
function load(file:string,dependencies:Record<string,unknown>):Record<string,unknown>{
  const exports:Record<string,unknown>={};
  const js=ts.transpileModule(readFileSync(`../harmony/entry/src/main/ets/${file}.ets`,'utf8'),{compilerOptions:{module:ts.ModuleKind.CommonJS,target:ts.ScriptTarget.ES2020}}).outputText;
  new Function('exports','require',js)(exports,(name:string)=>{
    if(name in dependencies)return dependencies[name];
    throw new Error(`Unexpected dependency ${name}`);
  });
  return exports;
}
interface Bus {publish():number;}
function busFixture(){
  return load('store/SettingsChangeStore',{}).settingsChangeStore as Bus;
}
const settle=async()=>{for(let i=0;i<15;i++)await Promise.resolve();};

function fixture(){
  const bus=busFixture(),transferBus=load('store/S3TransferChangeStore',{}).s3TransferChangeStore,service=vi.fn(async(_action:string,_text?:string,_uploaded?:(pending:number)=>void)=>view()),clipboard=vi.fn(async()=>({ok:true,text:'synthetic'}));
  const state={active:true};const snapshots:{view:View;busy:boolean}[]=[];
  const sdk=load('store/S3ManualStore',{
    '../services/sync/S3ManualService':{S3ManualService:class{run=service;},emptyS3ManualView:(status='ready')=>view(false,status)},
    '../services/clipboard/ClipboardBridgeService':{ClipboardBridgeService:class{readPlainTextAfterPasteButton=clipboard;}},
    '../services/relay/S3BootstrapProtocol':{JoinError},'./SettingsChangeStore':{settingsChangeStore:bus},
    './S3TransferChangeStore':{s3TransferChangeStore:transferBus}
  });
  const Store=sdk.S3ManualStore as new(context:object,active:()=>boolean,changed:(view:View,busy:boolean)=>void)=>{
    refresh():void;run(action:string):Promise<void>;dispose():void;
  };
  const store=new Store({},()=>state.active,(v,busy)=>snapshots.push({view:v,busy}));
  return {bus,transferBus:transferBus as {publish(status:string):void;uploaded(progress:{pending:number;settingsRevision:number;id?:string;retain?:boolean}):void},service,clipboard,state,snapshots,store,last:()=>snapshots.at(-1)!};
}
describe('Harmony S3 enrollment readiness refresh',()=>{
  it('updates only the committed sent item, and removes it when history is off',async()=>{
    const f=fixture();const row=(id:string)=>({id,text:'synthetic',createdAt:1,deviceId:'local',direction:'sent',delivery:'pending'});
    f.service.mockResolvedValueOnce({...view(),pending:2,received:[row('a'),row('b')]});await f.store.run('status');
    f.transferBus.uploaded({pending:1,settingsRevision:0,id:'a',retain:true});
    expect(f.last().view.received).toEqual([{...row('a'),delivery:'uploaded'},row('b')]);
    f.transferBus.uploaded({pending:0,settingsRevision:0,id:'b',retain:false});
    expect(f.last().view.received).toEqual([{...row('a'),delivery:'uploaded'}]);
    f.service.mockRejectedValueOnce(new JoinError('network'));await f.store.run('sync');
    expect(f.last().view.received).toHaveLength(1);
  });
  it('shows confirmed upload count while the same manual pass still awaits receiving',async()=>{
    const f=fixture();let release!:(v:View)=>void;
    f.service.mockResolvedValueOnce({...view(true,'queued'),pending:1});
    f.service.mockImplementationOnce(async(_action,_text,uploaded)=>{
      uploaded?.(0);return new Promise<View>(r=>release=r);
    });
    const sending=f.store.run('send');await settle();
    expect(f.last().view.pending).toBe(0);expect(f.last().view.status).toBe('uploaded');expect(f.last().busy).toBe(true);
    release(view(true,'synced'));await sending;expect(f.last().busy).toBe(false);
  });
  it('accepts background upload progress without a status read but rejects old settings or detached views',async()=>{
    const f=fixture();await f.store.run('status');
    f.transferBus.uploaded({pending:2,settingsRevision:0});expect(f.last().view.pending).toBe(2);
    expect(f.last().view.status).toBe('uploading');expect(f.service).toHaveBeenCalledOnce();
    f.bus.publish();await settle();const current=f.last().view.pending;
    f.transferBus.uploaded({pending:99,settingsRevision:0});expect(f.last().view.pending).toBe(current);
    f.state.active=false;f.transferBus.uploaded({pending:99,settingsRevision:1});expect(f.last().view.pending).toBe(current);
    f.store.dispose();const length=f.snapshots.length;f.transferBus.uploaded({pending:0,settingsRevision:1});expect(f.snapshots).toHaveLength(length);
  });
  it('refreshes the mounted view after automatic receive without reading clipboard or starting another sync',async()=>{
    const f=fixture();f.transferBus.publish('synced');await settle();
    expect(f.service.mock.calls.map(c=>c[0])).toEqual(['status']);expect(f.last().view.status).toBe('synced');
    expect(f.clipboard).not.toHaveBeenCalled();f.store.dispose();f.transferBus.publish('synced');await settle();expect(f.service).toHaveBeenCalledOnce();
  });
  it('keeps queued content when automatic sync already holds the network pass',async()=>{
    const f=fixture();f.service.mockResolvedValueOnce({...view(true,'queued'),pending:1}).mockRejectedValueOnce(new JoinError('busy'));
    await f.store.run('send');expect(f.last().view.status).toBe('queued');expect(f.last().view.pending).toBe(1);expect(f.last().busy).toBe(false);
  });
  it('reloads the mounted homepage after a committed join without clipboard or network actions',async()=>{
    const f=fixture();f.service.mockResolvedValueOnce(view(false,'notJoined'));
    await f.store.run('status');expect(f.last().view.configured).toBe(false);
    f.bus.publish();await settle();
    expect(f.last().view.configured).toBe(true);expect(f.service.mock.calls.map(c=>c[0])).toEqual(['status','status']);
    expect(f.clipboard).not.toHaveBeenCalled();
  });
  it('invalidates the old result and coalesces refreshes during a slow status read',async()=>{
    const f=fixture();let release!:(v:View)=>void;
    f.service.mockImplementationOnce(()=>new Promise<View>(resolve=>release=resolve));
    const old=f.store.run('status');f.bus.publish();f.bus.publish();
    expect(f.last().view.status).toBe('refreshing');
    release(view(false,'notJoined'));await old;await settle();
    expect(f.service).toHaveBeenCalledTimes(2);expect(f.last().view.configured).toBe(true);
    expect(f.snapshots.some(s=>s.view.status==='notJoined')).toBe(false);
  });
  it('clears readiness on disable and defers local refresh while backgrounded',async()=>{
    const f=fixture();await f.store.run('status');f.state.active=false;f.bus.publish();
    expect(f.last().view.configured).toBe(false);expect(f.service).toHaveBeenCalledTimes(1);
    f.service.mockResolvedValueOnce(view(false,'disabled'));f.state.active=true;f.store.refresh();await settle();
    expect(f.last().view.status).toBe('disabled');expect(f.last().busy).toBe(false);
  });
  it('does not resync an old target when settings change during enqueue, and unsubscribes on disposal',async()=>{
    const f=fixture();let release!:(v:View)=>void;
    f.service.mockImplementationOnce(()=>new Promise<View>(resolve=>release=resolve));
    const sending=f.store.run('send');await settle();f.bus.publish();release(view(true,'queued'));await sending;await settle();
    expect(f.service.mock.calls.map(c=>c[0])).toEqual(['send','status']);
    f.store.dispose();const count=f.snapshots.length;f.bus.publish();await settle();
    expect(f.snapshots).toHaveLength(count);expect(f.service).toHaveBeenCalledTimes(2);
  });
  it('publishes readiness only after the joining device has imported the grant, not when requesting approval',async()=>{
    const bus=busFixture(),publish=vi.spyOn(bus,'publish');let phase='receiving';
    const sdk=load('store/S3JoinStore',{
      '../services/pairing/PairingScanService':{PairingScanService:class{}},
      '../services/relay/S3QrCollector':{S3QrCollector:class{reset(){} progress(){return '0/0';}}},
      '../data/repositories/LocalIdentityRdbRepository':{},'../services/crypto/LocalDeviceIdentityService':{},
      '../services/clipboard/ClipboardBridgeService':{ClipboardBridgeService:class{}},
      '../services/relay/S3EnrollmentNativeFactory':{},'../services/relay/S3BootstrapTransport':{},
      '../services/relay/S3BootstrapProtocol':{JoinError},'./SettingsChangeStore':{settingsChangeStore:bus},
      '../services/relay/S3JoinController':{S3JoinController:class{async run(){return {phase,code:'',expiresAt:0,error:''};}}}
    });
    const Store=sdk.S3JoinStore as new(context:object)=>{run(action:string):Promise<unknown>};
    const store=new Store({});await store.run('confirm');expect(publish).not.toHaveBeenCalled();
    phase='joined';await store.run('poll');await store.run('poll');expect(publish).toHaveBeenCalledOnce();
  });
});
