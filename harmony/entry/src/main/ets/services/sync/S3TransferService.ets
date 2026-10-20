import { S3ObjectProtocol, ObjectHeader, ObjectContext, ObjectCheckpoint, SealedObject, IndexData, IndexEntry, AckData, parseObject, objectPath, nextCheckpoint } from '../relay/S3ObjectProtocol';
import { JoinError } from '../relay/S3BootstrapProtocol';
import { JournalStore, Journal, Publication, Outgoing, Seen, loadJournal, updateJournal, rememberEvent, recordCheckpoint, reserveRevision, acknowledgedRange, recordReceived, retainReceived } from './S3Journal';
export interface ObjectDownload { wire:string;etag:string; }
export interface ObjectTransport { get(path:string):Promise<ObjectDownload|null>; put(path:string,wire:string,etag:string|null):Promise<void>; }
export interface TransferIdentity { spaceId:string;keyVersion:number;deviceId:string;publicKey:string;identityRef:string;rootRef:string; }

// Explicit single-step API. Automatic scheduling and clipboard effects are deliberately absent.
export class S3TransferService {
  private store:JournalStore; private network:ObjectTransport; private protocol:S3ObjectProtocol; private local:TransferIdentity;
  constructor(store:JournalStore,network:ObjectTransport,protocol:S3ObjectProtocol,local:TransferIdentity) {
    this.store=store;this.network=network;this.protocol=protocol;
    this.local={spaceId:local.spaceId,keyVersion:local.keyVersion,deviceId:local.deviceId,publicKey:local.publicKey,identityRef:local.identityRef,rootRef:local.rootRef};
  }
  private context(kind:string,device:string,id:string,identity:string):ObjectContext {
    return {kind,spaceId:this.local.spaceId,keyVersion:this.local.keyVersion,deviceId:device,objectId:id,identity};
  }
  private header(kind:string,id:string,revision:number,now:number):ObjectHeader {
    return {relayVersion:1,kind,spaceId:this.local.spaceId,keyVersion:this.local.keyVersion,deviceId:this.local.deviceId,objectId:id,revision,createdAt:now,expiresAt:now+86400000};
  }
  async enqueue(event:SealedObject,now:number,historyLimit:number=0,cutoff:number=0):Promise<void> {
    const wire=JSON.stringify(event);
    const snapshot=parseObject(wire);
    await this.retireExpired(now);
    await this.protocol.openEvent(wire,this.context('event',this.local.deviceId,snapshot.header.objectId,this.local.publicKey),this.local.rootRef,now);
    await updateJournal(this.store,async(s:Journal)=>{
      if (rememberEvent(s,snapshot)) {
        s.outbox.push({event:wire,index:null});
        if(historyLimit>0)s.history.push(wire);
      }
      retainReceived(s,historyLimit,cutoff);
    });
  }
  async retireExpired(now:number):Promise<void> {
    await updateJournal(this.store,async(s:Journal)=>{
      const remaining:Outgoing[]=[];
      for(const task of s.outbox){
        const h=parseObject(task.event).header;
        if(h.expiresAt>now){remaining.push(task);continue;}
        // Authenticate local terminal state; this never permits expired network delivery.
        await this.protocol.openEvent(task.event,this.context('event',this.local.deviceId,h.objectId,this.local.publicKey),
          this.local.rootRef,h.expiresAt-1);
        if(s.history.includes(task.event)){
          if(s.expiredEvents===undefined)s.expiredEvents=[];
          if(!s.expiredEvents.includes(h.objectId))s.expiredEvents.push(h.objectId);
        }
      }
      s.outbox=remaining;
    });
  }
  private async putExact(path:string,wire:string,etag:string|null):Promise<void> {
    try { await this.network.put(path,wire,etag); }
    catch (e) {
      if (!(e instanceof JoinError)) throw new JoinError('network');
      if (e.code!=='conflict') throw e;
      if ((await this.network.get(path))?.wire!==wire) throw new JoinError('conflict');
    }
  }
  async uploadOne(now:number):Promise<boolean> {
    await this.retireExpired(now);
    const task=(await loadJournal(this.store)).state.outbox[0]; if (task===undefined) return false;
    const event=parseObject(task.event);
    await this.protocol.openEvent(task.event,this.context('event',this.local.deviceId,event.header.objectId,this.local.publicKey),this.local.rootRef,now);
    await this.putExact(objectPath(event.header),task.event,null);
    if (task.index===null) {
      const page=Math.floor((event.header.revision-1)/128).toString(); const header=this.header('index',page,1,Math.max(now,event.header.createdAt)); const path=objectPath(header);
      const remote=await this.network.get(path); let previous:SealedObject|null=null; let data:IndexData={entries:[]};
      if (remote!==null) {
        const parsed=parseObject(remote.wire);
        const opened=await this.protocol.openIndex(remote.wire,this.context('index',this.local.deviceId,page,this.local.publicKey),this.local.rootRef,Math.min(now,parsed.header.expiresAt-1));
        previous=opened.object;data=opened.data;
      }
      data.entries=data.entries.filter((e:IndexEntry)=>e.expiresAt>now);
      const old=data.entries.find((e:IndexEntry)=>e.seq===event.header.revision || e.eventId===event.header.objectId);
      if (old!==undefined) {
        if (old.seq!==event.header.revision || old.eventId!==event.header.objectId || old.createdAt!==event.header.createdAt || old.expiresAt!==event.header.expiresAt) throw new JoinError('equivocation');
      } else data.entries.push({seq:event.header.revision,eventId:event.header.objectId,createdAt:event.header.createdAt,expiresAt:event.header.expiresAt});
      data.entries.sort((a:IndexEntry,b:IndexEntry)=>a.seq-b.seq);
      await updateJournal(this.store,async(s:Journal)=>{
        const row=s.outbox.find((v:Outgoing)=>v.event===task.event); if (row===undefined || row.index!==null) return;
        if (previous!==null) recordCheckpoint(s,previous);
        else if (s.checkpoints.some((v:ObjectCheckpoint)=>v.path===path)) throw new JoinError('rollback');
        header.revision=reserveRevision(s,path,previous?.header.revision ?? 0);
        const index=await this.protocol.sealIndex(header,data,this.local.rootRef,this.local.identityRef);
        row.index={wire:JSON.stringify(index),etag:remote?.etag ?? null};
      });
    }
    const publication=(await loadJournal(this.store)).state.outbox.find((v:Outgoing)=>v.event===task.event)?.index;
    if (publication===undefined || publication===null) return true;
    const index=parseObject(publication.wire);
    try { await this.putExact(objectPath(index.header),publication.wire,publication.etag); }
    catch (e) {
      if (e instanceof JoinError && e.code==='conflict') await updateJournal(this.store,async(s:Journal)=>{ const row=s.outbox.find((v:Outgoing)=>v.event===task.event); if (row!==undefined && row.index?.wire===publication.wire) row.index=null; });
      if (e instanceof JoinError) throw e;
      throw new JoinError('network');
    }
    await updateJournal(this.store,async(s:Journal)=>{
      recordCheckpoint(s,index);s.outbox=s.outbox.filter((v:Outgoing)=>v.event!==task.event);s.publishedSeq=Math.max(s.publishedSeq,event.header.revision);
    }); return true;
  }
  async receivePage(device:string,identity:string,page:number,now:number,historyLimit:number):Promise<number> {
    if (device===this.local.deviceId || !Number.isInteger(historyLimit) || historyLimit<0 || historyLimit>100) throw new JoinError('invalid');
    const h=this.header('index',page.toString(),1,now); h.deviceId=device; const path=objectPath(h);
    const remote=await this.network.get(path); if (remote===null) return 0;
    const opened=await this.protocol.openIndex(remote.wire,this.context('index',device,page.toString(),identity),this.local.rootRef,now);
    const state=(await loadJournal(this.store)).state;
    nextCheckpoint(opened.object,state.checkpoints.find((v:ObjectCheckpoint)=>v.path===path) ?? null);
    let received=0;
    for (const entry of opened.data.entries) {
      if (entry.expiresAt<=now) continue;
      const current=(await loadJournal(this.store)).state;
      const old=current.seen.find((v:Seen)=>v.deviceId===device && v.seq===entry.seq);
      if (old!==undefined) { if (old.eventId!==entry.eventId) throw new JoinError('equivocation'); continue; }
      if (received===8) return received;
      const h=this.header('event',entry.eventId,entry.seq,entry.createdAt);h.deviceId=device;
      const content=await this.network.get(objectPath(h)); if (content===null) throw new JoinError('notFound');
      const event=(await this.protocol.openEvent(content.wire,this.context('event',device,entry.eventId,identity),this.local.rootRef,now)).object;
      if (JSON.stringify(event.header)!==JSON.stringify(h)) throw new JoinError('target');
      await updateJournal(this.store,async(s:Journal)=>{
        if (rememberEvent(s,event)) {
          recordReceived(s,content.wire,historyLimit);
        }
      });received++;
    }
    await updateJournal(this.store,async(s:Journal)=>{recordCheckpoint(s,opened.object);});
    await this.prepareAck(device,now);return received;
  }
  private async prepareAck(device:string,now:number):Promise<void> {
    const h=this.header('ack',device,1,now),path=objectPath(h);
    if ((await loadJournal(this.store)).state.acknowledgements.some((v:Publication)=>parseObject(v.wire).header.objectId===device)) return;
    const remote=await this.network.get(path);let previous:SealedObject|null=null;let previousRange:AckData|null=null;
    if (remote!==null) {
      const parsed=parseObject(remote.wire);
      const opened=await this.protocol.openAck(remote.wire,this.context('ack',this.local.deviceId,device,this.local.publicKey),this.local.rootRef,Math.min(now,parsed.header.expiresAt-1),0,9007199254740991);
      previous=opened.object;previousRange=opened.data;
    }
    await updateJournal(this.store,async(s:Journal)=>{
      if (s.acknowledgements.some((v:Publication)=>parseObject(v.wire).header.objectId===device)) return;
      const range=acknowledgedRange(s,device,now);if (range===null) return;
      if (previous!==null) recordCheckpoint(s,previous);
      else if (s.checkpoints.some((v:ObjectCheckpoint)=>v.path===path)) throw new JoinError('rollback');
      if (previousRange!==null && range.throughSeq<previousRange.throughSeq) throw new JoinError('rollback');
      if (previousRange!==null && previousRange.fromSeq===range.fromSeq && previousRange.throughSeq===range.throughSeq && previous!==null && previous.header.expiresAt>now) return;
      h.revision=reserveRevision(s,path,previous?.header.revision ?? 0);
      const data:AckData={fromSeq:range.fromSeq,throughSeq:range.throughSeq};
      const ack=await this.protocol.sealAck(h,data,this.local.rootRef,this.local.identityRef);
      s.acknowledgements.push({wire:JSON.stringify(ack),etag:remote?.etag ?? null});
    });
  }
  async flushAck(now:number):Promise<boolean> {
    // Remove expired staged ACKs first. Fresh ranges are rebuilt with a new revision/nonce.
    const expired=(await loadJournal(this.store)).state.acknowledgements.filter((v:Publication)=>parseObject(v.wire).header.expiresAt<=now);
    for(const old of expired){
      const h=parseObject(old.wire).header;
      await this.protocol.openAck(old.wire,this.context('ack',this.local.deviceId,h.objectId,this.local.publicKey),
        this.local.rootRef,h.expiresAt-1,0,9007199254740991);
      await updateJournal(this.store,async(s:Journal)=>{s.acknowledgements=s.acknowledgements.filter((v:Publication)=>v.wire!==old.wire);});
      await this.prepareAck(h.objectId,now);
    }
    const p=(await loadJournal(this.store)).state.acknowledgements[0];if (p===undefined) return false;
    const ack=parseObject(p.wire);if (ack.header.expiresAt<=now) throw new JoinError('expired');
    try { await this.putExact(objectPath(ack.header),p.wire,p.etag); }
    catch (e) {
      if (!(e instanceof JoinError)) throw new JoinError('network');
      if (e.code==='conflict') {
        const remote=await this.network.get(objectPath(ack.header));if (remote===null) throw new JoinError('rollback');
        const parsed=parseObject(remote.wire);
        const verified=(await this.protocol.openAck(remote.wire,this.context('ack',this.local.deviceId,ack.header.objectId,this.local.publicKey),this.local.rootRef,Math.min(now,parsed.header.expiresAt-1),0,9007199254740991)).object;
        await updateJournal(this.store,async(s:Journal)=>{recordCheckpoint(s,verified);s.acknowledgements=s.acknowledgements.filter((v:Publication)=>v.wire!==p.wire);});
      }
      throw e;
    }
    await updateJournal(this.store,async(s:Journal)=>{recordCheckpoint(s,ack);s.acknowledgements=s.acknowledgements.filter((v:Publication)=>v.wire!==p.wire);});return true;
  }
  async receiveAck(device:string,identity:string,now:number):Promise<boolean> {
    const h=this.header('ack',this.local.deviceId,1,now);h.deviceId=device;
    const remote=await this.network.get(objectPath(h));if (remote===null) return false;
    await updateJournal(this.store,async(s:Journal)=>{
      let previous=0;
      for (let n=s.receipts.length-1;n>=0;n--) {
        const value=parseObject(s.receipts[n]);if (value.header.deviceId!==device) continue;
        previous=(await this.protocol.openAck(s.receipts[n],this.context('ack',device,this.local.deviceId,identity),this.local.rootRef,Math.min(now,value.header.expiresAt-1),0,s.publishedSeq)).data.throughSeq;break;
      }
      const ack=(await this.protocol.openAck(remote.wire,this.context('ack',device,this.local.deviceId,identity),this.local.rootRef,now,previous,s.publishedSeq)).object;
      recordCheckpoint(s,ack);
      if (!s.receipts.includes(remote.wire)) {s.receipts.push(remote.wire);if (s.receipts.length>100) s.receipts.shift();}
    });return true;
  }
}
