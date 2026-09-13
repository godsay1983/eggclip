import { JoinCrypto, JoinError, joinFixed } from './S3BootstrapProtocol';
import { S3Crypto, ascii } from './S3Protocol';
import { Membership, S3MembershipService, membershipAdvance } from './S3Membership';
import { TrustedPeer } from './S3TransferContext';

export interface RecoveryRegistration { version:number; spaceId:string; keyVersion:number; deviceId:string; recipientKey:string; signature:string; }
export interface RotationPacket { version:number; spaceId:string; keyVersion:number; ownerId:string; deviceId:string; recipientKey:string; ephemeralKey:string; nonce:string; body:string; tag:string; signature:string; }
export class S3Rotation {
  private crypto:JoinCrypto; private hash:S3Crypto;
  constructor(crypto:JoinCrypto,hash:S3Crypto){this.crypto=crypto;this.hash=hash;}
  async head(wire:string,space:string,owner:TrustedPeer,minimum:number,old:Membership|null):Promise<Membership>{
    if(wire.length>4096)throw new JoinError('capacity');
    let parsed:Membership;
    try{parsed=JSON.parse(wire) as Membership;}catch(_){throw new JoinError('invalid');}
    const next=await new S3MembershipService(this.crypto).open(wire,space,parsed.keyVersion,owner);
    if(next.keyVersion<minimum || (old!==null && next.keyVersion<old.keyVersion))throw new JoinError('rollback');
    if(old!==null && next.keyVersion===old.keyVersion)membershipAdvance(next,old);
    return next;
  }
  async register(head:Membership,self:TrustedPeer,identityRef:string,privateKey:string):Promise<RecoveryRegistration>{
    if(!head.members.some((p:TrustedPeer)=>p.deviceId===self.deviceId && p.identity===self.identity))throw new JoinError('revoked');
    const recipientKey=await this.crypto.publicKey(privateKey);joinFixed(recipientKey,32);
    const signature=await this.crypto.sign(identityRef,JSON.stringify(['eggclip-relay-recovery-v1',head.spaceId,head.keyVersion,self.deviceId,recipientKey]));
    return {version:1,spaceId:head.spaceId,keyVersion:head.keyVersion,deviceId:self.deviceId,recipientKey,signature};
  }
  async open(wire:string,head:Membership,owner:TrustedPeer,request:RecoveryRegistration,privateKey:string):Promise<Uint8Array>{
    if(wire.length>4096)throw new JoinError('capacity');
    let p:RotationPacket;
    try{p=JSON.parse(wire) as RotationPacket;}catch(_){throw new JoinError('invalid');}
    const fields=['version','spaceId','keyVersion','ownerId','deviceId','recipientKey','ephemeralKey','nonce','body','tag','signature'];
    if(p===null||Object.keys(p).length!==fields.length||Object.keys(p).some((k:string)=>!fields.includes(k)))throw new JoinError('invalid');
    if(p.version!==1)throw new JoinError('version');
    if(p.spaceId!==head.spaceId||p.keyVersion!==head.keyVersion||p.ownerId!==owner.deviceId||p.deviceId!==request.deviceId||p.recipientKey!==request.recipientKey||
      !head.members.some((m:TrustedPeer)=>m.deviceId===owner.deviceId&&m.identity===owner.identity)||!head.members.some((m:TrustedPeer)=>m.deviceId===p.deviceId))throw new JoinError('target');
    joinFixed(p.recipientKey,32);joinFixed(p.ephemeralKey,32);joinFixed(p.nonce,12);joinFixed(p.body,43);joinFixed(p.tag,16);joinFixed(p.signature,64);
    const aad=JSON.stringify(['eggclip-relay-key-v1',p.spaceId,p.keyVersion,p.ownerId,p.deviceId,p.recipientKey,p.ephemeralKey,p.nonce]);
    if(!await this.crypto.verify(owner.identity,JSON.stringify(['eggclip-relay-key-signature-v1',aad,p.body,p.tag]),p.signature))throw new JoinError('identity');
    if(await this.crypto.publicKey(privateKey)!==p.recipientKey)throw new JoinError('target');
    const shared=await this.crypto.agree(privateKey,p.ephemeralKey);
    let prk=new Uint8Array(0);let key=new Uint8Array(0);
    try{
      if(shared.length!==32||shared.every((v:number)=>v===0))throw new JoinError('crypto');
      prk=await this.crypto.hmac(await this.hash.sha256(ascii(aad)),shared);
      const info=ascii('EggClip S3 rotation delivery v1');const expand=new Uint8Array(info.length+1);expand.set(info);expand[info.length]=1;
      key=await this.crypto.hmac(prk,expand);
      return joinFixed(await this.crypto.decrypt(key,p.nonce,aad,p.body,p.tag),32);
    }finally{shared.fill(0);prk.fill(0);key.fill(0);}
  }
}
