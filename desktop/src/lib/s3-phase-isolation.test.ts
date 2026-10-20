import { describe, it, expect, vi } from 'vitest';
import { readFileSync } from 'node:fs';
import ts from 'typescript';

class JoinError extends Error { constructor(readonly code:string){super(code);} }
function fixture(uploadError:string, ackError='') {
  const exports:Record<string,unknown>={};
  const source=readFileSync('../harmony/entry/src/main/ets/services/sync/S3ManualService.ets','utf8');
  new Function('exports','require',ts.transpileModule(source,{compilerOptions:{
    module:ts.ModuleKind.CommonJS,target:ts.ScriptTarget.ES2020
  }}).outputText)(exports,(name:string)=>{
    if(name==='./S3Journal')return {loadJournal:async()=>({state:{outbox:[]}})};
    if(name.endsWith('S3BootstrapProtocol'))return {JoinError};
    return {};
  });
  const prefix='eggclip/spaces/s/v1/devices/peer/indexes/';
  const native={
    refreshMembers:vi.fn(async()=>{}),check:vi.fn(async()=>{}),store:{},
    context:{scope:{spaceId:'s',keyVersion:1,config:{prefix:'eggclip/'}},peers:[{deviceId:'peer',identity:'pinned'}]},
    client:{listPrefix:vi.fn(async()=>({keys:[prefix+'0.json'],nextToken:null}))},
    service:{
      retireExpired:vi.fn(async()=>{}),
      uploadOne:vi.fn(async()=>{if(uploadError)throw new JoinError(uploadError);return false;}),
      receivePage:vi.fn(async()=>1),
      flushAck:vi.fn(async()=>{if(ackError)throw new JoinError(ackError);return false;}),
      receiveAck:vi.fn(async()=>true)
    }
  };
  const Service=exports.S3ManualService as new(context:object,active:()=>boolean)=>{
    sync(n:typeof native,policy:{autoReceiveEnabled:boolean;historyEnabled:boolean;historyLimit:number},
      uploaded:()=>void):Promise<void>;
  };
  return {native,run:()=>new Service({},()=>true).sync(native,
    {autoReceiveEnabled:true,historyEnabled:true,historyLimit:50},()=>{})};
}
describe('actual Harmony sync phase isolation',()=>{
  it('continues receiving after an upload network failure while preserving the error',async()=>{
    const f=fixture('network');await expect(f.run()).rejects.toThrow('network');
    expect(f.native.service.receivePage).toHaveBeenCalledOnce();
    expect(f.native.service.receiveAck).toHaveBeenCalledOnce();
  });
  it('continues receipt downloads after ACK publication fails',async()=>{
    const f=fixture('','conflict');await expect(f.run()).rejects.toThrow('conflict');
    expect(f.native.service.receivePage).toHaveBeenCalledOnce();
    expect(f.native.service.receiveAck).toHaveBeenCalledOnce();
  });
  it.each(['stale','identity','storage','revoked'])('does not bypass %s safety failures',async(code)=>{
    const f=fixture(code);await expect(f.run()).rejects.toThrow(code);
    expect(f.native.client.listPrefix).not.toHaveBeenCalled();
  });
});
