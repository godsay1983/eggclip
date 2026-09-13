import { common } from '@kit.AbilityKit';
import { syncModeState } from '../sync/SyncMode';
import { cleanupStep, cleanupPending } from './S3Cleanup';
import { loadJournal } from '../sync/S3Journal';
import { util } from '@kit.ArkTS';
import { S3SettingsRdbRepository } from '../../data/repositories/S3SettingsRdbRepository';
import { S3JournalRdbRepository, S3MembershipRdbRepository } from '../../data/repositories/S3JournalRdbRepository';
import { S3CredentialAssetStore } from './S3CredentialAssetStore';
import { S3SpaceKeyHuksVault } from './S3SpaceKeyHuksVault';
import { S3NativeCrypto, S3NativeHttp, S3NativeListParser } from './S3NativeAdapters';
import { S3TransferContext, S3TransferContextService, TransferLocalIdentity, TrustedPeer, transferNamespace, TransferScope } from './S3TransferContext';
import { S3ObjectNativeCrypto } from './S3ObjectNativeCrypto';
import { S3ObjectProtocol } from './S3ObjectProtocol';
import { S3ObjectTransport } from './S3ObjectTransport';
import { S3RelayClient } from './S3RelayClient';
import { S3TransferService } from '../sync/S3TransferService';
import { JoinError } from './S3BootstrapProtocol';
import { JournalStore } from '../sync/S3Journal';
import { GuardedS3Journal, GuardedS3Transport } from '../sync/S3TransferGuard';
import { S3MembershipService } from './S3Membership';
import { S3Rotation } from './S3Rotation';
import { refreshRotation } from './S3RotationRefresh';
import { S3RecoveryAssetStore } from './S3RecoveryAssetStore';
import { S3BootstrapNativeCrypto } from './S3BootstrapNativeCrypto';
import { S3RotationImportService } from './S3RotationImportService';
import { S3MemberSnapshot, MemberSnapshot } from './S3MemberSnapshot';

export interface NativeTransfer { context:S3TransferContext; service:S3TransferService; store:JournalStore; client:S3RelayClient; protocol:S3ObjectProtocol; check:()=>Promise<void>; refreshMembers:()=>Promise<void>; readMembers:()=>Promise<MemberSnapshot>; cleanup?:()=>Promise<void>; readCleanupPending?:()=>Promise<boolean>; }
export class S3TransferNativeFactory {
  static async restore(context:common.Context,local:TransferLocalIdentity,active:()=>Promise<void>=async()=>{}):Promise<NativeTransfer|null> {
    if(!syncModeState.isS3())throw new JoinError('disabled');
    const modeEpoch=syncModeState.epoch;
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
    const check=async():Promise<void>=>{if(!syncModeState.isS3() || syncModeState.epoch!==modeEpoch)throw new JoinError('stale');await active();await recovered.ensureCurrent(metadata);await active();if(syncModeState.epoch!==modeEpoch)throw new JoinError('stale');};
    const conditions=await S3JournalRdbRepository.captureSettings(context);
    await check();
    const membership=new S3MembershipService(crypto);
    const memberStore=new GuardedS3Journal(new S3MembershipRdbRepository(context,recovered.namespace,check,conditions),check);
    const memberTransport=new GuardedS3Transport(new S3ObjectTransport(client,recovered.scope.config.prefix),check);
    const owner=recovered.owner();const self:TrustedPeer={deviceId:recovered.scope.deviceId,identity:recovered.scope.identity};
    const cached=await membership.cached(memberStore,recovered.scope.spaceId,recovered.scope.keyVersion,owner,self);
    recovered.peers.splice(0,recovered.peers.length,...cached);
    const stable:TransferScope={config:recovered.scope.config,spaceId:recovered.scope.spaceId,keyVersion:1,deviceId:self.deviceId,identity:self.identity};
    const headStore=new GuardedS3Journal(new S3MembershipRdbRepository(context,await transferNamespace(stable,new S3NativeCrypto()),check,conditions,true),check);
    const readMembers=async():Promise<MemberSnapshot>=>{
      const value=await new S3MemberSnapshot(crypto).read(headStore,memberStore,recovered.scope.spaceId,recovered.scope.keyVersion,owner,self);
      await check();return value;
    };
    const refreshMembers=async():Promise<void>=>{
      await refreshRotation(new S3Rotation(new S3BootstrapNativeCrypto(),new S3NativeCrypto()),headStore,memberTransport,
        recovered.scope.spaceId,recovered.scope.keyVersion,owner,self,recovered.identityRef,
        async():Promise<string>=>new S3RecoveryAssetStore().load(self.deviceId),
        async(head,root):Promise<void>=>new S3RotationImportService(metadata,new S3SpaceKeyHuksVault(),()=>util.generateRandomUUID(false),check).apply(head,root));
      const peers=await membership.refresh(memberTransport,memberStore,recovered.scope.spaceId,recovered.scope.keyVersion,owner,self);
      await check();recovered.peers.splice(0,recovered.peers.length,...peers);
    };
    const store=new GuardedS3Journal(new S3JournalRdbRepository(context,recovered.namespace,check,conditions),check);
    const protocol=new S3ObjectProtocol(crypto);
    const service=new S3TransferService(store,
      new GuardedS3Transport(new S3ObjectTransport(client,recovered.scope.config.prefix),check),protocol,{
        spaceId:recovered.scope.spaceId,keyVersion:recovered.scope.keyVersion,deviceId:recovered.scope.deviceId,
        publicKey:recovered.scope.identity,identityRef:recovered.identityRef,rootRef:recovered.rootRef});
    const cleanupStore=new GuardedS3Journal(new S3SettingsRdbRepository(context,`s3_cleanup_v1:${recovered.namespace}`),check);
    const cleanup=async():Promise<void>=>cleanupStep(client,protocol,cleanupStore,recovered.scope,(await loadJournal(store)).state.publishedSeq,Date.now(),check);
    const readCleanupPending=async():Promise<boolean>=>cleanupPending(cleanupStore);
    return {context:recovered,service,store,client,protocol,check,refreshMembers,readMembers,cleanup,readCleanupPending};
  }
}
