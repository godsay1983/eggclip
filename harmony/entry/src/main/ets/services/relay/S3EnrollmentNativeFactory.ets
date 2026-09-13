import { util } from '@kit.ArkTS';
import { common } from '@kit.AbilityKit';
import { S3SettingsRdbRepository } from '../../data/repositories/S3SettingsRdbRepository';
import { S3CredentialAssetStore } from './S3CredentialAssetStore';
import { S3SpaceKeyHuksVault } from './S3SpaceKeyHuksVault';
import { S3JoinedImportService } from './S3JoinedImportService';
import { cryptoFramework } from '@kit.CryptoArchitectureKit';
import { EnrollmentRandom, EnrollmentIdentity, S3OwnerEnrollment, S3JoiningEnrollment } from './S3EnrollmentService';
import { JoinGrant, JoinError, S3BootstrapProtocol } from './S3BootstrapProtocol';
import { JoinLedger } from './S3BootstrapLedger';
import { S3BootstrapTransport } from './S3BootstrapTransport';
import { S3BootstrapNativeCrypto } from './S3BootstrapNativeCrypto';
import { S3NativeCrypto, S3NativeHttp, S3NativeListParser } from './S3NativeAdapters';
import { S3Credentials } from './S3Protocol';
import { S3RelayClient } from './S3RelayClient';

class NativeRandom implements EnrollmentRandom {
  async bytes(length: number): Promise<Uint8Array> {
    try {
      const result = (await cryptoFramework.createRandom().generateRandom(length)).data;
      if (result.length !== length) throw new JoinError('crypto');
      return result;
    } catch (_) { throw new JoinError('crypto'); }
  }
  uuid(): string { return util.generateRandomUUID(false); }
}
export class S3EnrollmentNativeFactory {
  static importer(context: common.Context): S3JoinedImportService {
    return new S3JoinedImportService(new S3SettingsRdbRepository(context), new S3CredentialAssetStore(),
      new S3SpaceKeyHuksVault(), () => util.generateRandomUUID(false));
  }
  static joinForImport(context: common.Context, value: string, identity: EnrollmentIdentity,
    clock: () => number = () => Date.now()): Promise<S3JoiningEnrollment> {
    const crypto = new S3BootstrapNativeCrypto();
    const transport = new S3BootstrapTransport(new S3NativeHttp(8192), new S3BootstrapProtocol(crypto), clock);
    return S3JoiningEnrollment.forImport(value, identity, crypto, new NativeRandom(), transport, clock, S3EnrollmentNativeFactory.importer(context));
  }
  static owner(grant: JoinGrant, spaceId: string, identity: EnrollmentIdentity, generation: number,
    store: JoinLedger, clock: () => number = () => Date.now()): Promise<S3OwnerEnrollment> {
    const credentials: S3Credentials = { accessKey: grant.accessKey, secretKey: grant.secretKey };
    const client = new S3RelayClient(grant.config, credentials, new S3NativeCrypto(), new S3NativeHttp(8192), new S3NativeListParser());
    return S3OwnerEnrollment.start(grant, spaceId, identity, generation, store, client, new S3BootstrapNativeCrypto(), new NativeRandom(), clock);
  }
  static join(value: string, identity: EnrollmentIdentity, clock: () => number = () => Date.now()): Promise<S3JoiningEnrollment> {
    const crypto = new S3BootstrapNativeCrypto();
    const transport = new S3BootstrapTransport(new S3NativeHttp(8192), new S3BootstrapProtocol(crypto), clock);
    return S3JoiningEnrollment.fromString(value, identity, crypto, new NativeRandom(), transport, clock);
  }
}
