import { S3RelayConfig, validateS3RelayConfig } from '../../models/S3RelayConfig';
import { S3Credentials, S3Error, s3Target } from './S3Protocol';
import { S3JoinedSpace, validateJoinedSpace } from './S3JoinedSpace';

export interface S3SettingsMetadata {
  read(): Promise<string | null>;
  compareAndSet(previous: string | null, next: string): Promise<void>;
}
export interface S3CredentialVault {
  read(reference: string): Promise<S3Credentials | null>;
  write(reference: string, credentials: S3Credentials): Promise<void>;
  remove(reference: string): Promise<void>;
}
export interface S3SettingsProbe { run(config: S3RelayConfig, credentials: S3Credentials): Promise<void>; }
export interface S3SettingsRecord {
  generation: number;
  enabled: boolean;
  config: S3RelayConfig | null;
  credentialRef: string | null;
  joinedSpace?: S3JoinedSpace;
}
export interface S3SettingsView {
  generation: number;
  enabled: boolean;
  config: S3RelayConfig | null;
  credentialsConfigured: boolean;
}
export class S3SettingsError extends Error {
  readonly code: string;
  constructor(code: string) { super(code); this.code = code; }
}
export function cloneRelayConfig(config: S3RelayConfig): S3RelayConfig {
  return { schemaVersion: config.schemaVersion, endpoint: config.endpoint, region: config.region,
    bucket: config.bucket, prefix: config.prefix, pathStyle: config.pathStyle };
}
export function validateRelayCredentials(pair: S3Credentials): void {
  if (typeof pair.accessKey !== 'string' || !/^[A-Za-z0-9_-]{1,128}$/.test(pair.accessKey) ||
    typeof pair.secretKey !== 'string' || !/^[\x21-\x7e]{1,256}$/.test(pair.secretKey)) throw new S3SettingsError('credentials');
}
export function decodeRelaySettings(raw: string | null): S3SettingsRecord {
  if (raw === null) return { generation: 0, enabled: false, config: null, credentialRef: null };
  try {
    const record = JSON.parse(raw) as S3SettingsRecord;
    const recordKeys: string[] = ['generation', 'enabled', 'config', 'credentialRef'];
    if (record.joinedSpace !== undefined) recordKeys.push('joinedSpace');
    if (Object.keys(record).length !== recordKeys.length || Object.keys(record).some((key: string) => !recordKeys.includes(key))) throw new Error('storage');
    if (!Number.isInteger(record.generation) || record.generation < 0 || record.generation > 4294967295 ||
      typeof record.enabled !== 'boolean' || (record.config === null) !== (record.credentialRef === null) ||
      (record.enabled && record.config === null)) throw new Error('storage');
    if (record.joinedSpace !== undefined) {
      validateJoinedSpace(record.joinedSpace);
      if (record.config === null || record.joinedSpace.importGeneration > record.generation) throw new Error('storage');
    }
    if (record.config !== null) {
      const configKeys: string[] = ['schemaVersion', 'endpoint', 'region', 'bucket', 'prefix', 'pathStyle'];
      if (Object.keys(record.config).length !== configKeys.length || Object.keys(record.config).some((key: string) => !configKeys.includes(key))) throw new Error('storage');
      if (validateS3RelayConfig(record.config) !== 'ok' || typeof record.config.pathStyle !== 'boolean' ||
        typeof record.credentialRef !== 'string' || !/^eggclip\.s3\.[a-f0-9-]{36}$/.test(record.credentialRef)) throw new Error('storage');
    }
    return record;
  } catch (_) { throw new S3SettingsError('storage'); }
}

// Metadata CAS is the commit point. A single immutable vault record keeps AK/SK atomic.
export class S3SettingsService {
  private busy: boolean = false;
  private metadata: S3SettingsMetadata;
  private vault: S3CredentialVault;
  private probe: S3SettingsProbe;
  private randomId: () => string;
  constructor(metadata: S3SettingsMetadata, vault: S3CredentialVault,
    probe: S3SettingsProbe, randomId: () => string) {
    this.metadata = metadata; this.vault = vault; this.probe = probe; this.randomId = randomId;
  }

  private async pair(record: S3SettingsRecord): Promise<S3Credentials> {
    if (record.credentialRef === null) throw new S3SettingsError('credentials');
    try {
      const pair = await this.vault.read(record.credentialRef);
      if (pair === null) throw new S3SettingsError('credentials');
      validateRelayCredentials(pair);
      return pair;
    } catch (_) { throw new S3SettingsError('credentials'); }
  }
  private async view(record: S3SettingsRecord): Promise<S3SettingsView> {
    let configured = false;
    if (record.credentialRef !== null) {
      try { await this.pair(record); configured = true; } catch (_) { configured = false; }
    }
    return { generation: record.generation, enabled: record.enabled,
      config: record.config === null ? null : cloneRelayConfig(record.config), credentialsConfigured: configured };
  }
  async load(): Promise<S3SettingsView> { return this.view(decodeRelaySettings(await this.metadata.read())); }

  async save(expected: number, draft: S3RelayConfig, input: S3Credentials | null, enabled: boolean): Promise<S3SettingsView> {
    if (this.busy) throw new S3SettingsError('stale');
    this.busy = true;
    let newRef: string | null = null;
    let committed = false;
    try {
      const config = cloneRelayConfig(draft);
      const supplied: S3Credentials | null = input === null ? null : { accessKey: input.accessKey, secretKey: input.secretKey };
      try { s3Target(config, null); } catch (_) { throw new S3SettingsError('invalidInput'); }
      const raw = await this.metadata.read();
      const old = decodeRelaySettings(raw);
      if (old.generation !== expected) throw new S3SettingsError('stale');
      let pair: S3Credentials;
      if (supplied !== null) { validateRelayCredentials(supplied); pair = supplied; }
      else {
        if (old.config === null || JSON.stringify(cloneRelayConfig(old.config)) !== JSON.stringify(config)) throw new S3SettingsError('credentials');
        pair = await this.pair(old);
      }
      if (old.generation === 4294967295) throw new S3SettingsError('storage');
      if (supplied !== null) {
        newRef = `eggclip.s3.${this.randomId()}`;
        try {
          await this.vault.write(newRef, pair);
          const verified = await this.vault.read(newRef);
          if (verified === null || verified.accessKey !== pair.accessKey || verified.secretKey !== pair.secretKey) throw new S3SettingsError('credentials');
        } catch (_) { throw new S3SettingsError('credentials'); }
      }
      const next: S3SettingsRecord = { generation: old.generation + 1, enabled, config, credentialRef: newRef ?? old.credentialRef };
      if (old.config !== null && JSON.stringify(cloneRelayConfig(old.config)) === JSON.stringify(config)) next.joinedSpace = old.joinedSpace;
      await this.metadata.compareAndSet(raw, JSON.stringify(next));
      committed = true;
      if (newRef !== null && old.credentialRef !== null) {
        try { await this.vault.remove(old.credentialRef); } catch (_) { /* Old orphan is never selected again. */ }
      }
      return this.view(next);
    } finally {
      if (!committed && newRef !== null) {
        try { await this.vault.remove(newRef); } catch (_) { /* Unreferenced secret, not active configuration. */ }
      }
      this.busy = false;
    }
  }
  async disable(expected: number): Promise<S3SettingsView> {
    const raw = await this.metadata.read();
    const record = decodeRelaySettings(raw);
    if (record.generation !== expected) throw new S3SettingsError('stale');
    if (record.generation === 4294967295) throw new S3SettingsError('storage');
    record.enabled = false;
    record.generation++;
    await this.metadata.compareAndSet(raw, JSON.stringify(record));
    return this.view(record);
  }
  async test(expected: number): Promise<void> {
    const record = decodeRelaySettings(await this.metadata.read());
    if (record.generation !== expected) throw new S3SettingsError('stale');
    if (record.config === null) throw new S3SettingsError('invalidInput');
    const pair = await this.pair(record);
    let failure: Error | null = null;
    try { await this.probe.run(cloneRelayConfig(record.config), pair); }
    catch (error) { failure = error instanceof Error ? error : new S3SettingsError('network'); }
    if (decodeRelaySettings(await this.metadata.read()).generation !== expected) throw new S3SettingsError('stale');
    if (failure !== null) throw failure;
  }
}
