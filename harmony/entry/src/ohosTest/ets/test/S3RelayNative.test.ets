import { describe, expect, it } from '@ohos/hypium';
import { S3NativeCrypto, S3NativeListParser } from '../../../main/ets/services/relay/S3NativeAdapters';
import { S3Signer, ascii, hex } from '../../../main/ets/services/relay/S3Protocol';
import { util } from '@kit.ArkTS';
import { S3CredentialAssetStore } from '../../../main/ets/services/relay/S3CredentialAssetStore';

// Requires a Harmony device runtime. Local Test SDK stubs return empty digests.
export default function s3RelayNativeTest() {
  describe('S3RelayNative', () => {
    it('stores_and_removes_a_unique_synthetic_asset_record', 0, async () => {
      const vault = new S3CredentialAssetStore();
      const reference = `eggclip.s3.${util.generateRandomUUID(false)}`;
      try {
        await vault.write(reference, { accessKey: 'syntheticAK', secretKey: 'syntheticSK' });
        const restored = await vault.read(reference);
        expect(restored?.accessKey).assertEqual('syntheticAK');
        expect(restored?.secretKey).assertEqual('syntheticSK');
      } finally { await vault.remove(reference); }
      expect(await vault.read(reference)).assertNull();
    });
    it('signs_official_aws_vector_with_native_crypto', 0, async () => {
      const crypto = new S3NativeCrypto();
      expect(hex(await crypto.sha256(ascii('abc')))).assertEqual('ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad');
      const signer = new S3Signer(crypto, { accessKey: 'AKIAIOSFODNN7EXAMPLE',
        secretKey: 'wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY' }, 'us-east-1');
      const url = await signer.presign('20130524T000000Z', 'GET',
        { host: 'examplebucket.s3.amazonaws.com', path: '/test.txt' }, 86400);
      expect(url.includes('aeeed9bbccd4d02ee5c0109b86d86835f995330da4c265957d157751f604d404')).assertTrue();
    });
    it('parses_real_xml_entities_and_continuation_token', 0, () => {
      const parser = new S3NativeListParser();
      const page = parser.parse(ascii('<ListBucketResult><IsTruncated>true</IsTruncated><Contents><Key>eggclip/a</Key></Contents><NextContinuationToken>a+/=&amp;b</NextContinuationToken></ListBucketResult>'), 'eggclip/', null);
      expect(page.keys[0]).assertEqual('eggclip/a');
      expect(page.nextToken).assertEqual('a+/=&b');
    });
  });
}
