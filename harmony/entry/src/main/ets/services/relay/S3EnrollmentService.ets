import { JoinCrypto, JoinGrant, JoinInvitation, JoinRequest, JoinError, S3BootstrapProtocol,
  validateJoinInvitation, validateJoinGrantTarget } from './S3BootstrapProtocol';
import { JoinLedger, S3BootstrapLedger } from './S3BootstrapLedger';
import { S3BootstrapTransport, invitationString, parseInvitationString } from './S3BootstrapTransport';
import { S3RelayClient } from './S3RelayClient';
import { S3Error } from './S3Protocol';
import { encodeBase64Url } from '../crypto/CryptoVectorService';
import { cloneRelayConfig } from './S3SettingsService';
import { S3JoinedImportService, S3ImportTicket, S3ImportOutcome } from './S3JoinedImportService';

export interface EnrollmentRandom { bytes(length: number): Promise<Uint8Array>; uuid(): string; }
export interface EnrollmentIdentity { deviceId: string; publicKey: string; privateKeyRef: string; }
export interface EnrollmentApproval { code: string; binding: string; }
async function randomText(random: EnrollmentRandom, length: number): Promise<string> {
  const bytes = await random.bytes(length);
  try { if (bytes.length !== length) throw new JoinError('crypto'); return encodeBase64Url(bytes); }
  finally { bytes.fill(0); }
}
function failure(error: Object): JoinError {
  if (error instanceof JoinError) return error;
  if (error instanceof S3Error) return new JoinError(error.code);
  return new JoinError('network');
}

// Native service state only: no raw grant or private key belongs in an observable store.
export class S3OwnerEnrollment {
  private invite: JoinInvitation;
  private grant: JoinGrant;
  private privateKey: string;
  private identityRef: string;
  private generation: number;
  private ledger: S3BootstrapLedger;
  private client: S3RelayClient;
  private protocol: S3BootstrapProtocol;
  private random: EnrollmentRandom;
  private clock: () => number;
  private constructor(invite: JoinInvitation, grant: JoinGrant, privateKey: string, identityRef: string,
    generation: number, ledger: S3BootstrapLedger, client: S3RelayClient, protocol: S3BootstrapProtocol,
    random: EnrollmentRandom, clock: () => number) {
    this.invite = invite; this.grant = grant; this.privateKey = privateKey; this.identityRef = identityRef;
    this.generation = generation; this.ledger = ledger; this.client = client; this.protocol = protocol; this.random = random; this.clock = clock;
  }
  static async start(input: JoinGrant, spaceId: string, identity: EnrollmentIdentity, generation: number,
    store: JoinLedger, client: S3RelayClient, crypto: JoinCrypto, random: EnrollmentRandom, clock: () => number): Promise<S3OwnerEnrollment> {
    const grant: JoinGrant = { config: cloneRelayConfig(input.config), accessKey: input.accessKey,
      secretKey: input.secretKey, spaceKey: input.spaceKey, keyVersion: input.keyVersion };
    const privateKey = await randomText(random, 32);
    const createdAt = Math.floor(clock() / 1000) * 1000;
    const invitationId = random.uuid();
    const key = `${grant.config.prefix}bootstrap/${invitationId}/`;
    const invite: JoinInvitation = { version: 1, invitationId, spaceId, ownerId: identity.deviceId,
      ownerIdentity: identity.publicKey, ownerEphemeral: await crypto.publicKey(privateKey), createdAt,
      expiresAt: createdAt + 300000, secret: await randomText(random, 32),
      requestUrl: await client.invitationUrlAt(key + 'request', 'PUT', 300, createdAt),
      responseUrl: await client.invitationUrlAt(key + 'response', 'GET', 300, createdAt) };
    validateJoinInvitation(invite, clock()); validateJoinGrantTarget(grant, invite);
    const protocol = new S3BootstrapProtocol(crypto);
    const ledger = new S3BootstrapLedger(store, protocol, clock);
    await ledger.register(invite, generation);
    return new S3OwnerEnrollment(invite, grant, privateKey, identity.privateKeyRef, generation, ledger, client, protocol, random, clock);
  }
  invitationString(): string { return invitationString(this.invite, this.clock()); }
  private key(leaf: string): string { return `${this.grant.config.prefix}bootstrap/${this.invite.invitationId}/${leaf}`; }
  async pollRequest(): Promise<JoinRequest | null> {
    validateJoinInvitation(this.invite, this.clock());
    try {
      const response = await this.client.get(this.key('request'));
      validateJoinInvitation(this.invite, this.clock());
      if (response.body.length > 8192) throw new JoinError('tooLarge');
      let wire = '';
      for (const byte of response.body) { if (byte > 127) throw new JoinError('invalid'); wire += String.fromCharCode(byte); }
      let request: JoinRequest;
      try { request = JSON.parse(wire) as JoinRequest; } catch (_) { throw new JoinError('invalid'); }
      await this.protocol.verifyRequest(this.invite, request, this.clock());
      validateJoinInvitation(this.invite, this.clock());
      return request;
    } catch (error) {
      validateJoinInvitation(this.invite, this.clock());
      if (error instanceof S3Error && error.code === 'notFound') return null;
      throw failure(error);
    }
  }
  async confirmation(request: JoinRequest): Promise<EnrollmentApproval> {
    return { code: await this.protocol.confirmationCode(this.invite, request, this.clock()),
      binding: await this.protocol.requestBinding(this.invite, request, this.clock()) };
  }
  async approveAndDeliver(request: JoinRequest, confirmedBinding: string, generation: number): Promise<void> {
    if (generation !== this.generation) throw new JoinError('stale');
    const response = await this.ledger.approve(this.invite, request, confirmedBinding, generation, async () => {
      const nonce = await randomText(this.random, 12);
      return this.protocol.sealGrant(this.invite, request, this.privateKey, this.identityRef, this.grant, nonce, this.clock());
    });
    validateJoinInvitation(this.invite, this.clock());
    const text = JSON.stringify(response); const bytes = new Uint8Array(text.length);
    for (let n = 0; n < text.length; n++) bytes[n] = text.charCodeAt(n);
    try { await this.client.put(this.key('response'), bytes, { kind: 'none', value: '' }); }
    catch (error) { throw failure(error); }
    validateJoinInvitation(this.invite, this.clock());
  }
  async cancel(): Promise<void> { await this.ledger.cancel(this.invite.invitationId); await this.cleanup(); }
  async cleanup(): Promise<void> {
    let failed = false;
    for (const leaf of ['request', 'response']) {
      try { await this.client.delete(this.key(leaf)); }
      catch (error) { if (!(error instanceof S3Error && error.code === 'notFound')) failed = true; }
    }
    if (failed) throw new JoinError('cleanup');
  }
}

export class S3JoiningEnrollment {
  expiresAt(): number { return this.invite.expiresAt; }
  private importer: S3JoinedImportService | null = null;
  private importTicket: S3ImportTicket | null = null;
  private invite: JoinInvitation;
  private request: JoinRequest;
  private privateKey: string;
  private protocol: S3BootstrapProtocol;
  private transport: S3BootstrapTransport;
  private clock: () => number;
  private constructor(invite: JoinInvitation, request: JoinRequest, privateKey: string, protocol: S3BootstrapProtocol,
    transport: S3BootstrapTransport, clock: () => number) {
    this.invite = invite; this.request = request; this.privateKey = privateKey;
    this.protocol = protocol; this.transport = transport; this.clock = clock;
  }
  static async fromString(value: string, identity: EnrollmentIdentity, crypto: JoinCrypto, random: EnrollmentRandom,
    transport: S3BootstrapTransport, clock: () => number): Promise<S3JoiningEnrollment> {
    const invite = parseInvitationString(value, clock());
    let privateKey:string;
    let nonce:string;
    try { privateKey = await randomText(random, 32); nonce = await randomText(random, 32); }
    catch (_) { throw new JoinError('random'); }
    let clientEphemeral:string;
    try { clientEphemeral = await crypto.publicKey(privateKey); }
    catch (_) { throw new JoinError('keyAgreement'); }
    const request: JoinRequest = { version: 1, invitationId: invite.invitationId, clientId: identity.deviceId,
      clientIdentity: identity.publicKey, clientEphemeral, nonce, signature: '', proof: '' };
    const protocol = new S3BootstrapProtocol(crypto);
    let signed:JoinRequest;
    try { signed = await protocol.signRequest(invite, request, identity.privateKeyRef, clock()); }
    catch (e) {
      if (e instanceof JoinError && ['expired', 'invalid', 'identity', 'signing'].includes(e.code)) throw e;
      throw new JoinError('requestProof');
    }
    return new S3JoiningEnrollment(invite, signed, privateKey, protocol, transport, clock);
  }
  confirmationCode(): Promise<string> { return this.protocol.confirmationCode(this.invite, this.request, this.clock()); }
  static async forImport(value: string, identity: EnrollmentIdentity, crypto: JoinCrypto, random: EnrollmentRandom,
    transport: S3BootstrapTransport, clock: () => number, importer: S3JoinedImportService): Promise<S3JoiningEnrollment> {
    let ticket:S3ImportTicket;
    try { ticket = await importer.capture(); }
    catch (_) { throw new JoinError('settingsRead'); }
    const session = await S3JoiningEnrollment.fromString(value, identity, crypto, random, transport, clock);
    session.importer = importer; session.importTicket = ticket;
    return session;
  }
  async pollAndImport(): Promise<S3ImportOutcome | null> {
    if (this.importer === null || this.importTicket === null) throw new JoinError('invalid');
    const grant = await this.pollGrant();
    if (grant === null) return null;
    return this.importer.apply(this.importTicket, this.invite, this.request, grant, this.protocol, this.clock);
  }
  submit(): Promise<void> { return this.transport.submit(this.invite, this.request); }
  // Native importer must atomically consume invitationId before making this configuration active.
  async pollGrant(): Promise<JoinGrant | null> {
    const response = await this.transport.receive(this.invite, this.request);
    if (response === null) return null;
    return this.protocol.openGrant(this.invite, this.request, response, this.privateKey, this.clock());
  }
}
