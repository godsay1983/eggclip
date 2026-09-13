import { common } from '@kit.AbilityKit';
import { relationalStore } from '@kit.ArkData';
import { Database } from '../db/Database';
import { S3SettingsMetadata, S3SettingsError } from '../../services/relay/S3SettingsService';

const KEY: string = 's3_relay_settings_v1';
export class S3SettingsRdbRepository implements S3SettingsMetadata {
  private context: common.Context;
  constructor(context: common.Context) { this.context = context; }
  async read(): Promise<string | null> {
    try {
      const db = await Database.getStore(this.context);
      const result = await db.querySql('SELECT value FROM app_metadata WHERE key = ?', [KEY]);
      try { return result.goToFirstRow() ? result.getString(result.getColumnIndex('value')) : null; }
      finally { result.close(); }
    } catch (_) { throw new S3SettingsError('storage'); }
  }
  async compareAndSet(previous: string | null, next: string): Promise<void> {
    try {
      const db = await Database.getStore(this.context);
      if (previous === null) {
        // A uniqueness conflict means another writer initialized the setting first.
        try { await db.insert('app_metadata', { key: KEY, value: next, updated_at: Date.now() }); }
        catch (_) { if (await this.read() !== null) throw new S3SettingsError('stale'); throw new S3SettingsError('storage'); }
      } else {
        const predicate = new relationalStore.RdbPredicates('app_metadata');
        predicate.equalTo('key', KEY).equalTo('value', previous);
        const count = await db.update({ value: next, updated_at: Date.now() }, predicate);
        if (count !== 1) throw new S3SettingsError('stale');
      }
    } catch (error) {
      if (error instanceof S3SettingsError) throw error;
      throw new S3SettingsError('storage');
    }
  }
}
