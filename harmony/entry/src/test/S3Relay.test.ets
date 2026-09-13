import { describe, expect, it } from '@ohos/hypium';
import { S3RelayConfig, validateS3RelayConfig } from '../main/ets/models/S3RelayConfig';

export default function s3RelayTest() {
  describe('S3RelayConfig', () => {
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
