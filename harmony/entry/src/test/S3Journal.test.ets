import {describe,expect,it} from '@ohos/hypium';
import { Journal, JournalStore, loadJournal, updateJournal } from '../main/ets/services/sync/S3Journal';
import { S3JournalRdbRepository } from '../main/ets/data/repositories/S3JournalRdbRepository';
import { S3TransferService } from '../main/ets/services/sync/S3TransferService';
import { S3ObjectTransport } from '../main/ets/services/relay/S3ObjectTransport';
import { JoinError } from '../main/ets/services/relay/S3BootstrapProtocol';
import { S3TransferNativeFactory } from '../main/ets/services/relay/S3TransferNativeFactory';
class MemoryJournal implements JournalStore {
  value:string|null=null;
  async read():Promise<string|null>{return this.value;}
  async compareAndSet(old:string|null,next:string):Promise<void>{if(this.value!==old)throw new JoinError('stale');this.value=next;}
}
export default function s3JournalTest(){
  describe('S3Journal',()=>{
    it('concurrent_changes_are_not_lost_and_unknown_versions_fail_closed',0,async()=>{
      const store=new MemoryJournal();
      await Promise.all([updateJournal(store,async(s:Journal)=>{s.publishedSeq++;}),updateJournal(store,async(s:Journal)=>{s.publishedSeq++;})]);
      expect((await loadJournal(store)).state.publishedSeq).assertEqual(2);
      store.value='{"version":99}';let failed=false;
      try{await loadJournal(store);}catch(_){failed=true;}expect(failed).assertTrue();
    });
    it('native_transfer_types_are_available_without_starting_network',0,()=>{
      expect(typeof S3JournalRdbRepository).assertEqual('function');
      expect(typeof S3TransferService).assertEqual('function');
      expect(typeof S3ObjectTransport).assertEqual('function');
      expect(typeof S3TransferNativeFactory).assertEqual('function');
    });
  });
}
