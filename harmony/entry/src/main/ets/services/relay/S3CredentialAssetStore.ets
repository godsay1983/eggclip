import { asset } from '@kit.AssetStoreKit';
import { util } from '@kit.ArkTS';
import { BusinessError } from '@kit.BasicServicesKit';
import { S3Credentials } from './S3Protocol';
import { S3CredentialVault, S3SettingsError, validateRelayCredentials } from './S3SettingsService';

// Only SECRET contains credentials. Alias is a random local revision, never an AK or endpoint.
export class S3CredentialAssetStore implements S3CredentialVault {
  private query(reference: string): asset.AssetMap {
    const values: asset.AssetMap = new Map();
    values.set(asset.Tag.ALIAS, new util.TextEncoder().encodeInto(reference));
    return values;
  }
  async read(reference: string): Promise<S3Credentials | null> {
    const query = this.query(reference);
    query.set(asset.Tag.RETURN_TYPE, asset.ReturnType.ALL);
    query.set(asset.Tag.RETURN_LIMIT, 1);
    try {
      const result = await asset.query(query);
      if (result.length === 0) return null;
      const bytes = result[0].get(asset.Tag.SECRET);
      if (!(bytes instanceof Uint8Array)) throw new S3SettingsError('credentials');
      try {
        const pair = JSON.parse(util.TextDecoder.create('utf-8', { fatal: true }).decodeToString(bytes)) as S3Credentials;
        validateRelayCredentials(pair);
        return pair;
      } finally { bytes.fill(0); }
    } catch (error) {
      if ((error as BusinessError).code === 24000002) return null;
      throw new S3SettingsError('credentials');
    }
  }
  async write(reference: string, pair: S3Credentials): Promise<void> {
    validateRelayCredentials(pair);
    const bytes = new util.TextEncoder().encodeInto(JSON.stringify(pair));
    const attributes = this.query(reference);
    attributes.set(asset.Tag.SECRET, bytes);
    attributes.set(asset.Tag.ACCESSIBILITY, asset.Accessibility.DEVICE_UNLOCKED);
    attributes.set(asset.Tag.SYNC_TYPE, asset.SyncType.NEVER);
    try { await asset.add(attributes); }
    catch (_) { throw new S3SettingsError('credentials'); }
    finally { bytes.fill(0); }
  }
  async remove(reference: string): Promise<void> {
    try { await asset.remove(this.query(reference)); }
    catch (error) {
      if ((error as BusinessError).code !== 24000002) throw new S3SettingsError('credentials');
    }
  }
}
