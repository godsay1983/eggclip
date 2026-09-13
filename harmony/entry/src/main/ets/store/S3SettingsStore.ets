import { common } from '@kit.AbilityKit';
import { util } from '@kit.ArkTS';
import { S3SettingsRdbRepository } from '../data/repositories/S3SettingsRdbRepository';
import { S3CredentialAssetStore } from '../services/relay/S3CredentialAssetStore';
import { S3NativeSettingsProbe } from '../services/relay/S3SettingsProbe';
import { S3SettingsService, S3SettingsView, S3SettingsError } from '../services/relay/S3SettingsService';
import { S3RelayConfig } from '../models/S3RelayConfig';
import { S3Credentials, S3Error } from '../services/relay/S3Protocol';
import { settingsChangeStore } from './SettingsChangeStore';

export interface S3SettingsSnapshot { view: S3SettingsView | null; status: string; }
export class S3SettingsStore {
  private service: S3SettingsService;
  private current: S3SettingsView | null = null;
  private busy: boolean = false;
  constructor(context: common.Context) {
    this.service = new S3SettingsService(new S3SettingsRdbRepository(context), new S3CredentialAssetStore(),
      new S3NativeSettingsProbe(), () => util.generateRandomUUID(false).toLowerCase());
  }
  private async run(action: () => Promise<S3SettingsView | null>, success: string): Promise<S3SettingsSnapshot> {
    if (this.busy) return { view: this.current, status: 'stale' };
    this.busy = true;
    try {
      const view = await action();
      if (view !== null) this.current = view;
      if (success === 'saved' || success === 'disabled') settingsChangeStore.publish();
      return { view: this.current, status: success };
    } catch (error) {
      const code = error instanceof S3SettingsError || error instanceof S3Error ? error.code : 'storage';
      const known: string[] = ['stale', 'credentials', 'storage', 'invalidInput', 'cleanup', 'timeout', 'unauthorized'];
      return { view: this.current, status: known.includes(code) ? code : 'network' };
    } finally { this.busy = false; }
  }
  load(): Promise<S3SettingsSnapshot> { return this.run(() => this.service.load(), 'idle'); }
  save(config: S3RelayConfig, pair: S3Credentials | null, enabled: boolean): Promise<S3SettingsSnapshot> {
    return this.run(async () => {
      if (this.current === null) throw new S3SettingsError('storage');
      return this.service.save(this.current.generation, config, pair, enabled);
    }, 'saved');
  }
  disable(): Promise<S3SettingsSnapshot> {
    return this.run(async () => {
      if (this.current === null) throw new S3SettingsError('storage');
      return this.service.disable(this.current.generation);
    }, 'disabled');
  }
  test(): Promise<S3SettingsSnapshot> {
    return this.run(async () => {
      if (this.current === null) throw new S3SettingsError('storage');
      await this.service.test(this.current.generation);
      return null;
    }, 'tested');
  }
}
