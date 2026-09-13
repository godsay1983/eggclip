import { common } from '@kit.AbilityKit';
import { relationalStore } from '@kit.ArkData';
import { Database } from '../db/Database';
import { JoinLedger } from '../../services/relay/S3BootstrapLedger';
import { JoinError } from '../../services/relay/S3BootstrapProtocol';

function key(id: string): string {
  if (!/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(id)) throw new JoinError('invalid');
  return `s3_bootstrap_owner_v1:${id}`;
}
export class S3BootstrapRdbRepository implements JoinLedger {
  private context: common.Context;
  constructor(context: common.Context) { this.context = context; }
  async read(id: string): Promise<string | null> {
    const name = key(id);
    try {
      const db = await Database.getStore(this.context);
      const result = await db.querySql('SELECT value FROM app_metadata WHERE key=?', [name]);
      try { return result.goToFirstRow() ? result.getString(result.getColumnIndex('value')) : null; }
      finally { result.close(); }
    } catch (_) { throw new JoinError('storage'); }
  }
  async compareAndSet(id: string, previous: string | null, next: string): Promise<void> {
    const name = key(id);
    try {
      const db = await Database.getStore(this.context);
      if (previous === null) {
        try { await db.insert('app_metadata', { key: name, value: next, updated_at: Date.now() }); }
        catch (_) { if (await this.read(id) !== null) throw new JoinError('stale'); throw new JoinError('storage'); }
      } else {
        const predicate = new relationalStore.RdbPredicates('app_metadata');
        predicate.equalTo('key', name).equalTo('value', previous);
        const count = await db.update({ value: next, updated_at: Date.now() }, predicate);
        if (count !== 1) throw new JoinError('stale');
      }
    } catch (error) { if (error instanceof JoinError) throw error; throw new JoinError('storage'); }
  }
}
