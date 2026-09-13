import { S3JoinStore } from '../store/S3JoinStore';
import { S3JoinSnapshot, emptyS3JoinSnapshot } from '../services/relay/S3JoinController';
import { EggClipColors } from '../theme/Colors';
import { APP_FOREGROUND_STORAGE_KEY } from '../utils/AppLifecycle';

@Component
export struct S3EnrollmentCard {
  onJoined: () => void = () => {};
  private store: S3JoinStore | null = null;
  private timer: number = -1;
  private active: boolean = false;
  @State private view: S3JoinSnapshot = emptyS3JoinSnapshot();
  @State private busy: boolean = false;
  @State private scanProgress:string='';
  @State private now: number = Date.now();
  @StorageLink(APP_FOREGROUND_STORAGE_KEY) private foreground: boolean = false;
  aboutToAppear(): void {
    const context = this.getUIContext().getHostContext();
    if (context !== undefined) this.store = new S3JoinStore(context);
    this.active = true;
    this.timer = setInterval(() => {
      this.now = Date.now();
      if (this.active && this.foreground && this.view.phase === 'receiving' && this.now < this.view.expiresAt) this.perform('poll');
    }, 3000);
  }
  aboutToDisappear(): void {
    this.active = false; if (this.timer !== -1) clearInterval(this.timer);
    this.store?.dispose(); this.store = null;
  }
  private text(key: string): string {
    try { return this.getUIContext().getHostContext()?.resourceManager.getStringByNameSync(`relay_join_${key}`) ?? key; }
    catch (_) { return key; }
  }
  private async perform(action: string): Promise<void> {
    if (this.busy || !this.active) return;
    if (this.store === null) { this.showError('initialization'); return; }
    if (!this.foreground) { this.showError('foreground'); return; }
    this.busy = true;
    const store = this.store;
    try {
      const previous = this.view.phase;
      const next = action === 'paste' ? await store.pasteInvitation() : action==='scan'?await store.scanInvitation():await store.run(action);
      if (!this.active || this.store !== store) return;
      this.scanProgress=store.scanProgress();
      this.view = next; if (next.phase === 'joined' && previous !== 'joined') this.onJoined();
    } finally { if(this.active) this.busy = false; }
  }
  private showError(error: string): void {
    this.view = { phase:this.view.phase, code:this.view.code, expiresAt:this.view.expiresAt, error };
  }
  build() {
    Column({ space: 10 }) {
      Text(this.text('title')).fontSize(15).fontWeight(FontWeight.Bold).fontColor(EggClipColors.textPrimary)
      Text(this.text('notice')).fontSize(12).lineHeight(19).fontColor(EggClipColors.textSecondary)
      if (this.view.phase.length === 0) {
        Row({space:12}){
          Button($r('app.string.relay_scan')).height(44).fontSize(14).enabled(!this.busy && this.foreground)
            .fontColor(EggClipColors.onPrimary).backgroundColor(EggClipColors.primary).onClick(()=>this.perform('scan'))
          PasteButton({ text: PasteDescription.PASTE, buttonType: ButtonType.Capsule })
            .fontSize(14).height(44).enabled(!this.busy && this.foreground)
            .onClick((_event: ClickEvent, result: PasteButtonOnClickResult) => {
              if (result === PasteButtonOnClickResult.SUCCESS) this.perform('paste');
              else this.showError('clipboardPermission');
            })
        }.width('100%').alignItems(VerticalAlign.Center)
        if(this.scanProgress!=='' && this.scanProgress!=='0/0'){
          Text(this.scanProgress).fontSize(14).fontColor(EggClipColors.textPrimary)
          Text($r('app.string.relay_scan_next')).fontSize(13).fontColor(EggClipColors.textSecondary)
          Button(this.text('cancel')).onClick(()=>this.perform('cancel'))
        }
      } else {
        Text(this.text(this.view.phase)).fontSize(13).lineHeight(20).fontColor(EggClipColors.textSecondary)
        Text(this.view.code).fontSize(28).fontWeight(FontWeight.Bold).fontColor(EggClipColors.textPrimary)
        if (this.view.phase !== 'joined') {
          Text(`${this.text('expires')} ${Math.max(0, Math.ceil((this.view.expiresAt - this.now) / 1000))} s`)
            .fontSize(12).fontColor(EggClipColors.textSecondary)
        }
        if (this.view.phase === 'review') {
          Button(this.text('request')).width('100%').enabled(!this.busy && this.now < this.view.expiresAt)
            .fontColor(EggClipColors.onPrimary).backgroundColor(EggClipColors.primary).onClick(() => this.perform('confirm'))
        }
        Button(this.text('cancel')).width('100%').enabled(!this.busy)
          .fontColor(EggClipColors.textPrimary).backgroundColor(EggClipColors.controlBackground).onClick(() => this.perform('cancel'))
      }
      if (this.busy) {
        Row({ space:8 }) { LoadingProgress().width(24).height(24); Text(this.text('working')).fontSize(12).fontColor(EggClipColors.textSecondary) }
      }
      if (this.view.error.length > 0) { Text(this.text(this.view.error)).fontSize(12).lineHeight(19).fontColor(EggClipColors.textSecondary) }
      if (this.view.expiresAt > 0 && this.now >= this.view.expiresAt && this.view.phase !== 'joined') {
        Text(this.text('expired')).fontSize(12).fontColor(EggClipColors.textSecondary)
      }
    }.width('100%').alignItems(HorizontalAlign.Start).padding({ top: 12 })
  }
}
