import { common } from '@kit.AbilityKit';
import { S3SettingsRdbRepository } from '../data/repositories/S3SettingsRdbRepository';
import { SyncMode, parseSyncMode, syncModeState, SYNC_MODE_KEY, SYNC_MODE_READY_KEY } from '../services/sync/SyncMode';
import { settingsChangeStore } from './SettingsChangeStore';
class SyncModeStore {
  private busy:boolean=false;
  async load(context:common.Context):Promise<void>{
    const mode=parseSyncMode(await new S3SettingsRdbRepository(context,'sync_mode_v1').read());
    this.publish(mode);
  }
  private publish(mode:SyncMode):void {
    syncModeState.apply(mode);
    AppStorage.setOrCreate<string>(SYNC_MODE_KEY,mode);
    AppStorage.setOrCreate<boolean>(SYNC_MODE_READY_KEY,true);
    settingsChangeStore.publish();
  }
  async select(context:common.Context,mode:SyncMode):Promise<void>{
    if(this.busy)throw new Error('busy');this.busy=true;
    try {
      const repo=new S3SettingsRdbRepository(context,'sync_mode_v1');
      const previous=await repo.read();parseSyncMode(previous);
      if(previous!==mode)await repo.compareAndSet(previous,mode);
      this.publish(mode);
    }finally{this.busy=false;}
  }
}
export const syncModeStore:SyncModeStore=new SyncModeStore();
