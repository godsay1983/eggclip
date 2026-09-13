import { describe, expect, it } from '@ohos/hypium';
import { S3NativeCrypto, S3NativeHttp, S3NativeListParser } from '../main/ets/services/relay/S3NativeAdapters';
import { S3Error } from '../main/ets/services/relay/S3Protocol';
import { S3RelayClient } from '../main/ets/services/relay/S3RelayClient';
import { S3RelayConfig, validateS3RelayConfig } from '../main/ets/models/S3RelayConfig';

export default function s3RelayTest() {
  describe('S3RelayConfig', () => {
    it('rejects_outside_prefix_before_invoking_native_adapters', 0, async () => {
      const crypto = new S3NativeCrypto();
      const parser = new S3NativeListParser();
      const client = new S3RelayClient({ schemaVersion: 1, endpoint: 'https://s3.example.com',
        region: 'us-east-1', bucket: 'clip-test', prefix: 'eggclip/', pathStyle: true },
        { accessKey: 'synthetic', secretKey: 'synthetic' }, crypto, new S3NativeHttp(), parser);
      let rejected = false;
      try { await client.get('outside/a'); }
      catch (error) { rejected = error instanceof S3Error && error.code === 'invalidInput'; }
      expect(rejected).assertTrue();
    });
    it('accepts_https_and_rejects_credential_and_path_injection', 0, () => {
      const config: S3RelayConfig = {
        schemaVersion: 1,
        endpoint: 'https://s3.example.com',
        region: 'us-east-1',
        bucket: 'clip-test',
        prefix: 'eggclip/',
        pathStyle: true
      };
      expect(validateS3RelayConfig(config)).assertEqual('ok');
      config.endpoint = 'https://user:synthetic@s3.example.com';
      expect(validateS3RelayConfig(config)).assertEqual('endpoint');
      config.endpoint = 'https://s3.example.com';
      config.prefix = 'eggclip/../';
      expect(validateS3RelayConfig(config)).assertEqual('prefix');
    });
  });
}
