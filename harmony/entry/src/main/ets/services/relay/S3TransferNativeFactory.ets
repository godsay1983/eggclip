import { common } from '@kit.AbilityKit';
import { S3SettingsRdbRepository } from '../../data/repositories/S3SettingsRdbRepository';
import { S3JournalRdbRepository } from '../../data/repositories/S3JournalRdbRepository';
import { S3CredentialAssetStore } from './S3CredentialAssetStore';
import { S3SpaceKeyHuksVault } from './S3SpaceKeyHuksVault';
import { S3NativeCrypto, S3NativeHttp, S3NativeListParser } from './S3NativeAdapters';
import { S3TransferContext, S3TransferContextService, TransferLocalIdentity } from './S3TransferContext';
import { S3ObjectNativeCrypto } from './S3ObjectNativeCrypto';
import { S3ObjectProtocol } from './S3ObjectProtocol';
import { S3ObjectTransport } from './S3ObjectTransport';
import { S3RelayClient } from './S3RelayClient';
import { S3TransferService } from '../sync/S3TransferService';
import { JoinError } from './S3BootstrapProtocol';
import { JournalStore } from '../sync/S3Journal';
import { GuardedS3Journal, GuardedS3Transport } from '../sync/S3TransferGuard';

export interface NativeTransfer { context:S3TransferContext; service:S3TransferService; store:JournalStore; client:S3RelayClient; protocol:S3ObjectProtocol; check:()=>Promise<void>; }
export class S3TransferNativeFactory {
  static async restore(context:common.Context,local:TransferLocalIdentity,active:()=>Promise<void>=async()=>{}):Promise<NativeTransfer|null> {
    const metadata=new S3SettingsRdbRepository(context);
    const recovered=await new S3TransferContextService(metadata,new S3CredentialAssetStore(),new S3SpaceKeyHuksVault(),new S3NativeCrypto()).restore(local);
    if(recovered===null)return null;
    const crypto=new S3ObjectNativeCrypto();
    // Prove that the loaded signing alias belongs to the persisted member, without exporting its seed.
    const challenge='eggclip-relay-local-identity-check-v1';
    try {
      const signature=await crypto.sign(recovered.identityRef,challenge);
      if(!await crypto.verify(recovered.scope.identity,challenge,signature))throw new JoinError('identity');
    } catch (_) { throw new JoinError('identity'); }
    await recovered.ensureCurrent(metadata);
    const client=new S3RelayClient(recovered.scope.config,recovered.credentials,new S3NativeCrypto(),new S3NativeHttp(),new S3NativeListParser());
    const check=async():Promise<void>=>{await active();await recovered.ensureCurrent(metadata);await active();};
    const conditions=await S3JournalRdbRepository.captureSettings(context);
    await check();
    const store=new GuardedS3Journal(new S3JournalRdbRepository(context,recovered.namespace,check,conditions),check);
    const protocol=new S3ObjectProtocol(crypto);
    const service=new S3TransferService(store,
      new GuardedS3Transport(new S3ObjectTransport(client,recovered.scope.config.prefix),check),protocol,{
        spaceId:recovered.scope.spaceId,keyVersion:recovered.scope.keyVersion,deviceId:recovered.scope.deviceId,
        publicKey:recovered.scope.identity,identityRef:recovered.identityRef,rootRef:recovered.rootRef});
    return {context:recovered,service,store,client,protocol,check};
  }
}
