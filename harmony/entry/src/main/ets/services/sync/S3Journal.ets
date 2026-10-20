import { ObjectCheckpoint, SealedObject, objectPath, nextCheckpoint, parseObject } from '../relay/S3ObjectProtocol';
import { JoinError } from '../relay/S3BootstrapProtocol';
export interface JournalStore { read():Promise<string|null>; compareAndSet(old:string|null,next:string):Promise<void>; }
export interface Publication { wire:string; etag:string|null; }
export interface Outgoing { event:string; index:Publication|null; }
export interface Seen { deviceId:string;seq:number;eventId:string;signature:string;expiresAt:number; }
export interface Revision { path:string;revision:number; }
export interface Journal {
  version:number;outbox:Outgoing[];seen:Seen[];latest:string|null;history:string[];
  checkpoints:ObjectCheckpoint[];revisions:Revision[];acknowledgements:Publication[];publishedSeq:number;receipts:string[];
  expiredEvents?:string[];
}
export interface JournalSnapshot { raw:string|null;state:Journal; }
function empty():Journal { return { version:1,outbox:[],seen:[],latest:null,history:[],checkpoints:[],revisions:[],acknowledgements:[],publishedSeq:0,receipts:[] }; }
function validate(s:Journal):void {
  if (s===null || s.version!==1) throw new JoinError('version');
  if (!Number.isSafeInteger(s.publishedSeq) || s.publishedSeq<0 || (s.latest!==null && typeof s.latest!=='string')) throw new JoinError('storage');
  if (!Array.isArray(s.outbox) || !Array.isArray(s.seen) || !Array.isArray(s.history) || !Array.isArray(s.checkpoints) || !Array.isArray(s.revisions) || !Array.isArray(s.acknowledgements) || !Array.isArray(s.receipts)) throw new JoinError('storage');
  if (s.outbox.length>64 || s.seen.length>2048 || s.history.length>100 || s.checkpoints.length>256 || s.revisions.length>256 || s.acknowledgements.length>64 || s.receipts.length>100) throw new JoinError('capacity');
  if(s.expiredEvents!==undefined && (!Array.isArray(s.expiredEvents) || s.expiredEvents.length>100 ||
    s.expiredEvents.some((id:string)=>typeof id!=='string')))throw new JoinError('storage');
}
export async function loadJournal(store:JournalStore):Promise<JournalSnapshot> {
  const raw=await store.read(); let state:Journal=empty();
  if (raw!==null) {
    if (raw.length>16777216) throw new JoinError('capacity');
    try { state=JSON.parse(raw) as Journal; } catch (_) { throw new JoinError('storage'); }
  }
  validate(state); return {raw,state};
}
export async function updateJournal(store:JournalStore,change:(state:Journal)=>Promise<void>):Promise<void> {
  for (let i=0;i<8;i++) {
    const snapshot=await loadJournal(store); await change(snapshot.state); validate(snapshot.state);
    const next=JSON.stringify(snapshot.state); if (next.length>16777216) throw new JoinError('capacity');
    if (next===snapshot.raw) return;
    try { await store.compareAndSet(snapshot.raw,next); return; }
    catch (e) { if (e instanceof JoinError) { if (e.code!=='stale') throw e; } else { throw new JoinError('storage'); } }
  }
  throw new JoinError('busy');
}
export function rememberEvent(s:Journal,event:SealedObject):boolean {
  const h=event.header;
  const old=s.seen.find((v:Seen)=>v.deviceId===h.deviceId && (v.seq===h.revision || v.eventId===h.objectId));
  if (old!==undefined) {
    if (old.seq!==h.revision || old.eventId!==h.objectId || old.signature!==event.signature) throw new JoinError('equivocation');
    return false;
  }
  s.seen.push({deviceId:h.deviceId,seq:h.revision,eventId:h.objectId,signature:event.signature,expiresAt:h.expiresAt}); return true;
}
function compareEvents(a:string,b:string):number {
  const x=parseObject(a).header,y=parseObject(b).header;
  return x.createdAt-y.createdAt || (x.deviceId<y.deviceId?-1:x.deviceId>y.deviceId?1:0) || x.revision-y.revision || (x.objectId<y.objectId?-1:x.objectId>y.objectId?1:0);
}
export function retainReceived(s:Journal,limit:number,cutoff:number):void {
  s.history=s.history.filter((wire:string)=>parseObject(wire).header.createdAt>=cutoff);
  s.history.sort(compareEvents);s.history=s.history.slice(Math.max(0,s.history.length-limit));
  const retained=s.history.map((wire:string)=>parseObject(wire).header.objectId);
  if(s.expiredEvents!==undefined)s.expiredEvents=s.expiredEvents.filter((id:string)=>retained.includes(id));
  if(s.latest!==null && parseObject(s.latest).header.createdAt<cutoff)s.latest=null;
}
export function recordReceived(s:Journal,wire:string,limit:number):void {
  if(s.latest===null || compareEvents(s.latest,wire)<0)s.latest=wire;
  if(limit>0)s.history.push(wire);
  retainReceived(s,limit,0);
}
export function recordCheckpoint(s:Journal,v:SealedObject):void {
  const path=objectPath(v.header); const next=nextCheckpoint(v,s.checkpoints.find((p:ObjectCheckpoint)=>p.path===path) ?? null);
  s.checkpoints=s.checkpoints.filter((p:ObjectCheckpoint)=>p.path!==path); s.checkpoints.push(next);
}
export function reserveRevision(s:Journal,path:string,remote:number):number {
  const last=s.revisions.find((v:Revision)=>v.path===path)?.revision ?? 0; const next=Math.max(last,remote)+1;
  if (!Number.isSafeInteger(next)) throw new JoinError('capacity');
  s.revisions=s.revisions.filter((v:Revision)=>v.path!==path); s.revisions.push({path,revision:next}); return next;
}
export interface ReceivedRange { fromSeq:number;throughSeq:number; }
export function acknowledgedRange(s:Journal,device:string,now:number):ReceivedRange|null {
  const seqs=s.seen.filter((v:Seen)=>v.deviceId===device && v.expiresAt>now).map((v:Seen)=>v.seq).sort((a:number,b:number)=>a-b);
  if (seqs.length===0) return null; const end=seqs[seqs.length-1]; let start=end;
  for (let i=seqs.length-2;i>=0;i--) { if (seqs[i]+1!==start) break; start=seqs[i]; }
  return {fromSeq:start,throughSeq:end};
}
