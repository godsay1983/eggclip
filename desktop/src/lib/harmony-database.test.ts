import { describe, it, expect, vi } from 'vitest';
import { readFileSync } from 'node:fs';
import ts from 'typescript';

interface Store { id:number; }
interface DatabaseApi { getStore(context:object):Promise<Store>; resetCacheForTest():void; }
// Execute the actual ArkTS database entrypoint; replace only platform open/migration dependencies.
function fixture(){
  const native:Store={id:1};
  const open=vi.fn(async()=>native);
  const migrate=vi.fn(async()=>{});
  const exports:Record<string,unknown>={};
  const source=readFileSync('../harmony/entry/src/main/ets/data/db/Database.ets','utf8');
  const js=ts.transpileModule(source,{compilerOptions:{module:ts.ModuleKind.CommonJS,target:ts.ScriptTarget.ES2020}}).outputText;
  new Function('exports','require',js)(exports,(name:string)=>{
    if(name==='@kit.ArkData')return {relationalStore:{getRdbStore:open}};
    if(name==='./DbConstants')return {STORE_CONFIG:{}};
    if(name==='./MigrationRunner')return {MigrationRunner:class{migrate=migrate;}};
    throw new Error('Unexpected dependency');
  });
  return {db:exports.Database as DatabaseApi,native,open,migrate};
}
describe('Harmony shared database initialization',()=>{
  it('opens and migrates only once for concurrent startup callers, then caches success',async()=>{
    const f=fixture();let release!:()=>void;
    f.migrate.mockImplementation(()=>new Promise<void>(r=>{release=r;}));
    const calls=[f.db.getStore({}),f.db.getStore({}),f.db.getStore({})];
    await Promise.resolve();expect(f.open).toHaveBeenCalledTimes(1);expect(f.migrate).toHaveBeenCalledTimes(1);
    release();expect(await Promise.all(calls)).toEqual([f.native,f.native,f.native]);
    expect(await f.db.getStore({})).toBe(f.native);expect(f.open).toHaveBeenCalledTimes(1);
  });
  it.each(['open','migrate'] as const)('shares %s failure, never caches a partial store, and allows retry',async(stage)=>{
    const f=fixture();f[stage].mockRejectedValueOnce(new Error('synthetic failure'));
    const result=await Promise.allSettled([f.db.getStore({}),f.db.getStore({}),f.db.getStore({})]);
    expect(result.every(r=>r.status==='rejected')).toBe(true);expect(f.open).toHaveBeenCalledTimes(1);
    expect(await f.db.getStore({})).toBe(f.native);expect(f.open).toHaveBeenCalledTimes(2);
  });
  it('does not let a late initialization repopulate a reset test cache',async()=>{
    const f=fixture();let release!:()=>void;
    f.migrate.mockImplementationOnce(()=>new Promise<void>(r=>{release=r;}));
    const old=f.db.getStore({});const rejected=expect(old).rejects.toThrow('invalidated');await Promise.resolve();
    f.db.resetCacheForTest();const current=await f.db.getStore({});release();await rejected;
    expect(await f.db.getStore({})).toBe(current);expect(f.open).toHaveBeenCalledTimes(2);
  });
});
