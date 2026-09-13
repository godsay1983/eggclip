import { writable } from 'svelte/store';
import { relayManualApi,type RelayManualView } from '$lib/api/relay-manual';
type ManualApi=Pick<typeof relayManualApi,'run'|'copy'> & Partial<Pick<typeof relayManualApi,'remove'>>;
export function createRelayManualStore(api:ManualApi=relayManualApi){
  let busy=false;
  let disposed=false;
  let pendingStatus:string|undefined;
  let readingProgress=false,progressPending=false;
  let operation=0;
  let view:RelayManualView={configured:false,status:'ready',pending:0,received:[]};
  const state=writable({view,busy});
  function publish(){if(!disposed)state.set({view,busy});}
  async function run(action:'status'|'send'|'sync'){
    if(busy||disposed)return;busy=true;publish();
    operation++;
    const status=action==='status'?pendingStatus:undefined;
    if(action==='status')pendingStatus=undefined;
    let enqueued=false;
    try{
      view=await api.run(action);if(disposed)return;
      if(status && view.configured)view={...view,status};
      publish();if(action==='send'&&view.status==='queued'){enqueued=true;view=await api.run('sync');}
    }
    catch(error){
      if(!(error==='busy' && enqueued))
        view={...view,status:typeof error==='string'?error:'network',received:['stale','notJoined','identity'].includes(String(error))?[]:view.received};
    }
    finally{operation++;busy=false;publish();if(pendingStatus!==undefined&&!disposed)void run('status');}
  }
  async function uploaded(){
    if(disposed)return;progressPending=true;if(readingProgress)return;
    readingProgress=true;
    try{
      while(progressPending&&!disposed){
        progressPending=false;const captured=operation;
        try{
          // A local-only read can run while the user command waits on network.
          const current=await api.run('status');
          if(!disposed&&captured===operation&&current.configured){
            view={...current,status:current.pending===0?'uploaded':'uploading'};publish();
          }
        }catch(_){/* Leave the last confirmed count; never guess successful dequeue. */}
      }
    }finally{readingProgress=false;}
  }
  async function remove(deviceId:string,spaceId:string,keyVersion:number){
    if(busy||disposed||!api.remove)return;
    if(view.spaceId!==spaceId||view.keyVersion!==keyVersion){view={...view,status:'stale'};publish();return;}
    busy=true;operation++;publish();
    try{
      await api.remove(deviceId,spaceId,keyVersion);
      view={...await api.run('status'),status:'rotationPending'};
      publish();pendingStatus=undefined;
      if(!disposed)view=await api.run('sync');
    }catch(error){view={...view,status:typeof error==='string'?error:'storage'};}
    finally{operation++;busy=false;publish();if(pendingStatus!==undefined&&!disposed)void run('status');}
  }
  return {subscribe:state.subscribe,run,uploaded,remove,background(status:string){
    if(disposed)return;pendingStatus=status;if(!busy)void run('status');
  },dispose(){disposed=true;pendingStatus=undefined;},async copy(id:string){
    if(disposed)return;
    const item=view.received.find(v=>v.id===id);if(!item)return;
    try{await api.copy(item.id);view={...view,status:'copied'};}catch(_){view={...view,status:'clipboard'};}publish();
  }};
}
