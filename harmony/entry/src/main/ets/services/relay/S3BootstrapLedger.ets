import { JoinInvitation, JoinRequest, JoinResponse, JoinError, S3BootstrapProtocol, joinFixed, validateJoinInvitation } from './S3BootstrapProtocol';

export interface JoinLedger {
  read(id: string): Promise<string | null>;
  compareAndSet(id: string, previous: string | null, next: string): Promise<void>;
}
interface Record {
  version: number; expiresAt: number; generation: number; state: string;
  binding: string | null; response: JoinResponse | null;
}
interface Stored { wire: string; record: Record; }

// Stores only public metadata, a keyed request binding, and the signed ciphertext.
export class S3BootstrapLedger {
  private store: JoinLedger;
  private protocol: S3BootstrapProtocol;
  private clock: () => number;
  constructor(store: JoinLedger, protocol: S3BootstrapProtocol, clock: () => number) {
    this.store = store; this.protocol = protocol; this.clock = clock;
  }
  private async read(id: string): Promise<Stored> {
    const wire = await this.store.read(id);
    if (wire === null) throw new JoinError('missing');
    if (wire.length > 8192) throw new JoinError('storage');
    try {
      const r = JSON.parse(wire) as Record;
      if (r === null || Object.keys(r).length !== 6 || r.version !== 1 || !Number.isSafeInteger(r.expiresAt) ||
        !Number.isInteger(r.generation) || r.generation < 0 || r.generation > 4294967295 ||
        !['pending', 'approved', 'cancelled'].includes(r.state) ||
        (r.state === 'approved' && (r.binding === null || r.response === null)) ||
        (r.state !== 'approved' && (r.binding !== null || r.response !== null))) throw new JoinError('storage');
      if (r.binding !== null) joinFixed(r.binding, 32);
      return { wire, record: r };
    } catch (_) { throw new JoinError('storage'); }
  }
  private async write(id: string, previous: string | null, record: Record): Promise<void> {
    const wire = JSON.stringify(record);
    if (wire.length > 8192) throw new JoinError('tooLarge');
    await this.store.compareAndSet(id, previous, wire);
  }
  async register(i: JoinInvitation, generation: number): Promise<void> {
    validateJoinInvitation(i, this.clock());
    if (!Number.isInteger(generation) || generation < 0 || generation > 4294967295) throw new JoinError('invalid');
    const record: Record = { version: 1, expiresAt: i.expiresAt, generation, state: 'pending', binding: null, response: null };
    await this.write(i.invitationId, null, record);
  }
  // Caller serializes settings changes with approval; captured binding prevents peer substitution.
  async approve(i: JoinInvitation, request: JoinRequest, confirmedBinding: string, generation: number,
    seal: () => Promise<JoinResponse>): Promise<JoinResponse> {
    const binding = await this.protocol.requestBinding(i, request, this.clock());
    if (binding !== confirmedBinding) throw new JoinError('confirmation');
    const stored = await this.read(i.invitationId); const record = stored.record;
    if (record.generation !== generation || record.expiresAt !== i.expiresAt) throw new JoinError('stale');
    if (record.state === 'cancelled') throw new JoinError('cancelled');
    if (record.state === 'approved') {
      if (record.binding !== binding) throw new JoinError('consumed');
      if (record.response === null) throw new JoinError('storage');
      await this.protocol.verifyResponse(i, request, record.response, this.clock());
      validateJoinInvitation(i, this.clock());
      return record.response;
    }
    const response = await seal();
    await this.protocol.verifyResponse(i, request, response, this.clock());
    validateJoinInvitation(i, this.clock());
    if (response.version !== 1 || response.invitationId !== i.invitationId) throw new JoinError('invalid');
    record.state = 'approved'; record.binding = binding; record.response = response;
    await this.write(i.invitationId, stored.wire, record);
    return response;
  }
  async cancel(id: string): Promise<void> {
    const stored = await this.read(id);
    if (stored.record.state === 'approved') throw new JoinError('consumed');
    if (stored.record.state === 'cancelled') return;
    stored.record.state = 'cancelled';
    await this.write(id, stored.wire, stored.record);
  }
}
