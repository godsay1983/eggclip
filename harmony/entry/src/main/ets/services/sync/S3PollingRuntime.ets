import { common } from '@kit.AbilityKit';
import { JoinError } from '../relay/S3BootstrapProtocol';
import { settingsChangeStore } from '../../store/SettingsChangeStore';
import { s3TransferChangeStore } from '../../store/S3TransferChangeStore';
import { S3ManualService } from './S3ManualService';
import { S3PollingRunner, S3PollResult, memberFingerprint } from './S3Polling';

// Ability-scoped, not tied to the homepage or an expanded card.
export class S3PollingRuntime {
  private runner:S3PollingRunner;
  private readonly settingsListener=(_revision:number):void=>{this.runner.wake();};
  constructor(context:common.Context) {
    this.runner=new S3PollingRunner(async(active:()=>boolean):Promise<S3PollResult>=>{
      const revision=settingsChangeStore.revision();
      try {
        const view=await new S3ManualService(context,active).run('sync','',(pending:number,id:string,retain:boolean):void=>{
          if(active() && revision===settingsChangeStore.revision())s3TransferChangeStore.uploaded({pending,settingsRevision:revision,id,retain});
        });
        return {status:view.status,fingerprint:`${view.status}:${view.pending}:${view.received.map((v)=>v.id).join(',')}:${memberFingerprint(view.members)}`};
      }catch(e){const status=e instanceof JoinError?e.code:'network';return {status,fingerprint:status};}
    },(status:string):void=>s3TransferChangeStore.publish(status));
    settingsChangeStore.subscribe(this.settingsListener);
  }
  setForeground(value:boolean):void {this.runner.setForeground(value);}
  dispose():void {settingsChangeStore.unsubscribe(this.settingsListener);this.runner.dispose();}
}
