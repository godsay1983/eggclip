import { syncModeStore } from '../store/SyncModeStore';
import { SYNC_MODE_KEY, SYNC_MODE_READY_KEY, SyncMode } from '../services/sync/SyncMode';
import { EggClipColors } from '../theme/Colors';
@Component
export struct SyncModeCard {
  @StorageProp(SYNC_MODE_KEY) private mode:string='s3';
  @StorageProp(SYNC_MODE_READY_KEY) private ready:boolean=false;
  @State private busy:boolean=false;
  @State private failed:boolean=false;
  private async select(mode:SyncMode):Promise<void>{
    const context=this.getUIContext().getHostContext();if(context===undefined || this.busy)return;
    this.busy=true;this.failed=false;
    try{await syncModeStore.select(context,mode);}catch(_){this.failed=true;}finally{this.busy=false;}
  }
  build(){
    Column({space:12}){
      Text($r('app.string.sync_mode_title')).fontSize(16).fontWeight(FontWeight.Bold).fontColor(EggClipColors.textPrimary)
      Row({space:8}){
        Button($r('app.string.sync_mode_s3')).layoutWeight(1).height(44).fontSize(14)
          .fontColor(this.mode==='s3'?EggClipColors.onPrimary:EggClipColors.textPrimary)
          .backgroundColor(this.mode==='s3'?EggClipColors.primary:EggClipColors.controlBackground)
          .enabled(this.ready && !this.busy).onClick(()=>this.select('s3'))
        Button($r('app.string.sync_mode_lan')).layoutWeight(1).height(44).fontSize(14)
          .fontColor(this.mode==='lan'?EggClipColors.onPrimary:EggClipColors.textPrimary)
          .backgroundColor(this.mode==='lan'?EggClipColors.primary:EggClipColors.controlBackground)
          .enabled(this.ready && !this.busy).onClick(()=>this.select('lan'))
      }.width('100%')
      Text($r('app.string.sync_mode_hint')).fontSize(13).lineHeight(20).fontColor(EggClipColors.textSecondary)
      if(this.failed || !this.ready){
        Button($r('app.string.sync_mode_retry')).fontSize(14).onClick(()=>this.select(this.mode==='lan'?'lan':'s3'))
      }
    }.width('100%').alignItems(HorizontalAlign.Start).padding(20).borderRadius(24).backgroundColor(EggClipColors.cardBackground)
  }
}
