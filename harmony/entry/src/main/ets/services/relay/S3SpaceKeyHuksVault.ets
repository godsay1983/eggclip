import { cryptoFramework } from '@kit.CryptoArchitectureKit';
import { S3SpaceKeyVault } from './S3JoinedImportService';
import { JoinError } from './S3BootstrapProtocol';
import { SpaceKeyHuksService } from '../crypto/SpaceKeyHuksService';
import { AesGcmCryptoService } from '../crypto/AesGcmCryptoService';
import { encodeBase64Url } from '../crypto/CryptoVectorService';
import { S3NativeCrypto } from './S3NativeAdapters';
import { ascii } from './S3Protocol';

// Local readback only, not a wire-format change. HUKS rejects an empty AAD blob on some runtimes.
const READBACK_AAD: string = 'eggclip:s3:space-key-readback:v1';

export class S3SpaceKeyHuksVault implements S3SpaceKeyVault {
  private huks: SpaceKeyHuksService = new SpaceKeyHuksService();
  async write(reference: string, key: Uint8Array): Promise<void> {
    const result = await this.huks.importSpaceKey(reference, key);
    if (!result.ok) throw new JoinError(result.field === 'importAesKeyItem' ? 'spaceKeyImportAes' :
      result.field === 'importHmacKeyItem' ? 'spaceKeyImportHmac' : 'spaceKeyImport');
  }
  async remove(reference: string): Promise<void> {
    if (!(await this.huks.deleteSpaceKey(reference)).ok) throw new JoinError('spaceKey');
  }
  async verify(reference: string, expected: Uint8Array | null): Promise<void> {
    let stage = 'spaceKeyRandom';
    try {
      const nonceBytes = (await cryptoFramework.createRandom().generateRandom(12)).data;
      const challenge = (await cryptoFramework.createRandom().generateRandom(32)).data;
      if (nonceBytes.length !== 12 || challenge.length !== 32) throw new JoinError('spaceKey');
      const nonce = encodeBase64Url(nonceBytes);
      const plain = encodeBase64Url(challenge);
      const aad = encodeBase64Url(ascii(READBACK_AAD));
      stage = 'spaceKeyEncrypt';
      const encrypted = await this.huks.encryptBase64Url(reference, nonce, aad, plain);
      if (!encrypted.ok || encrypted.body === undefined || encrypted.tag === undefined) throw new JoinError('spaceKey');
      stage = 'spaceKeyDecrypt';
      const decrypted = await this.huks.decryptBase64Url(reference, nonce, aad, encrypted.body, encrypted.tag);
      if (!decrypted.ok || decrypted.plaintext !== plain) throw new JoinError('spaceKey');
      stage = 'spaceKeyMac';
      const mac = await this.huks.hmacSha256Base64Url(reference, plain);
      if (!mac.ok || mac.digest === undefined) throw new JoinError('spaceKey');
      if (expected !== null) {
        // Readback proves both non-exportable HUKS keys match the received grant, not just that they exist.
        stage = 'spaceKeyReadback';
        const check = new AesGcmCryptoService().decryptBase64Url(encodeBase64Url(expected), nonce, aad, encrypted.body, encrypted.tag);
        if (!check.ok || check.plaintext !== plain) throw new JoinError('spaceKey');
        stage = 'spaceKeyMacMatch';
        const expectedMac = await new S3NativeCrypto().hmac(expected, challenge);
        try {
          if (mac.digest !== encodeBase64Url(expectedMac)) throw new JoinError('spaceKey');
        } finally { expectedMac.fill(0); }
      }
    } catch (_) { throw new JoinError(stage); }
  }
}
