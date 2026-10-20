import { common } from '@kit.AbilityKit';
import { util } from '@kit.ArkTS';
import { AppSettings, defaultAppSettings } from '../../models/DomainModels';
import { SettingsRdbRepository } from '../../data/repositories/RdbRepositories';
import { LocalIdentityRdbRepository } from '../../data/repositories/LocalIdentityRdbRepository';
import { LocalDeviceIdentityService } from '../crypto/LocalDeviceIdentityService';
import { NativeTransfer, S3TransferNativeFactory } from '../relay/S3TransferNativeFactory';
import { JoinError } from '../relay/S3BootstrapProtocol';
import { S3Error } from '../relay/S3Protocol';
import { eventText, parseObject } from '../relay/S3ObjectProtocol';
import { Journal, Outgoing, loadJournal, updateJournal, retainReceived } from './S3Journal';
import { S3SettingsRdbRepository } from '../../data/repositories/S3SettingsRdbRepository';
import { decodeRelaySettings } from '../relay/S3SettingsService';

// Keep the existing bridge field name; entries now include both directions.
export interface S3ReceivedText { id:string; text:string; createdAt:number; deviceId:string; direction:string; delivery:string; }
export interface S3MemberView {deviceId:string;local:boolean;owner:boolean;}
export interface S3ManualView { configured:boolean; status:string; pending:number; received:S3ReceivedText[]; members:S3MemberView[]; cleanupPending?:boolean; }
export function emptyS3ManualView(status:string='ready'):S3ManualView{return {configured:false,status,pending:0,received:[],members:[]};}

// A bounded explicit or scheduled pass. It never reads or writes the system clipboard.
export class S3ManualService {
  private static syncing:boolean=false;
  private context:common.Context;private active:()=>boolean;
  constructor(context:common.Context,active:()=>boolean){this.context=context;this.active=active;}
  async run(action:string,text:string='',uploaded:(pending:number,id:string,retain:boolean)=>void=()=>{}):Promise<S3ManualView>{
    if(action!=='status' && action!=='send' && action!=='sync')throw new JoinError('invalid');
    if(action!=='sync')return this.perform(action,text);
    if(S3ManualService.syncing)throw new JoinError('busy');
    S3ManualService.syncing=true;
    try{return await this.perform(action,text,uploaded);}finally{S3ManualService.syncing=false;}
  }
  private async perform(action:string,text:string,uploaded:(pending:number,id:string,retain:boolean)=>void=()=>{}):Promise<S3ManualView>{
    if(!this.active())throw new JoinError('stale');
    const relay=decodeRelaySettings(await new S3SettingsRdbRepository(this.context).read());
    if(relay.config===null)return emptyS3ManualView('notJoined');
    if(!relay.enabled)return emptyS3ManualView('disabled');
    if(relay.joinedSpace===undefined)return emptyS3ManualView('notJoined');
    const settings=new SettingsRdbRepository(this.context);
    const policy=await settings.loadAppSettings() ?? defaultAppSettings();
    if(action!=='status' && !policy.syncEnabled)throw new JoinError('paused');
    const captured=JSON.stringify(policy);const deadline=Date.now()+45000;
    const check=async():Promise<void>=>{
      if(!this.active())throw new JoinError('stale');
      if(Date.now()>deadline)throw new JoinError('network');
      if(JSON.stringify(await settings.loadAppSettings() ?? defaultAppSettings())!==captured)throw new JoinError('stale');
      if(!this.active())throw new JoinError('stale');
    };
    const identityRepo=new LocalIdentityRdbRepository(this.context);
    const result=await new LocalDeviceIdentityService(identityRepo).ensureLocalIdentity(Date.now(),'v1');
    if(!result.ok || result.identity===undefined)throw new JoinError('identity');
    const id=result.identity;
    const native=await S3TransferNativeFactory.restore(this.context,{deviceId:id.deviceId,publicKey:id.identityPublicKey,identityRef:id.identityPrivateKeyRef},check);
    if(native===null)return emptyS3ManualView('notJoined');
    await native.check();
    await updateJournal(native.store,async(s:Journal)=>retainReceived(s,policy.historyEnabled?policy.historyLimit:0,
      policy.retentionDays>0?Date.now()-policy.retentionDays*86400000:0));
    if(action==='send'){
      const membership=await native.readMembers();
      if(membership.status!=='ready')throw new JoinError(membership.status);
      if(text.includes('eggclip-s3://join/'))throw new JoinError('clipboard');
      const now=Date.now(),seq=await identityRepo.allocateOriginSeq(now),scope=native.context.scope;
      const event=await native.protocol.sealEvent({relayVersion:1,kind:'event',spaceId:scope.spaceId,keyVersion:scope.keyVersion,
        deviceId:scope.deviceId,objectId:util.generateRandomUUID(false),revision:seq,createdAt:now,expiresAt:now+86400000},
        text,0,native.context.rootRef,native.context.identityRef);
      await native.service.enqueue(event,now,policy.historyEnabled?policy.historyLimit:0,
        policy.retentionDays>0?now-policy.retentionDays*86400000:0);
      return this.view(native,'queued',policy);
    }
    let status='ready';
    if(action==='sync'){
      try{await this.sync(native,policy,uploaded);status='synced';}
      catch(e){
        if(e instanceof JoinError && e.code==='keyUpdated'){
          const refreshed=await this.perform('status','',uploaded);refreshed.status='keyUpdated';return refreshed;
        }
        if(e instanceof JoinError && e.code==='stale')throw e;status=e instanceof JoinError || e instanceof S3Error?e.code:'network';
      }
    }
    let cleanupPending=false;
    if(action==='sync' && ['synced','capacity'].includes(status) && native.cleanup!==undefined){try{await native.cleanup();}catch(_){cleanupPending=true;}}
    const view=await this.view(native,status,policy);view.cleanupPending=view.cleanupPending===true || cleanupPending;return view;
  }
  private async sync(n:NativeTransfer,policy:AppSettings,uploaded:(pending:number,id:string,retain:boolean)=>void):Promise<void>{
    await n.refreshMembers();
    let phaseError='';
    for(let i=0;i<8;i++){
      const now=Date.now();
      await n.service.retireExpired(now);
      const task=(await loadJournal(n.store)).state.outbox[0];
      try{if(!await n.service.uploadOne(now))break;}
      catch(e){
        if(e instanceof JoinError && ['network','conflict','expired'].includes(e.code)){phaseError=e.code;break;}
        if(e instanceof JoinError)throw e;
        throw new JoinError('network');
      }
      // Report durable outbox state immediately, before downstream GET/LIST/ACK.
      // A PUT alone is not enough: uploadOne also confirms the index and local commit.
      const pending=(await loadJournal(n.store)).state.outbox.length;
      await n.check();
      const id=task===undefined?'':parseObject(task.event).header.objectId;
      try{uploaded(pending,id,policy.historyEnabled);}catch(_){/* A detached view cannot fail a committed upload. */}
    }
    if(!policy.autoReceiveEnabled){if(phaseError!=='')throw new JoinError(phaseError);return;}
    for(const peer of n.context.peers){
      const scope=n.context.scope;
      const prefix=`${scope.config.prefix}spaces/${scope.spaceId}/v${scope.keyVersion}/devices/${peer.deviceId}/indexes/`;
      await n.check();const list=await n.client.listPrefix(prefix);await n.check();
      if(list.nextToken!==null)throw new JoinError('capacity');
      const pages:number[]=[];
      for(const key of list.keys){
        const leaf=key.slice(prefix.length);
        if(!key.startsWith(prefix) || !/^(0|[1-9][0-9]*)\.json$/.test(leaf))throw new JoinError('invalid');
        const page=Number(leaf.slice(0,-5));if(!Number.isSafeInteger(page))throw new JoinError('invalid');pages.push(page);
      }
      pages.sort((a:number,b:number)=>b-a);
      for(const page of pages){
        try{await n.service.receivePage(peer.deviceId,peer.identity,page,Date.now(),policy.historyEnabled?policy.historyLimit:0);}
        catch(e){if(e instanceof JoinError){
          if(['network','notFound','conflict'].includes(e.code))phaseError=e.code;
          else if(e.code!=='expired')throw e;
        }else throw new JoinError('network');}
      }
      try{await n.service.flushAck(Date.now());}
      catch(e){if(e instanceof JoinError){
        if(['network','conflict','expired'].includes(e.code))phaseError=e.code;else throw e;
      }else throw new JoinError('network');}
      try{await n.service.receiveAck(peer.deviceId,peer.identity,Date.now());}
      catch(e){if(e instanceof JoinError){
        if(['network','conflict'].includes(e.code))phaseError=e.code;
        else if(e.code!=='expired')throw e;
      }else throw new JoinError('network');}
    }
    if(phaseError!=='')throw new JoinError(phaseError);
  }
  private async view(n:NativeTransfer,status:string,policy:AppSettings):Promise<S3ManualView>{
    const state=(await loadJournal(n.store)).state;
    const wires=policy.historyEnabled?state.history.slice():[];
    if(state.latest!==null && !wires.includes(state.latest))wires.push(state.latest);
    for(const task of state.outbox){if(!wires.includes(task.event))wires.push(task.event);}
    const received:S3ReceivedText[]=[];
    for(const wire of wires){
      const h=parseObject(wire).header;
      const pending=state.outbox.some((t)=>t.event===wire);
      if(!pending && policy.retentionDays>0 && h.createdAt+policy.retentionDays*86400000<=Date.now())continue;
      const sent=h.deviceId===n.context.scope.deviceId;
      const peer=n.context.peers.find((p)=>p.deviceId===h.deviceId);
      if(!sent && peer===undefined)continue;
      const identity=sent?n.context.scope.identity:peer!.identity;
      const opened=await n.protocol.openEvent(wire,{kind:'event',spaceId:n.context.scope.spaceId,keyVersion:n.context.scope.keyVersion,
        deviceId:h.deviceId,objectId:h.objectId,identity},n.context.rootRef,Math.min(Date.now(),h.expiresAt-1));
      received.push({id:h.objectId,text:eventText(opened.data),createdAt:h.createdAt,deviceId:h.deviceId,
        direction:sent?'sent':'received',delivery:!sent?'received':(state.expiredEvents ?? []).includes(h.objectId)?'expired':
          pending?(h.expiresAt<=Date.now()?'expired':'pending'):'uploaded'});
    }
    received.sort((a:S3ReceivedText,b:S3ReceivedText)=>b.createdAt-a.createdAt || b.deviceId.localeCompare(a.deviceId) || b.id.localeCompare(a.id));
    await n.check();
    let retained=0;const limit=policy.historyEnabled?Math.max(1,policy.historyLimit):1;
    const snapshot=await n.readMembers();
    const owner=n.context.owner();const members:S3MemberView[]=snapshot.members.map((p):S3MemberView=>({deviceId:p.deviceId,local:p.deviceId===n.context.scope.deviceId,owner:p.deviceId===owner.deviceId}));
    members.sort((a:S3MemberView,b:S3MemberView)=>a.deviceId<b.deviceId?-1:a.deviceId>b.deviceId?1:0);
    if(snapshot.status!=='ready' && ['ready','synced','queued','keyUpdated'].includes(status))status=snapshot.status;
    let cleanupPending=false;
    try{cleanupPending=n.readCleanupPending===undefined?false:await n.readCleanupPending();}catch(_){cleanupPending=true;}
    return {configured:true,status,cleanupPending,pending:state.outbox.length,members,received:received.filter((v:S3ReceivedText)=>{
      if(state.outbox.some((task:Outgoing)=>parseObject(task.event).header.objectId===v.id))return true;
      retained++;return retained<=limit;
    })};
  }
}
