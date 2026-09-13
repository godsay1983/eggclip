import { JoinError, joinFixed, JoinCrypto } from './S3BootstrapProtocol';
import { TrustedPeer } from './S3TransferContext';
import { ObjectTransport } from '../sync/S3TransferService';
import { JournalStore } from '../sync/S3Journal';

export interface Membership {
  version:number; spaceId:string; keyVersion:number; ownerId:string; revision:number; members:TrustedPeer[]; signature:string;
}
function uuid(id:string):void {
  if(typeof id!=='string' || !/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(id))throw new JoinError('invalid');
}
function fields(value:Object,expected:string[]):void {
  if(value===null || Object.keys(value).length!==expected.length || Object.keys(value).some((k:string)=>!expected.includes(k)))throw new JoinError('invalid');
}
function same(a:TrustedPeer,b:TrustedPeer):boolean {return a.deviceId===b.deviceId && a.identity===b.identity;}
export function membershipCanonical(value:Membership):string {
  fields(value,['version','spaceId','keyVersion','ownerId','revision','members','signature']);
  if(value.version!==1)throw new JoinError('version');
  uuid(value.spaceId);uuid(value.ownerId);
  if(!Number.isSafeInteger(value.keyVersion)||value.keyVersion<1||value.keyVersion>4294967295 ||
    !Number.isSafeInteger(value.revision)||value.revision<1)throw new JoinError('invalid');
  if(!Array.isArray(value.members)||value.members.length<1||value.members.length>5)throw new JoinError('capacity');
  for(let i=0;i<value.members.length;i++){
    const m=value.members[i];fields(m,['deviceId','identity']);uuid(m.deviceId);joinFixed(m.identity,32);
    if(i>0 && value.members[i-1].deviceId>=m.deviceId)throw new JoinError('invalid');
    if(value.members.slice(0,i).some((p:TrustedPeer)=>p.identity===m.identity))throw new JoinError('identity');
  }
  if(!value.members.some((m:TrustedPeer)=>m.deviceId===value.ownerId))throw new JoinError('identity');
  return JSON.stringify(['eggclip-relay-members-v1',value.spaceId,value.keyVersion,value.ownerId,value.revision,
    value.members.map((m:TrustedPeer)=>[m.deviceId,m.identity])]);
}
export function membershipAdvance(next:Membership,old:Membership|null):void {
  if(old===null)return;
  if(next.spaceId!==old.spaceId||next.keyVersion!==old.keyVersion||next.ownerId!==old.ownerId)throw new JoinError('target');
  if(next.revision<old.revision || (next.revision===old.revision &&
    (membershipCanonical(next)!==membershipCanonical(old)||next.signature!==old.signature)))throw new JoinError('rollback');
  // Removing a member without rotating the key would claim security this protocol does not provide.
  if(old.members.some((m:TrustedPeer)=>!next.members.some((p:TrustedPeer)=>same(m,p))))throw new JoinError('rotationRequired');
}
export function membershipPeers(value:Membership,local:TrustedPeer):TrustedPeer[] {
  if(!value.members.some((m:TrustedPeer)=>m.deviceId===local.deviceId))throw new JoinError('membershipPending');
  if(!value.members.some((m:TrustedPeer)=>same(m,local)))throw new JoinError('identity');
  return value.members.filter((m:TrustedPeer)=>m.deviceId!==local.deviceId).map((m:TrustedPeer):TrustedPeer=>({deviceId:m.deviceId,identity:m.identity}));
}
export function membershipPath(space:string,keyVersion:number):string {
  uuid(space);if(!Number.isInteger(keyVersion)||keyVersion<1||keyVersion>4294967295)throw new JoinError('invalid');
  return `spaces/${space}/v${keyVersion}/members.json`;
}
export class S3MembershipService {
  private crypto:JoinCrypto;
  constructor(crypto:JoinCrypto){this.crypto=crypto;}
  async open(wire:string,space:string,keyVersion:number,owner:TrustedPeer):Promise<Membership>{
    if(wire.length>4096)throw new JoinError('capacity');
    try{
      const value=JSON.parse(wire) as Membership;const canonical=membershipCanonical(value);joinFixed(value.signature,64);
      if(value.spaceId!==space||value.keyVersion!==keyVersion||value.ownerId!==owner.deviceId)throw new JoinError('target');
      if(!value.members.some((m:TrustedPeer)=>same(m,owner)) || !await this.crypto.verify(owner.identity,canonical,value.signature))throw new JoinError('identity');
      return value;
    }catch(e){if(e instanceof JoinError)throw e;throw new JoinError('invalid');}
  }
  async cached(store:JournalStore,space:string,keyVersion:number,owner:TrustedPeer,local:TrustedPeer):Promise<TrustedPeer[]>{
    const raw=await store.read();return raw===null?[owner]:membershipPeers(await this.open(raw,space,keyVersion,owner),local);
  }
  async refresh(transport:ObjectTransport,store:JournalStore,space:string,keyVersion:number,owner:TrustedPeer,local:TrustedPeer):Promise<TrustedPeer[]>{
    const raw=await store.read();const old=raw===null?null:await this.open(raw,space,keyVersion,owner);
    const remote=await transport.get(membershipPath(space,keyVersion));
    if(remote===null){if(old!==null)throw new JoinError('membershipMissing');return [owner];}
    const next=await this.open(remote.wire,space,keyVersion,owner);membershipAdvance(next,old);
    const peers=membershipPeers(next,local);
    if(old===null||membershipCanonical(old)!==membershipCanonical(next)||old.signature!==next.signature)await store.compareAndSet(raw,JSON.stringify(next));
    return peers;
  }
}
