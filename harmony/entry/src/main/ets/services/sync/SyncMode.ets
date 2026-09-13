export type SyncMode = 's3' | 'lan';
export const SYNC_MODE_KEY:string='eggclipSyncMode';
export const SYNC_MODE_READY_KEY:string='eggclipSyncModeReady';
export function parseSyncMode(raw:string|null):SyncMode {
  if(raw===null || raw==='s3')return 's3';
  if(raw==='lan')return 'lan';
  throw new Error('storage');
}
export class SyncModeState {
  mode:SyncMode='s3'; ready:boolean=false; epoch:number=0;
  apply(mode:SyncMode):void{if(!this.ready || this.mode!==mode)this.epoch++;this.mode=mode;this.ready=true;}
  isS3():boolean{return this.ready && this.mode==='s3';}
  isLan():boolean{return this.ready && this.mode==='lan';}
}
export const syncModeState:SyncModeState=new SyncModeState();
