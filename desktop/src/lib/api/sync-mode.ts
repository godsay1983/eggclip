import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';

export type SyncMode = 's3' | 'lan';
export const getSyncMode = () => invoke<SyncMode>('get_sync_mode');
export const setSyncMode = (mode: SyncMode) => invoke<SyncMode>('set_sync_mode', { mode });
export const onSyncModeChanged = (callback: (mode: SyncMode) => void) =>
  listen<SyncMode>('sync-mode-changed', event => callback(event.payload));
