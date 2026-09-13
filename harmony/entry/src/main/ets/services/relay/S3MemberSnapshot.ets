import { JoinCrypto, JoinError } from './S3BootstrapProtocol';
import { Membership, S3MembershipService, membershipAdvance } from './S3Membership';
import { TrustedPeer } from './S3TransferContext';
import { JournalStore } from '../sync/S3Journal';

export interface MemberSnapshot { members:TrustedPeer[]; status:string; }

// Display-only snapshot: the latest verified roster is visible even before its root has been recovered.
// Never feed these members into the old epoch's transfer/decryption context.
export class S3MemberSnapshot {
  private membership:S3MembershipService;
  constructor(crypto:JoinCrypto){this.membership=new S3MembershipService(crypto);}
  async read(headStore:JournalStore,memberStore:JournalStore,space:string,epoch:number,owner:TrustedPeer,self:TrustedPeer):Promise<MemberSnapshot>{
    const raw=await headStore.read();let head:Membership|null=null;
    if(raw!==null){
      if(raw.length>4096)throw new JoinError('capacity');
      let parsed:Membership;
      try{parsed=JSON.parse(raw) as Membership;}catch(_){throw new JoinError('invalid');}
      if(parsed===null)throw new JoinError('invalid');
      head=await this.membership.open(raw,space,parsed.keyVersion,owner);
      if(head.keyVersion<epoch)throw new JoinError('rollback');
    }
    const cached=await memberStore.read();
    if(cached!==null){
      const current=await this.membership.open(cached,space,epoch,owner);
      if(head===null)head=current;
      else if(head.keyVersion===epoch && current.revision>=head.revision){membershipAdvance(current,head);head=current;}
    }
    if(head===null)return {members:[owner,self],status:'ready'};
    const present=head.members.some((p:TrustedPeer)=>p.deviceId===self.deviceId && p.identity===self.identity);
    return {members:head.members,status:head.keyVersion>epoch?(present?'keyPending':'revoked'):(present?'ready':'membershipPending')};
  }
}
