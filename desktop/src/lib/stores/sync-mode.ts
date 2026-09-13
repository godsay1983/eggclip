import { writable } from 'svelte/store';
import { getSyncMode, setSyncMode, onSyncModeChanged, type SyncMode } from '../api/sync-mode';
export type { SyncMode } from '../api/sync-mode';
const state = writable<{mode:SyncMode;ready:boolean;busy:boolean;error:boolean}>({mode:'s3',ready:false,busy:false,error:false});
let subscribed = false;
export const syncMode = {
  subscribe: state.subscribe,
  async load() {
    try {
      if (!subscribed) { await onSyncModeChanged(mode => state.set({mode,ready:true,busy:false,error:false})); subscribed = true; }
      const mode = await getSyncMode(); state.set({mode,ready:true,busy:false,error:false});
    } catch { state.update(s=>({...s,error:true})); }
  },
  async select(mode:SyncMode) {
    state.update(s=>({...s,busy:true,error:false}));
    try { const value=await setSyncMode(mode);state.set({mode:value,ready:true,busy:false,error:false}); }
    catch { await this.load();state.update(s=>({...s,busy:false,error:true})); }
  }
};
