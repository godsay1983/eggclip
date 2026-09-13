import cryptoFramework from '@ohos.security.cryptoFramework';

// RFC 8410 PKCS#8 / SubjectPublicKeyInfo wrappers for RFC 7748 raw keys.
// Preserve all 32 bytes verbatim: bigint conversion can reverse bytes or lose zeros.
const PRIVATE_PREFIX: number[] = [0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x6e, 0x04, 0x22, 0x04, 0x20];
const PUBLIC_PREFIX: number[] = [0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x6e, 0x03, 0x21, 0x00];

export class X25519RawKeyAgreementService {
  async deriveSharedSecret(privateKey: Uint8Array, peerPublicKey: Uint8Array): Promise<Uint8Array> {
    if (privateKey.length !== 32 || peerPublicKey.length !== 32) throw new Error('Invalid X25519 key length');
    const privateDer = wrap(PRIVATE_PREFIX, privateKey);
    const publicDer = wrap(PUBLIC_PREFIX, peerPublicKey);
    let importedPrivate: cryptoFramework.PriKey | null = null;
    try {
      const generator = cryptoFramework.createAsyKeyGenerator('X25519');
      importedPrivate = (await generator.convertKey(null, { data: privateDer })).priKey;
      const importedPublic = (await generator.convertKey({ data: publicDer }, null)).pubKey;
      const secret = (await cryptoFramework.createKeyAgreement('X25519').generateSecret(importedPrivate, importedPublic)).data;
      let nonzero = 0;
      for (const byte of secret) nonzero |= byte;
      if (secret.length !== 32 || nonzero === 0) {
        secret.fill(0);
        throw new Error('Invalid X25519 shared secret');
      }
      return secret;
    } finally {
      privateDer.fill(0);
      if (importedPrivate !== null) importedPrivate.clearMem();
    }
  }
}

function wrap(prefix: number[], raw: Uint8Array): Uint8Array {
  const der = new Uint8Array(prefix.length + raw.length);
  der.set(prefix);
  der.set(raw, prefix.length);
  return der;
}
