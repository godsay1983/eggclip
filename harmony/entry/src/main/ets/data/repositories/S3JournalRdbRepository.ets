import { common } from '@kit.AbilityKit';
import { relationalStore } from '@kit.ArkData';
import { Database } from '../db/Database';
import { JournalStore } from '../../services/sync/S3Journal';
import { JoinError } from '../../services/relay/S3BootstrapProtocol';

export class S3JournalRdbRepository implements JournalStore {
  private context:common.Context; private key:string;
  constructor(context:common.Context,namespace:string) {
    if (!/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(namespace)) throw new JoinError('invalid');
    this.context=context; this.key=`s3_journal_v1:${namespace}`;
  }
  async read():Promise<string|null> {
    try {
      const db=await Database.getStore(this.context); const rows=await db.querySql('SELECT value FROM app_metadata WHERE key=?',[this.key]);
      try { return rows.goToFirstRow() ? rows.getString(rows.getColumnIndex('value')) : null; } finally { rows.close(); }
    } catch (_) { throw new JoinError('storage'); }
  }
  async compareAndSet(old:string|null,next:string):Promise<void> {
    try {
      const db=await Database.getStore(this.context);
      if (old===null) {
        try { await db.insert('app_metadata',{key:this.key,value:next,updated_at:Date.now()}); }
        catch (_) { if (await this.read()!==null) throw new JoinError('stale'); throw new JoinError('storage'); }
      } else {
        const predicate=new relationalStore.RdbPredicates('app_metadata'); predicate.equalTo('key',this.key).equalTo('value',old);
        if (await db.update({value:next,updated_at:Date.now()},predicate)!==1) throw new JoinError('stale');
      }
    } catch (e) { if (e instanceof JoinError) throw e; throw new JoinError('storage'); }
  }
}
