import { util } from '@kit.ArkTS';
import { S3RelayConfig } from '../../models/S3RelayConfig';
import { S3Credentials, S3Error } from './S3Protocol';
import { S3SettingsProbe, S3SettingsError } from './S3SettingsService';
import { S3RelayClient } from './S3RelayClient';
import { S3NativeCrypto, S3NativeHttp, S3NativeListParser } from './S3NativeAdapters';

export class S3NativeSettingsProbe implements S3SettingsProbe {
  async run(config: S3RelayConfig, pair: S3Credentials): Promise<void> {
    const client = new S3RelayClient(config, pair, new S3NativeCrypto(), new S3NativeHttp(), new S3NativeListParser());
    const key = `${config.prefix}probes/${util.generateRandomUUID(false)}`;
    const payload = new util.TextEncoder().encodeInto('EggClip storage permission probe v1');
    let putRejected = false;
    try {
      try { await client.put(key, payload, { kind: 'notMatch', value: '*' }); }
      catch (error) {
        putRejected = error instanceof S3Error && ['conflict', 'unauthorized', 'notFound'].includes(error.code);
        if (error instanceof Error) throw error;
        throw new S3Error('network');
      }
      await client.head(key);
      const response = await client.get(key);
      if (response.body.length !== payload.length || response.body.some((value: number, index: number) => value !== payload[index])) {
        throw new S3Error('invalidResponse');
      }
      await client.list();
    } finally {
      // A timeout can happen after PUT committed; best-effort cleanup still runs.
      if (!putRejected) {
        try { await client.delete(key); }
        catch (error) { if (!(error instanceof S3Error && error.code === 'notFound')) throw new S3SettingsError('cleanup'); }
      }
    }
  }
}
