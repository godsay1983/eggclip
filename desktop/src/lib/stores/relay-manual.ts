import { writable } from 'svelte/store';
import { relayManualApi,type RelayManualView } from '$lib/api/relay-manual';
export function createRelayManualStore(api=relayManualApi){
  let busy=false;
  let disposed=false;
  let pendingStatus:string|undefined;
  let view:RelayManualView={configured:false,status:'ready',pending:0,received:[]};
  const state=writable({view,busy});
  function publish(){if(!disposed)state.set({view,busy});}
  async function run(action:'status'|'send'|'sync'){
    if(busy||disposed)return;busy=true;publish();
    const status=action==='status'?pendingStatus:undefined;
    if(action==='status')pendingStatus=undefined;
    try{
      view=await api.run(action);if(disposed)return;
      if(status && view.configured)view={...view,status};
      publish();if(action==='send'&&view.status==='queued')view=await api.run('sync');
    }
    catch(error){
      if(!(error==='busy' && action==='send' && view.status==='queued'))
        view={...view,status:typeof error==='string'?error:'network',received:[]};
    }
    finally{busy=false;publish();if(pendingStatus!==undefined&&!disposed)void run('status');}
  }
  return {subscribe:state.subscribe,run,background(status:string){
    if(disposed)return;pendingStatus=status;if(!busy)void run('status');
  },dispose(){disposed=true;pendingStatus=undefined;},async copy(id:string){
    if(disposed)return;
    const item=view.received.find(v=>v.id===id);if(!item)return;
    try{await api.copy(item.text);view={...view,status:'copied'};}catch(_){view={...view,status:'clipboard'};}publish();
  }};
}
