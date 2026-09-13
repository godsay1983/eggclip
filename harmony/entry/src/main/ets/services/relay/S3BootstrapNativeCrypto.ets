import { util } from '@kit.ArkTS';
import { S3NativeCrypto } from './S3NativeAdapters';
import { JoinCrypto, JoinCipher, JoinError, joinFixed } from './S3BootstrapProtocol';
import { Ed25519HuksIdentityService } from '../crypto/Ed25519HuksIdentityService';
import { X25519RawKeyAgreementService } from '../crypto/X25519RawKeyAgreementService';
import { AesGcmCryptoService } from '../crypto/AesGcmCryptoService';
import { CryptoVectorService, decodeBase64Url, encodeBase64Url } from '../crypto/CryptoVectorService';

export class S3BootstrapNativeCrypto implements JoinCrypto {
  private hash: S3NativeCrypto = new S3NativeCrypto();
  private identity: Ed25519HuksIdentityService = new Ed25519HuksIdentityService();
  private verification: CryptoVectorService = new CryptoVectorService();
  private agreement: X25519RawKeyAgreementService = new X25519RawKeyAgreementService();
  private cipher: AesGcmCryptoService = new AesGcmCryptoService();
  hmac(key: Uint8Array, bytes: Uint8Array): Promise<Uint8Array> { return this.hash.hmac(key, bytes); }
  async sign(reference: string, message: string): Promise<string> {
    const result = await this.identity.signAuthTranscriptWithRef(reference, message);
    if (!result.ok || result.signature === undefined) throw new JoinError('signing');
    return result.signature;
  }
  async verify(publicKey: string, message: string, signature: string): Promise<boolean> {
    return this.verification.verifyEd25519Signature(publicKey, message, signature).ok;
  }
  async agree(privateKey: string, peer: string): Promise<Uint8Array> {
    const scalar = joinFixed(privateKey, 32);
    try {
      return await this.agreement.deriveSharedSecret(scalar, joinFixed(peer, 32));
    } catch (_) { throw new JoinError('crypto'); }
    finally { scalar.fill(0); }
  }
  async publicKey(privateKey: string): Promise<string> {
    // X25519 public key is scalar multiplication by the standard base point 9.
    const base = new Uint8Array(32); base[0] = 9;
    return encodeBase64Url(await this.agree(privateKey, encodeBase64Url(base)));
  }
  async encrypt(key: Uint8Array, nonce: string, aad: string, plaintext: string): Promise<JoinCipher> {
    const encoder = new util.TextEncoder();
    const clear = encoder.encodeInto(plaintext);
    try {
      const result = this.cipher.encryptBase64Url(encodeBase64Url(key), nonce, encodeBase64Url(encoder.encodeInto(aad)), encodeBase64Url(clear));
      if (!result.ok || result.body === undefined || result.tag === undefined) throw new JoinError('crypto');
      return { body: result.body, tag: result.tag };
    } finally { clear.fill(0); }
  }
  async decrypt(key: Uint8Array, nonce: string, aad: string, body: string, tag: string): Promise<string> {
    const result = this.cipher.decryptBase64Url(encodeBase64Url(key), nonce, encodeBase64Url(new util.TextEncoder().encodeInto(aad)), body, tag);
    if (!result.ok || result.plaintext === undefined) throw new JoinError('crypto');
    const clear = decodeBase64Url(result.plaintext);
    if (clear === null) throw new JoinError('crypto');
    try { return util.TextDecoder.create('utf-8', { fatal: true }).decodeToString(clear); }
    finally { clear.fill(0); }
  }
}
