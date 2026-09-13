import { common } from '@kit.AbilityKit';
import { ClipboardBridgeService } from '../services/clipboard/ClipboardBridgeService';
import { S3ManualService, S3ManualView, S3ReceivedText, emptyS3ManualView } from '../services/sync/S3ManualService';
import { JoinError } from '../services/relay/S3BootstrapProtocol';
import { settingsChangeStore } from './SettingsChangeStore';
import { s3TransferChangeStore, S3UploadProgress } from './S3TransferChangeStore';

export class S3ManualStore {
  private service:S3ManualService;private clipboard:ClipboardBridgeService=new ClipboardBridgeService();
  private busy:boolean=false;private disposed:boolean=false;private view:S3ManualView=emptyS3ManualView();
  private changed:(view:S3ManualView,busy:boolean)=>void;
  private active:()=>boolean;
  private revision:number=0;
  private refreshPending:boolean=false;
  private transferStatus:string='';
  private readonly uploadListener=(progress:S3UploadProgress):void=>{
    if(progress.settingsRevision===settingsChangeStore.revision())this.uploaded(progress.pending,progress.id,progress.retain);
  };
  private uploaded(pending:number,id:string='',retain:boolean=true):void {
    if(this.disposed || !this.active() || !this.view.configured || !Number.isInteger(pending) || pending<0)return;
    const records=this.view.received.filter((v:S3ReceivedText)=>retain || v.id!==id).map((v:S3ReceivedText):S3ReceivedText=>{
      return {id:v.id,text:v.text,createdAt:v.createdAt,deviceId:v.deviceId,direction:v.direction,
        delivery:v.id===id && v.direction==='sent'?'uploaded':v.delivery};
    });
    this.view={configured:this.view.configured,status:pending===0?'uploaded':'uploading',pending,received:records,members:this.view.members};
    this.publish();
  }
  private readonly transferListener=(status:string):void=>{
    if(this.disposed)return;
    this.transferStatus=status;this.refreshPending=true;
    if(!this.busy && this.active()){this.refreshPending=false;this.run('status');}
  };
  private readonly settingsListener=(_revision:number):void=>{this.refresh();};
  constructor(context:common.Context,active:()=>boolean,changed:(view:S3ManualView,busy:boolean)=>void){
    this.active=active;
    this.service=new S3ManualService(context,()=>!this.disposed && active());this.changed=changed;
    settingsChangeStore.subscribe(this.settingsListener);
    s3TransferChangeStore.subscribe(this.transferListener);
    s3TransferChangeStore.subscribeUploads(this.uploadListener);
  }
  private publish():void{if(!this.disposed)this.changed(this.view,this.busy);}
  refresh():void{
    if(this.disposed)return;
    this.revision++;this.refreshPending=true;this.transferStatus='';
    this.view=emptyS3ManualView('refreshing');this.publish();
    if(!this.busy && this.active()){this.refreshPending=false;this.run('status');}
  }
  async run(action:string):Promise<void>{
    if(this.busy || this.disposed)return;this.busy=true;this.publish();
    const revision=this.revision;
    const uploaded=(pending:number,id:string,retain:boolean):void=>{if(revision===this.revision)this.uploaded(pending,id,retain);};
    let enqueued=false;
    try{
      let text='';
      // This must be the first platform operation after the real PasteButton authorization.
      if(action==='send'){
        const read=await this.clipboard.readPlainTextAfterPasteButton();
        if(!read.ok || read.text===undefined)throw new JoinError('clipboard');text=read.text;
      }
      const next=await this.service.run(action,text,uploaded);
      if(this.disposed || revision!==this.revision)return;
      this.view=next;
      if(action==='status' && this.view.configured && this.transferStatus!=='' && this.view.status==='ready')this.view.status=this.transferStatus;
      this.transferStatus='';this.publish();
      if(action==='send' && this.view.status==='queued'){
        enqueued=true;
        const synced=await this.service.run('sync','',uploaded);
        if(!this.disposed && revision===this.revision)this.view=synced;
      }
    }catch(e){
      if(this.disposed || revision!==this.revision)return;
      const status=e instanceof JoinError?e.code:'network';
      // A background pass is already draining the durable queue; enqueue succeeded.
      if(status==='busy' && enqueued)return;
      if(status==='stale' || status==='notJoined' || status==='identity')this.view=emptyS3ManualView(status);
      else this.view={configured:this.view.configured,status,pending:this.view.pending,received:this.view.received,members:this.view.members};
    }
    finally{
      this.busy=false;this.publish();
      if(this.refreshPending && !this.disposed && this.active()){this.refreshPending=false;this.run('status');}
    }
  }
  async copy(id:string):Promise<void>{
    if(this.busy || this.disposed)return;
    const item=this.view.received.find((v)=>v.id===id);if(item===undefined)return;
    try{const result=await this.clipboard.writePlainTextByUserAction(item.text);this.view.status=result.ok?'copied':'clipboard';}
    catch(_){this.view.status='clipboard';}
    this.publish();
  }
  dispose():void{this.disposed=true;this.revision++;this.refreshPending=false;settingsChangeStore.unsubscribe(this.settingsListener);s3TransferChangeStore.unsubscribe(this.transferListener);s3TransferChangeStore.unsubscribeUploads(this.uploadListener);this.view=emptyS3ManualView();}
}
