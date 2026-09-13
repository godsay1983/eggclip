import { Membership } from './S3Membership';
import { S3SettingsMetadata, decodeRelaySettings } from './S3SettingsService';
import { S3SpaceKeyVault } from './S3JoinedImportService';
import { JoinError } from './S3BootstrapProtocol';

// Receives a signature-verified head/root. Secure readback must precede the settings CAS commit point.
export class S3RotationImportService {
  private metadata:S3SettingsMetadata;private keys:S3SpaceKeyVault;private randomId:()=>string;private check:()=>Promise<void>;
  constructor(metadata:S3SettingsMetadata,keys:S3SpaceKeyVault,randomId:()=>string,check:()=>Promise<void>){
    this.metadata=metadata;this.keys=keys;this.randomId=randomId;this.check=check;
  }
  async apply(head:Membership,root:Uint8Array):Promise<void>{
    await this.check();const raw=await this.metadata.read();await this.check();const record=decodeRelaySettings(raw);
    const joined=record.joinedSpace;if(joined===undefined||head.keyVersion<=joined.keyVersion)throw new JoinError('rollback');
    if(root.length!==32||head.spaceId!==joined.spaceId||head.ownerId!==joined.ownerId||
      !head.members.some((p)=>p.deviceId===joined.deviceId&&p.identity===joined.deviceIdentity))throw new JoinError('target');
    if(record.generation>=4294967295)throw new JoinError('storage');
    const ref=`huks://eggclip/space-key/${this.randomId()}/v1`;let committed=false;
    try{
      await this.keys.write(ref,root);await this.keys.verify(ref,root);await this.check();
      joined.keyRef=ref;joined.keyVersion=head.keyVersion;record.generation++;
      await this.metadata.compareAndSet(raw,JSON.stringify(record));committed=true;
    }finally{if(!committed){try{await this.keys.remove(ref);}catch(_){/* Unreferenced, never selected. */}}}
  }
}
