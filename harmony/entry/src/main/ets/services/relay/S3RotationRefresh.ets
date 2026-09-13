import { Membership } from './S3Membership';
import { S3Rotation } from './S3Rotation';
import { TrustedPeer } from './S3TransferContext';
import { JournalStore } from '../sync/S3Journal';
import { ObjectTransport } from '../sync/S3TransferService';
import { JoinError } from './S3BootstrapProtocol';

export async function refreshRotation(protocol:S3Rotation,store:JournalStore,transport:ObjectTransport,
  space:string,epoch:number,owner:TrustedPeer,self:TrustedPeer,identityRef:string,
  recovery:()=>Promise<string>,importKey:(head:Membership,root:Uint8Array)=>Promise<void>):Promise<void>{
  const raw=await store.read();const old=raw===null?null:await protocol.head(raw,space,owner,1,null);
  const remote=await transport.get(`spaces/${space}/head.json`);
  if(remote===null){if(old!==null)throw new JoinError('membershipMissing');return;}
  const head=await protocol.head(remote.wire,space,owner,epoch,old);
  if(raw!==remote.wire)await store.compareAndSet(raw,remote.wire);
  if(!head.members.some((p:TrustedPeer)=>p.deviceId===self.deviceId&&p.identity===self.identity))throw new JoinError(head.keyVersion>epoch?'revoked':'membershipPending');
  if(head.keyVersion===epoch)return;
  const secret=await recovery();const request=await protocol.register(head,self,identityRef,secret);
  const prefix=`spaces/${space}/v${head.keyVersion}/`;
  const path=`${prefix}recovery/${self.deviceId}.json`;
  const previous=await transport.get(path);const wire=JSON.stringify(request);
  if(previous===null||previous.wire!==wire)await transport.put(path,wire,previous===null?null:previous.etag);
  const packet=await transport.get(`${prefix}keys/${self.deviceId}/${request.recipientKey}.json`);
  if(packet===null)throw new JoinError('keyPending');
  const root=await protocol.open(packet.wire,head,owner,request,secret);
  try{await importKey(head,root);}finally{root.fill(0);}
  throw new JoinError('keyUpdated');
}
