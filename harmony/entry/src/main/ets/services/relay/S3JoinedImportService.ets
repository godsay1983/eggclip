import { JoinGrant, JoinInvitation, JoinRequest, JoinError, S3BootstrapProtocol, validateJoinInvitation, validateJoinGrantTarget, joinFixed } from './S3BootstrapProtocol';
import { S3SettingsMetadata, S3CredentialVault, S3SettingsRecord, decodeRelaySettings, cloneRelayConfig, validateRelayCredentials } from './S3SettingsService';
import { S3Credentials } from './S3Protocol';
import { S3JoinedSpace, validateJoinedSpace } from './S3JoinedSpace';

export interface S3SpaceKeyVault {
  write(reference: string, key: Uint8Array): Promise<void>;
  verify(reference: string, expected: Uint8Array | null): Promise<void>;
  remove(reference: string): Promise<void>;
}
export interface S3ImportTicket { raw: string | null; generation: number; }
export type S3ImportOutcome = 'imported' | 'alreadyImported';

// Single-record CAS avoids holding an RDB transaction open across AssetStore/HUKS awaits.
export class S3JoinedImportService {
  private metadata: S3SettingsMetadata;
  private vault: S3CredentialVault;
  private keys: S3SpaceKeyVault;
  private randomId: () => string;
  constructor(metadata: S3SettingsMetadata, vault: S3CredentialVault, keys: S3SpaceKeyVault, randomId: () => string) {
    this.metadata = metadata; this.vault = vault; this.keys = keys; this.randomId = randomId;
  }
  async capture(): Promise<S3ImportTicket> {
    const raw = await this.metadata.read();
    return { raw, generation: decodeRelaySettings(raw).generation };
  }
  async restore(): Promise<S3JoinedSpace | null> {
    const raw = await this.metadata.read();
    const record = decodeRelaySettings(raw);
    if (record.joinedSpace === undefined) return null;
    const pair = record.credentialRef === null ? null : await this.vault.read(record.credentialRef);
    if (pair === null) throw new JoinError('credentials');
    validateRelayCredentials(pair);
    await this.keys.verify(record.joinedSpace.keyRef, null);
    if (await this.metadata.read() !== raw) throw new JoinError('stale');
    return record.joinedSpace;
  }
  async apply(ticket: S3ImportTicket, i: JoinInvitation, r: JoinRequest, grant: JoinGrant,
    protocol: S3BootstrapProtocol, clock: () => number): Promise<S3ImportOutcome> {
    validateJoinGrantTarget(grant, i);
    const binding = await protocol.requestBinding(i, r, clock());
    const raw = await this.metadata.read();
    const old = decodeRelaySettings(raw);
    if (old.joinedSpace?.invitationId === i.invitationId) {
      if (old.joinedSpace.requestBinding !== binding || old.joinedSpace.importGeneration !== ticket.generation + 1) throw new JoinError('consumed');
      await this.restore();
      return 'alreadyImported';
    }
    if (raw !== ticket.raw || old.generation !== ticket.generation) throw new JoinError('stale');
    if (old.generation === 4294967295) throw new JoinError('storage');
    const reference = `eggclip.s3.${this.randomId()}`;
    // Storage UUID is independent of logical space/key version; existing aliases are never overwritten.
    const keyRef = `huks://eggclip/space-key/${this.randomId()}/v1`;
    const joined: S3JoinedSpace = { version: 1, spaceId: i.spaceId, ownerId: i.ownerId, ownerIdentity: i.ownerIdentity,
      deviceId: r.clientId, deviceIdentity: r.clientIdentity, keyVersion: grant.keyVersion, keyRef,
      invitationId: i.invitationId, requestBinding: binding, importGeneration: old.generation + 1 };
    validateJoinedSpace(joined);
    const next: S3SettingsRecord = { generation: old.generation + 1, enabled: true, config: cloneRelayConfig(grant.config), credentialRef: reference, joinedSpace: joined };
    const pair: S3Credentials = { accessKey: grant.accessKey, secretKey: grant.secretKey };
    const key = joinFixed(grant.spaceKey, 32);
    let committed = false;
    try {
      await this.vault.write(reference, pair);
      const check = await this.vault.read(reference);
      if (check === null || check.accessKey !== pair.accessKey || check.secretKey !== pair.secretKey) throw new JoinError('credentials');
      await this.keys.write(keyRef, key);
      await this.keys.verify(keyRef, key);
      validateJoinInvitation(i, clock());
      await this.metadata.compareAndSet(ticket.raw, JSON.stringify(next));
      committed = true;
    } finally {
      key.fill(0);
      if (!committed) {
        try { await this.vault.remove(reference); } catch (_) { /* Only an unreferenced staged secret. */ }
        try { await this.keys.remove(keyRef); } catch (_) { /* Never touches the old active key. */ }
      }
    }
    if (old.credentialRef !== null) { try { await this.vault.remove(old.credentialRef); } catch (_) { /* Post-commit cleanup. */ } }
    if (old.joinedSpace !== undefined) { try { await this.keys.remove(old.joinedSpace.keyRef); } catch (_) { /* Post-commit cleanup. */ } }
    return 'imported';
  }
}
