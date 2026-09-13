import { describe,it,expect,vi } from 'vitest';
import { get } from 'svelte/store';
import { createRelayManualStore } from './stores/relay-manual';
import type { RelayManualView } from './api/relay-manual';

const view=(status='ready'):RelayManualView=>({configured:true,status,pending:0,received:[]});
describe('explicit S3 application controls',()=>{
  it('removes only the confirmed epoch, refreshes released slots and synchronizes without copying',async()=>{
    let epoch=1;
    const api={run:vi.fn(async()=>({...view(),spaceId:'space',keyVersion:epoch})),copy:vi.fn(async()=>{}),remove:vi.fn(async()=>{epoch++;})};
    const store=createRelayManualStore(api);await store.run('status');
    await store.remove('old-device','space',1);
    expect(api.remove).toHaveBeenCalledWith('old-device','space',1);expect(get(store).view.keyVersion).toBe(2);
    expect(api.run).toHaveBeenCalledWith('sync');expect(api.copy).not.toHaveBeenCalled();
    await store.remove('old-device','space',1);expect(api.remove).toHaveBeenCalledTimes(1);expect(get(store).view.status).toBe('stale');
    store.dispose();await store.remove('another','space',2);expect(api.remove).toHaveBeenCalledTimes(1);
  });
  it('retains the old list when removal cannot safely save a new key',async()=>{
    const api={run:vi.fn(async()=>({...view(),spaceId:'space',keyVersion:1})),copy:vi.fn(async()=>{}),remove:vi.fn(async()=>{throw 'spaceKey';})};
    const store=createRelayManualStore(api);await store.run('status');await store.remove('old-device','space',1);
    expect(get(store).view.keyVersion).toBe(1);expect(get(store).view.status).toBe('spaceKey');expect(get(store).busy).toBe(false);
    expect(api.run).toHaveBeenCalledTimes(1);
  });
  it('refreshes a committed count without waiting for a slow receive pass and preserves it on later failure',async()=>{
    let finish!:(value:RelayManualView)=>void;
    const api={run:vi.fn(async(action:string)=>{
      if(action==='send')return {...view('queued'),pending:1};
      if(action==='sync')return new Promise<RelayManualView>(resolve=>finish=resolve);
      return view();
    }),copy:vi.fn(async()=>{})};
    const store=createRelayManualStore(api);const sending=store.run('send');
    await vi.waitFor(()=>expect(api.run).toHaveBeenCalledWith('sync'));
    await store.uploaded();expect(get(store).busy).toBe(true);expect(get(store).view.pending).toBe(0);expect(get(store).view.status).toBe('uploaded');
    finish(view('network'));await sending;expect(get(store).view.pending).toBe(0);expect(get(store).view.status).toBe('network');
  });
  it('never guesses a successful count after a failed progress read or a late disposed notification',async()=>{
    const api={run:vi.fn(async()=>({...view(),pending:2})),copy:vi.fn(async()=>{})};const store=createRelayManualStore(api);
    await store.run('status');api.run.mockRejectedValueOnce('stale');await store.uploaded();expect(get(store).view.pending).toBe(2);
    store.dispose();await store.uploaded();expect(api.run).toHaveBeenCalledTimes(2);
  });
  it('refreshes on native updates without network or clipboard access, and unsubscribes safely',async()=>{
    const api={run:vi.fn(async()=>view()),copy:vi.fn(async()=>{})};const store=createRelayManualStore(api);
    store.background('synced');await vi.waitFor(()=>expect(get(store).busy).toBe(false));
    expect(api.run).toHaveBeenCalledWith('status');expect(get(store).view.status).toBe('synced');expect(api.copy).not.toHaveBeenCalled();
    store.dispose();store.background('network');expect(api.run).toHaveBeenCalledOnce();
  });
  it('keeps a successful enqueue when a background sync already owns the network pass',async()=>{
    const api={run:vi.fn(async(action:string)=>{if(action==='sync')throw 'busy';return {...view('queued'),pending:1};}),copy:vi.fn(async()=>{})};
    const store=createRelayManualStore(api);await store.run('send');expect(get(store).view.status).toBe('queued');expect(get(store).view.pending).toBe(1);
  });
  it('does not poll and status does not start network actions',async()=>{
    const api={run:vi.fn(async()=>view()),copy:vi.fn(async()=>{})};
    const store=createRelayManualStore(api);expect(api.run).not.toHaveBeenCalled();
    await store.run('status');expect(api.run.mock.calls).toHaveLength(1);expect(api.run).toHaveBeenCalledWith('status');
  });
  it('publishes durable enqueue before starting network and retains the queue on network failure',async()=>{
    const observed:string[]=[];
    const api={run:vi.fn(async(action:string)=>action==='send'?{...view('queued'),pending:1}:{...view('network'),pending:1}),copy:vi.fn(async()=>{})};
    const store=createRelayManualStore(api);const off=store.subscribe(s=>observed.push(s.view.status));
    await store.run('send');off();
    expect(api.run.mock.calls.map(c=>c[0])).toEqual(['send','sync']);expect(observed).toContain('queued');
    expect(get(store).view.pending).toBe(1);expect(get(store).busy).toBe(false);
  });
  it('does not upload after a failed local enqueue and clears stale display data',async()=>{
    const api={run:vi.fn(async()=>{throw 'storage';}),copy:vi.fn(async()=>{})};
    const store=createRelayManualStore(api);await store.run('send');expect(api.run).toHaveBeenCalledTimes(1);
    expect(get(store).view.status).toBe('storage');expect(get(store).view.received).toEqual([]);
  });
  it('copies only explicitly selected received text, never on receipt',async()=>{
    const api={run:vi.fn(async():Promise<RelayManualView>=>({...view(),received:[{id:'test',text:'synthetic',createdAt:1,deviceId:'peer',direction:'received',delivery:'received'}]})),copy:vi.fn(async()=>{})};
    const store=createRelayManualStore(api);await store.run('sync');expect(api.copy).not.toHaveBeenCalled();
    await store.copy('missing');expect(api.copy).not.toHaveBeenCalled();await store.copy('test');expect(api.copy).toHaveBeenCalledWith('test');
  });
});
