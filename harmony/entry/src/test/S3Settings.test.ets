import { describe, expect, it } from '@ohos/hypium';
import { S3RelayConfig } from '../main/ets/models/S3RelayConfig';
import { S3Credentials } from '../main/ets/services/relay/S3Protocol';
import { S3SettingsService, S3SettingsMetadata, S3CredentialVault, S3SettingsProbe, S3SettingsError } from '../main/ets/services/relay/S3SettingsService';

class MemoryMetadata implements S3SettingsMetadata {
  value: string | null = null;
  fail: boolean = false;
  async read(): Promise<string | null> { return this.value; }
  async compareAndSet(old: string | null, next: string): Promise<void> {
    if (this.fail) throw new S3SettingsError('storage');
    if (old !== this.value) throw new S3SettingsError('stale');
    this.value = next;
  }
}
class MemoryVault implements S3CredentialVault {
  values: Map<string, S3Credentials> = new Map();
  async read(key: string): Promise<S3Credentials | null> { return this.values.get(key) ?? null; }
  async write(key: string, pair: S3Credentials): Promise<void> { this.values.set(key, pair); }
  async remove(key: string): Promise<void> { this.values.delete(key); }
}
class NoProbe implements S3SettingsProbe {
  async run(_config: S3RelayConfig, _pair: S3Credentials): Promise<void> {}
}
const CONFIG: S3RelayConfig = { schemaVersion: 1, endpoint: 'https://s3.example.com', region: 'us-east-1',
  bucket: 'clip-test', prefix: 'eggclip/', pathStyle: true };
const PAIR: S3Credentials = { accessKey: 'syntheticAK', secretKey: 'syntheticSK' };
let revision: number = 0;
function reference(): string { revision++; return `00000000-0000-4000-8000-${revision.toString().padStart(12, '0')}`; }

export default function s3SettingsTest() {
  describe('S3Settings', () => {
    it('restores_public_config_and_keeps_credentials_separate', 0, async () => {
      const metadata = new MemoryMetadata(); const vault = new MemoryVault();
      const service = new S3SettingsService(metadata, vault, new NoProbe(), reference);
      await service.save(0, CONFIG, PAIR, true);
      const restarted = new S3SettingsService(metadata, vault, new NoProbe(), reference);
      const view = await restarted.load();
      expect(view.enabled).assertTrue(); expect(view.credentialsConfigured).assertTrue();
      expect(view.generation).assertEqual(1); expect(view.config?.bucket).assertEqual('clip-test');
      expect((metadata.value ?? '').includes('synthetic')).assertFalse();
      expect(JSON.stringify(view).includes('synthetic')).assertFalse();
    });
    it('metadata_failure_rolls_back_new_vault_revision', 0, async () => {
      const metadata = new MemoryMetadata(); const vault = new MemoryVault();
      const service = new S3SettingsService(metadata, vault, new NoProbe(), reference);
      await service.save(0, CONFIG, PAIR, true);
      const previous = metadata.value; metadata.fail = true;
      let failed = false;
      try { await service.save(1, CONFIG, PAIR, false); }
      catch (error) { failed = error instanceof S3SettingsError && error.code === 'storage'; }
      expect(failed).assertTrue(); expect(metadata.value).assertEqual(previous); expect(vault.values.size).assertEqual(1);
    });
    it('disabling_keeps_credentials_and_stale_save_is_rejected', 0, async () => {
      const metadata = new MemoryMetadata(); const vault = new MemoryVault();
      const service = new S3SettingsService(metadata, vault, new NoProbe(), reference);
      await service.save(0, CONFIG, PAIR, true);
      const disabled = await service.disable(1);
      expect(disabled.enabled).assertFalse(); expect(disabled.credentialsConfigured).assertTrue();
      let stale = false;
      try { await service.save(1, CONFIG, null, true); }
      catch (error) { stale = error instanceof S3SettingsError && error.code === 'stale'; }
      expect(stale).assertTrue(); expect((await service.load()).generation).assertEqual(2);
    });
  });
}
