import { common } from '@kit.AbilityKit';
import { relationalStore } from '@kit.ArkData';
import { Database } from '../db/Database';
import { JournalStore } from '../../services/sync/S3Journal';
import { S3SettingsMetadata, S3SettingsError } from '../../services/relay/S3SettingsService';

export class S3SettingsRdbRepository implements S3SettingsMetadata, JournalStore {
  private context: common.Context;
  private key:string;
  constructor(context: common.Context, key:string='s3_relay_settings_v1') { this.context = context; this.key=key; }
  async read(): Promise<string | null> {
    try {
      const db = await Database.getStore(this.context);
      const result = await db.querySql('SELECT value FROM app_metadata WHERE key = ?', [this.key]);
      try { return result.goToFirstRow() ? result.getString(result.getColumnIndex('value')) : null; }
      finally { result.close(); }
    } catch (_) { throw new S3SettingsError('storage'); }
  }
  async compareAndSet(previous: string | null, next: string): Promise<void> {
    try {
      const db = await Database.getStore(this.context);
      if (previous === null) {
        // A uniqueness conflict means another writer initialized the setting first.
        try { await db.insert('app_metadata', { key: this.key, value: next, updated_at: Date.now() }); }
        catch (_) { if (await this.read() !== null) throw new S3SettingsError('stale'); throw new S3SettingsError('storage'); }
      } else {
        const predicate = new relationalStore.RdbPredicates('app_metadata');
        predicate.equalTo('key', this.key).equalTo('value', previous);
        const count = await db.update({ value: next, updated_at: Date.now() }, predicate);
        if (count !== 1) throw new S3SettingsError('stale');
      }
    } catch (error) {
      if (error instanceof S3SettingsError) throw error;
      throw new S3SettingsError('storage');
    }
  }
}
