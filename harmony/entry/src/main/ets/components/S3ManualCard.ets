import { S3ManualStore } from '../store/S3ManualStore';
import { S3ManualView, S3ReceivedText, S3MemberView, emptyS3ManualView } from '../services/sync/S3ManualService';
import { EggClipColors } from '../theme/Colors';
import { APP_FOREGROUND_STORAGE_KEY } from '../utils/AppLifecycle';
import { matchesClipboardText, clipboardExcerpt } from '../utils/ClipboardSearch';

@Component
export struct S3ManualCard {
  @Prop devicesOnly:boolean=false;
  private store:S3ManualStore|null=null;
  private active:boolean=false;
  @State private view:S3ManualView=emptyS3ManualView();
  @State private busy:boolean=false;
  @State private searchQuery:string='';
  @State private expanded:boolean=true;
  @State private membersExpanded:boolean=true;
  @StorageLink(APP_FOREGROUND_STORAGE_KEY) @Watch('foregroundChanged') private foreground:boolean=false;
  aboutToAppear():void{
    this.active=true;
    const context=this.getUIContext().getHostContext();
    if(context!==undefined)this.store=new S3ManualStore(context,()=>this.active && this.foreground,
      (view:S3ManualView,busy:boolean)=>{this.view=view;this.busy=busy;});
    this.store?.refresh();
  }
  private foregroundChanged():void{if(this.active && this.foreground)this.store?.refresh();}
  private filteredRecords():S3ReceivedText[]{return this.view.received.filter((item:S3ReceivedText)=>matchesClipboardText(item.text,this.searchQuery));}
  aboutToDisappear():void{this.active=false;this.store?.dispose();this.store=null;this.view=emptyS3ManualView();}
  private text(key:string):string{
    const manager=this.getUIContext().getHostContext()?.resourceManager;
    try{return manager?.getStringByNameSync(`relay_manual_${key}`) ?? '';}
    catch(_){return manager?.getStringByNameSync('relay_manual_network') ?? '';}
  }
  build(){
    Column({space:12}){
      Text(this.devicesOnly?this.text('members'):this.text('title')).fontSize(18).fontWeight(FontWeight.Bold).fontColor(EggClipColors.textPrimary)
      if(this.expanded){
        Text(this.text(this.view.status)).fontSize(13).fontColor(EggClipColors.textSecondary)
        if(this.view.cleanupPending){Text($r('app.string.relay_cleanup_pending')).fontSize(13).fontColor(EggClipColors.textSecondary)}
        if(!this.devicesOnly){Text(`${this.text('pending')} ${this.view.pending}`).fontSize(13).fontColor(EggClipColors.textSecondary)}
        if(this.devicesOnly && this.view.members.length>0){
          Button(`${this.text('members')} · ${this.view.members.length}/5`).fontSize(13)
            .fontColor(EggClipColors.textPrimary).backgroundColor(EggClipColors.controlBackground)
            .onClick(()=>{this.membersExpanded=!this.membersExpanded;})
          if(this.membersExpanded){
            ForEach(this.view.members,(member:S3MemberView)=>{
              Text(`${this.text(member.local?'this_device':member.owner?'space_owner':'member')} · #${member.deviceId.slice(-8)}`)
                .fontSize(12).fontColor(EggClipColors.textSecondary)
            },(member:S3MemberView)=>member.deviceId)
            Text(this.text('member_notice')).fontSize(12).lineHeight(19).fontColor(EggClipColors.textSecondary)
          }
        }
        if(!this.devicesOnly){
        Text(this.text('send')).fontSize(13).fontColor(EggClipColors.textPrimary)
        Flex({wrap:FlexWrap.Wrap}){
          Row(){
            PasteButton({text:PasteDescription.PASTE,buttonType:ButtonType.Capsule})
              .height(42).fontSize(14).enabled(!this.busy && this.foreground && this.view.configured && !['revoked','keyPending','membershipPending'].includes(this.view.status))
              .onClick((_event:ClickEvent,result:PasteButtonOnClickResult)=>{if(result===PasteButtonOnClickResult.SUCCESS)this.store?.run('send');})
          }.margin({right:8,bottom:8})
          Button(this.text('sync')).height(42).fontSize(14).margin({right:8,bottom:8})
            .fontColor(EggClipColors.onPrimary).backgroundColor(EggClipColors.primary)
            .enabled(!this.busy && this.foreground && this.view.configured).onClick(()=>this.store?.run('sync'))
        }
        if(this.busy){LoadingProgress().width(24).height(24)}
        TextInput({text:this.searchQuery,placeholder:$r('app.string.clipboard_search')})
          .width('100%').height(44).maxLength(256).fontSize(14).borderRadius(14)
          .fontColor(EggClipColors.textPrimary).backgroundColor(EggClipColors.controlBackground)
          .onChange((value:string)=>{this.searchQuery=value;})
        if(this.searchQuery.trim().length>0){Text($r('app.string.clipboard_search_count',this.filteredRecords().length)).fontSize(12).fontColor(EggClipColors.textSecondary)}
        if(this.filteredRecords().length===0){Text(this.searchQuery.trim().length>0?$r('app.string.clipboard_search_empty'):this.text('empty')).fontSize(13).fontColor(EggClipColors.textSecondary)}
        ForEach(this.filteredRecords(),(item:S3ReceivedText)=>{
          Column({space:8}){
            Text(`${this.text(item.direction==='sent'?'local_sent':'remote_received')} · ${this.text(`record_${item.delivery}`)}`)
              .fontSize(12).fontColor(EggClipColors.textSecondary)
            Text(clipboardExcerpt(item.text,this.searchQuery)).fontSize(14).lineHeight(22).fontColor(EggClipColors.textPrimary)
            Text(new Date(item.createdAt).toLocaleString()).fontSize(11).fontColor(EggClipColors.textSecondary)
            Button(this.text('copy')).height(40).fontSize(13).enabled(!this.busy && this.foreground)
              .fontColor(EggClipColors.textPrimary).backgroundColor(EggClipColors.controlBackground).onClick(()=>this.store?.copy(item.id))
          }.alignItems(HorizontalAlign.Start).width('100%').padding(12).borderRadius(12).backgroundColor(EggClipColors.controlBackground)
        },(item:S3ReceivedText)=>`${item.id}:${item.delivery}`)
        }
      }
    }.width('100%').alignItems(HorizontalAlign.Start).padding(16).borderRadius(20).backgroundColor(EggClipColors.cardBackground)
  }
}
