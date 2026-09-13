import { writable } from 'svelte/store';
import { relayManualApi,type RelayManualView } from '$lib/api/relay-manual';
export function createRelayManualStore(api=relayManualApi){
  let busy=false;
  let view:RelayManualView={configured:false,status:'ready',pending:0,received:[]};
  const state=writable({view,busy});
  function publish(){state.set({view,busy});}
  return {subscribe:state.subscribe,async run(action:'status'|'send'|'sync'){
    if(busy)return;busy=true;publish();
    try{view=await api.run(action);publish();if(action==='send'&&view.status==='queued'){view=await api.run('sync');}}
    catch(error){view={...view,status:typeof error==='string'?error:'network',received:[]};}
    finally{busy=false;publish();}
  },async copy(id:string){
    const item=view.received.find(v=>v.id===id);if(!item)return;
    try{await api.copy(item.text);view={...view,status:'copied'};}catch(_){view={...view,status:'clipboard'};}publish();
  }};
}
