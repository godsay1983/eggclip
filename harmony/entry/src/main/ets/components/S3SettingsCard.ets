import { S3SettingsStore, S3SettingsSnapshot } from '../store/S3SettingsStore';
import { S3SettingsView } from '../services/relay/S3SettingsService';
import { S3RelayConfig } from '../models/S3RelayConfig';
import { S3Credentials } from '../services/relay/S3Protocol';
import { EggClipColors } from '../theme/Colors';
import { EggClipSpacing } from '../theme/Spacing';
import { S3EnrollmentCard } from './S3EnrollmentCard';

@Component
export struct S3SettingsCard {
  private store: S3SettingsStore | null = null;
  private view: S3SettingsView | null = null;
  @State private expanded: boolean = false;
  @State private ready: boolean = false;
  @State private busy: boolean = false;
  @State private configured: boolean = false;
  @State private status: string = 'idle';
  @State private endpoint: string = '';
  @State private region: string = '';
  @State private bucket: string = '';
  @State private prefix: string = 'eggclip/';
  @State private pathStyle: boolean = true;
  @State private relayEnabled: boolean = false;
  @State private accessKey: string = '';
  @State private secretKey: string = '';
  @State private dirty: boolean = false;

  aboutToAppear(): void {
    const context = this.getUIContext().getHostContext();
    if (context !== undefined) { this.store = new S3SettingsStore(context); this.perform('load'); }
  }
  aboutToDisappear(): void { this.accessKey = ''; this.secretKey = ''; }
  private text(name: string): string {
    try { return this.getUIContext().getHostContext()?.resourceManager.getStringByNameSync(name) ?? name; }
    catch (_) { return name; }
  }
  private async perform(action: string): Promise<void> {
    if (this.busy || this.store === null) return;
    this.busy = true;
    try {
      let result: S3SettingsSnapshot;
      if (action === 'save') {
        const config: S3RelayConfig = { schemaVersion: 1, endpoint: this.endpoint.trim(), region: this.region.trim(),
          bucket: this.bucket.trim(), prefix: this.prefix.trim(), pathStyle: this.pathStyle };
        const pair: S3Credentials | null = this.accessKey === '' && this.secretKey === '' ? null :
          { accessKey: this.accessKey.trim(), secretKey: this.secretKey };
        result = await this.store.save(config, pair, this.relayEnabled);
        this.accessKey = ''; this.secretKey = '';
      } else if (action === 'test') { result = await this.store.test(); }
      else if (action === 'disable') { result = await this.store.disable(); }
      else { result = await this.store.load(); }
      this.status = result.status;
      this.ready = result.view !== null;
      if (result.view !== null) {
        this.configured = result.view.credentialsConfigured;
        if (this.view === null || this.view.generation !== result.view.generation || action === 'load') {
          this.view = result.view;
          this.endpoint = result.view.config?.endpoint ?? '';
          this.region = result.view.config?.region ?? '';
          this.bucket = result.view.config?.bucket ?? '';
          this.prefix = result.view.config?.prefix ?? 'eggclip/';
          this.pathStyle = result.view.config?.pathStyle ?? true;
          this.relayEnabled = result.view.enabled;
          this.dirty = false;
        }
      }
    } finally { this.busy = false; }
  }

  @Builder
  private Field(label: string, value: string, changed: (value: string) => void, secret: boolean = false) {
    Column({ space: 5 }) {
      Text(label).fontSize(12).fontColor(EggClipColors.textSecondary).width('100%')
      TextInput({ text: value })
        .type(secret ? InputType.Password : InputType.Normal)
        .maxLength(256)
        .height(44)
        .fontColor(EggClipColors.textPrimary)
        .backgroundColor(EggClipColors.controlBackground)
        .enabled(this.ready && !this.busy)
        .onChange((next: string) => { changed(next); this.dirty = true; this.status = 'idle'; })
    }.width('100%').alignItems(HorizontalAlign.Start)
  }

  build() {
    Column({ space: 12 }) {
      Button(this.text('relay_title'))
        .width('100%').fontSize(15).fontWeight(FontWeight.Bold)
        .fontColor(EggClipColors.textPrimary).backgroundColor(Color.Transparent)
        .onClick(() => { this.expanded = !this.expanded; })
      if (this.expanded) {
        Text(this.text('relay_notice')).fontSize(12).lineHeight(19).fontColor(EggClipColors.textSecondary)
        S3EnrollmentCard({ onJoined: () => { this.perform('load'); } })
        this.Field(this.text('relay_endpoint'), this.endpoint, (value: string) => { this.endpoint = value; })
        this.Field(this.text('relay_region'), this.region, (value: string) => { this.region = value; })
        this.Field(this.text('relay_bucket'), this.bucket, (value: string) => { this.bucket = value; })
        this.Field(this.text('relay_prefix'), this.prefix, (value: string) => { this.prefix = value; })
        Row({ space: 12 }) {
          Text(this.text('relay_pathStyle')).fontSize(13).fontColor(EggClipColors.textPrimary).layoutWeight(1)
          Toggle({ type: ToggleType.Switch, isOn: this.pathStyle }).enabled(this.ready && !this.busy)
            .onChange((value: boolean) => { this.pathStyle = value; this.dirty = true; })
        }.width('100%')
        Text(this.text(this.configured ? 'relay_credentialsSaved' : 'relay_credentialsNeeded'))
          .fontSize(12).lineHeight(19).fontColor(EggClipColors.textSecondary)
        this.Field('Access Key', this.accessKey, (value: string) => { this.accessKey = value; }, true)
        this.Field('Secret Key', this.secretKey, (value: string) => { this.secretKey = value; }, true)
        Row({ space: 12 }) {
          Text(this.text('relay_enabled')).fontSize(13).fontColor(EggClipColors.textPrimary).layoutWeight(1)
          Toggle({ type: ToggleType.Switch, isOn: this.relayEnabled }).enabled(this.ready && !this.busy)
            .onChange((value: boolean) => { this.relayEnabled = value; this.dirty = true; })
        }.width('100%')
        Button(this.text('common_save')).width('100%').enabled(this.ready && !this.busy)
          .fontColor(EggClipColors.onPrimary).backgroundColor(EggClipColors.primary).onClick(() => { this.perform('save'); })
        Button(this.text('relay_test')).width('100%').enabled(this.ready && !this.busy && !this.dirty && this.configured)
          .fontColor(EggClipColors.textPrimary).backgroundColor(EggClipColors.controlBackground).onClick(() => { this.perform('test'); })
        Button(this.text('relay_disable')).width('100%').enabled(this.ready && !this.busy && (this.view?.enabled ?? false))
          .fontColor(EggClipColors.textSecondary).backgroundColor(EggClipColors.controlBackground).onClick(() => { this.perform('disable'); })
        if (this.busy) { LoadingProgress().width(24).height(24) }
        else if (this.status !== 'idle') {
          Text(this.text(`relay_${this.status}`)).fontSize(12).lineHeight(19).fontColor(EggClipColors.textSecondary).width('100%')
        }
        if (!this.ready || this.status === 'stale') {
          Button(this.text('relay_reload')).enabled(!this.busy).onClick(() => { this.perform('load'); })
        }
      }
    }
    .width('100%').alignItems(HorizontalAlign.Start).padding(EggClipSpacing.cardPadding)
    .backgroundColor(EggClipColors.cardBackground).borderRadius(EggClipSpacing.radiusMedium)
  }
}
