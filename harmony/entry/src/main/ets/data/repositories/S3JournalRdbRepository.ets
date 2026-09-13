import { common } from '@kit.AbilityKit';
import { relationalStore } from '@kit.ArkData';
import { Database } from '../db/Database';
import { JournalStore } from '../../services/sync/S3Journal';
import { JoinError } from '../../services/relay/S3BootstrapProtocol';
import { util } from '@kit.ArkTS';
import { S3ChunkedJournal, JournalRows } from '../../services/sync/S3ChunkedJournal';
export interface JournalSettingCondition { key:string; value:string|null; }

// Small signed roster, using the same settings-bound CAS transaction as the journal manifest.
export class S3MembershipRdbRepository implements JournalStore {
  private rows:RdbJournalRows;private key:string;
  constructor(context:common.Context,namespace:string,check:()=>Promise<void>,conditions:JournalSettingCondition[],head:boolean=false){
    if(!/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(namespace))throw new JoinError('invalid');
    this.key=`${head?'s3_head_v1':'s3_membership_v1'}:${namespace}`;this.rows=new RdbJournalRows(context,check,conditions);
  }
  read():Promise<string|null>{return this.rows.read(this.key);}
  async compareAndSet(old:string|null,next:string):Promise<void>{
    if(next.length>4096)throw new JoinError('capacity');await this.rows.compareAndSet(this.key,old,next);
  }
}

export class S3JournalRdbRepository implements JournalStore {
  private journal:S3ChunkedJournal;
  constructor(context:common.Context,namespace:string,check:()=>Promise<void>=async()=>{},conditions:JournalSettingCondition[]=[]) {
    if (!/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(namespace)) throw new JoinError('invalid');
    this.journal=new S3ChunkedJournal(new RdbJournalRows(context,check,conditions),`s3_journal_v1:${namespace}`,()=>util.generateRandomUUID(false));
  }
  static async captureSettings(context:common.Context):Promise<JournalSettingCondition[]>{
    const db=await Database.getStore(context);const result:JournalSettingCondition[]=[];
    for(const key of ['s3_relay_settings_v1','appSettings']){
      const rows=await db.querySql('SELECT value FROM app_metadata WHERE key=?',[key]);
      try{result.push({key,value:rows.goToFirstRow()?rows.getString(0):null});}finally{rows.close();}
    }
    return result;
  }
  read():Promise<string|null>{return this.journal.read();}
  compareAndSet(old:string|null,next:string):Promise<void>{return this.journal.compareAndSet(old,next);}
}
class RdbJournalRows implements JournalRows {
  private context:common.Context;
  private check:()=>Promise<void>;
  private conditions:JournalSettingCondition[];
  constructor(context:common.Context,check:()=>Promise<void>,conditions:JournalSettingCondition[]){this.context=context;this.check=check;this.conditions=conditions;}
  async read(key:string):Promise<string|null> {
    try {
      const db=await Database.getStore(this.context); const rows=await db.querySql('SELECT value FROM app_metadata WHERE key=?',[key]);
      try { return rows.goToFirstRow() ? rows.getString(rows.getColumnIndex('value')) : null; } finally { rows.close(); }
    } catch (_) { throw new JoinError('storage'); }
  }
  async compareAndSet(key:string,old:string|null,next:string):Promise<void> {
    try {
      const db=await Database.getStore(this.context);
      await this.check();
      if(!key.includes(':chunk:') && this.conditions.length>0){
        // No await inside this short transaction: settings and the manifest commit share one snapshot.
        // A failed begin must never roll back another user's transaction.
        db.beginTransaction();
        try{
          for(const condition of this.conditions){
            const rows=db.querySqlSync('SELECT value FROM app_metadata WHERE key=?',[condition.key]);
            try{const value=rows.goToFirstRow()?rows.getString(0):null;if(value!==condition.value)throw new JoinError('stale');}finally{rows.close();}
          }
          const head=db.querySqlSync('SELECT value FROM app_metadata WHERE key=?',[key]);
          try{if((head.goToFirstRow()?head.getString(0):null)!==old)throw new JoinError('stale');}finally{head.close();}
          if(old===null){
            db.insertSync('app_metadata',{key,value:next,updated_at:Date.now()});
          }else{
            const predicate=new relationalStore.RdbPredicates('app_metadata');predicate.equalTo('key',key).equalTo('value',old);
            if(db.updateSync({value:next,updated_at:Date.now()},predicate)!==1)throw new JoinError('stale');
          }
          db.commit();
        }catch(e){db.rollBack();if(e instanceof JoinError)throw e;throw new JoinError('storage');}
        return;
      }
      if (old===null) {
        try { await db.insert('app_metadata',{key,value:next,updated_at:Date.now()}); }
        catch (_) { if (await this.read(key)!==null) throw new JoinError('stale'); throw new JoinError('storage'); }
      } else {
        const predicate=new relationalStore.RdbPredicates('app_metadata'); predicate.equalTo('key',key).equalTo('value',old);
        if (await db.update({value:next,updated_at:Date.now()},predicate)!==1) throw new JoinError('stale');
      }
    } catch (e) { if (e instanceof JoinError) throw e; throw new JoinError('storage'); }
  }
  async remove(key:string):Promise<void>{const db=await Database.getStore(this.context);await db.executeSql('DELETE FROM app_metadata WHERE key=?',[key]);}
}
