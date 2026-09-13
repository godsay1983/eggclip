import { cryptoFramework } from '@kit.CryptoArchitectureKit';
import { S3SpaceKeyVault } from './S3JoinedImportService';
import { JoinError } from './S3BootstrapProtocol';
import { SpaceKeyHuksService } from '../crypto/SpaceKeyHuksService';
import { AesGcmCryptoService } from '../crypto/AesGcmCryptoService';
import { encodeBase64Url } from '../crypto/CryptoVectorService';
import { S3NativeCrypto } from './S3NativeAdapters';

export class S3SpaceKeyHuksVault implements S3SpaceKeyVault {
  private huks: SpaceKeyHuksService = new SpaceKeyHuksService();
  async write(reference: string, key: Uint8Array): Promise<void> {
    if (!(await this.huks.importSpaceKey(reference, key)).ok) throw new JoinError('spaceKey');
  }
  async remove(reference: string): Promise<void> {
    if (!(await this.huks.deleteSpaceKey(reference)).ok) throw new JoinError('spaceKey');
  }
  async verify(reference: string, expected: Uint8Array | null): Promise<void> {
    try {
      const nonceBytes = (await cryptoFramework.createRandom().generateRandom(12)).data;
      const challenge = (await cryptoFramework.createRandom().generateRandom(32)).data;
      if (nonceBytes.length !== 12 || challenge.length !== 32) throw new JoinError('spaceKey');
      const nonce = encodeBase64Url(nonceBytes);
      const plain = encodeBase64Url(challenge);
      const encrypted = await this.huks.encryptBase64Url(reference, nonce, '', plain);
      if (!encrypted.ok || encrypted.body === undefined || encrypted.tag === undefined) throw new JoinError('spaceKey');
      const decrypted = await this.huks.decryptBase64Url(reference, nonce, '', encrypted.body, encrypted.tag);
      if (!decrypted.ok || decrypted.plaintext !== plain) throw new JoinError('spaceKey');
      const mac = await this.huks.hmacSha256Base64Url(reference, plain);
      if (!mac.ok || mac.digest === undefined) throw new JoinError('spaceKey');
      if (expected !== null) {
        // Readback proves both non-exportable HUKS keys match the received grant, not just that they exist.
        const check = new AesGcmCryptoService().decryptBase64Url(encodeBase64Url(expected), nonce, '', encrypted.body, encrypted.tag);
        const expectedMac = await new S3NativeCrypto().hmac(expected, challenge);
        try {
          if (!check.ok || check.plaintext !== plain || mac.digest !== encodeBase64Url(expectedMac)) throw new JoinError('spaceKey');
        } finally { expectedMac.fill(0); }
      }
    } catch (_) { throw new JoinError('spaceKey'); }
  }
}
