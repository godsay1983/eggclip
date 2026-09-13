import { S3RelayConfig, validateS3RelayConfig } from '../../models/S3RelayConfig';
import { S3Crypto, S3Credentials, ascii, hex } from './S3Protocol';
import { S3SettingsMetadata, S3CredentialVault, decodeRelaySettings, cloneRelayConfig, validateRelayCredentials } from './S3SettingsService';
import { S3SpaceKeyVault } from './S3JoinedImportService';
import { JoinError, joinFixed } from './S3BootstrapProtocol';

export interface TransferScope {
  config:S3RelayConfig; spaceId:string; keyVersion:number; deviceId:string; identity:string;
}
export interface TrustedPeer { deviceId:string; identity:string; }
export interface TransferLocalIdentity { deviceId:string; publicKey:string; identityRef:string; }

export async function transferNamespace(scope:TransferScope,hash:S3Crypto):Promise<string> {
  if (validateS3RelayConfig(scope.config)!=='ok' || !Number.isInteger(scope.keyVersion) || scope.keyVersion<1 || scope.keyVersion>4294967295) throw new JoinError('storage');
  for (const id of [scope.spaceId,scope.deviceId]) {
    if (!/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(id)) throw new JoinError('storage');
  }
  joinFixed(scope.identity,32);
  // Public configuration only. No content digest, credential, local vault reference or generation.
  const input=JSON.stringify(['eggclip-relay-local-scope-v1',scope.config.endpoint,scope.config.region,scope.config.bucket,
    scope.config.prefix,scope.config.pathStyle?'1':'0',scope.spaceId,scope.keyVersion.toString(),scope.deviceId,scope.identity]);
  const digest=await hash.sha256(ascii(input));if(digest.length!==32)throw new JoinError('crypto');
  const bytes=digest.slice(0,16);bytes[6]=(bytes[6]&15)|128;bytes[8]=(bytes[8]&63)|128;
  const value=hex(bytes);
  return `${value.slice(0,8)}-${value.slice(8,12)}-${value.slice(12,16)}-${value.slice(16,20)}-${value.slice(20)}`;
}

// Internal native service data, never AppStorage, a page state, or log output.
export class S3TransferContext {
  readonly scope:TransferScope; readonly namespace:string; readonly peers:TrustedPeer[];
  readonly rootRef:string; readonly identityRef:string; readonly credentials:S3Credentials;
  private settingsRaw:string;
  constructor(scope:TransferScope,namespace:string,peers:TrustedPeer[],rootRef:string,identityRef:string,credentials:S3Credentials,raw:string) {
    this.scope=scope;this.namespace=namespace;this.peers=peers;this.rootRef=rootRef;this.identityRef=identityRef;
    this.credentials=credentials;this.settingsRaw=raw;
  }
  async ensureCurrent(metadata:S3SettingsMetadata):Promise<void> {
    if (await metadata.read()!==this.settingsRaw) throw new JoinError('stale');
  }
  owner():TrustedPeer {
    const joined=decodeRelaySettings(this.settingsRaw).joinedSpace;
    if(joined===undefined)throw new JoinError('notJoined');
    return {deviceId:joined.ownerId,identity:joined.ownerIdentity};
  }
}

export class S3TransferContextService {
  private metadata:S3SettingsMetadata; private vault:S3CredentialVault; private keys:S3SpaceKeyVault;private hash:S3Crypto;
  constructor(metadata:S3SettingsMetadata,vault:S3CredentialVault,keys:S3SpaceKeyVault,hash:S3Crypto) {
    this.metadata=metadata;this.vault=vault;this.keys=keys;this.hash=hash;
  }
  async restore(local:TransferLocalIdentity):Promise<S3TransferContext|null> {
    const raw=await this.metadata.read();const record=decodeRelaySettings(raw);
    if (!record.enabled) return null;
    const joined=record.joinedSpace;
    if (joined===undefined) throw new JoinError('notJoined');
    // Capture input before any platform await, and bind restored state to the actual local identity.
    const identityRef=local.identityRef;
    if (joined.deviceId!==local.deviceId || joined.deviceIdentity!==local.publicKey || identityRef.length===0) throw new JoinError('identity');
    if (raw===null || record.config===null || record.credentialRef===null) throw new JoinError('storage');
    const scope:TransferScope={config:cloneRelayConfig(record.config),spaceId:joined.spaceId,keyVersion:joined.keyVersion,
      deviceId:joined.deviceId,identity:joined.deviceIdentity};
    const namespace=await transferNamespace(scope,this.hash);
    const pair=await this.vault.read(record.credentialRef);if(pair===null)throw new JoinError('credentials');
    validateRelayCredentials(pair);
    const credentials:S3Credentials={accessKey:pair.accessKey,secretKey:pair.secretKey};
    await this.keys.verify(joined.keyRef,null);
    const result=new S3TransferContext(scope,namespace,[{deviceId:joined.ownerId,identity:joined.ownerIdentity}],
      joined.keyRef,identityRef,credentials,raw);
    await result.ensureCurrent(this.metadata);return result;
  }
}
