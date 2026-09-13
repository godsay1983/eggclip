import { cryptoFramework } from '@kit.CryptoArchitectureKit';
import { S3BootstrapNativeCrypto } from './S3BootstrapNativeCrypto';
import { ObjectCrypto } from './S3ObjectProtocol';
import { JoinError, joinFixed } from './S3BootstrapProtocol';
import { SpaceKeyHuksService } from '../crypto/SpaceKeyHuksService';
import { encodeBase64Url } from '../crypto/CryptoVectorService';

// Reuses the platform Ed25519/AEAD adapter; only the domain-derived key leaves HUKS.
export class S3ObjectNativeCrypto extends S3BootstrapNativeCrypto implements ObjectCrypto {
  async rootMac(reference: string, message: Uint8Array): Promise<Uint8Array> {
    const result = await new SpaceKeyHuksService().hmacSha256Base64Url(reference,encodeBase64Url(message));
    if (!result.ok || result.digest === undefined) throw new JoinError('spaceKey');
    return joinFixed(result.digest,32);
  }
  async randomNonce(): Promise<string> {
    try {
      const nonce = (await cryptoFramework.createRandom().generateRandom(12)).data;
      if (nonce.length !== 12) throw new JoinError('crypto'); return encodeBase64Url(nonce);
    } catch (_) { throw new JoinError('crypto'); }
  }
}
