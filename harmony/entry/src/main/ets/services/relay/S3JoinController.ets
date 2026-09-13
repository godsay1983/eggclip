// UI-safe state: never retain an invitation, credential or space key in a snapshot.
export interface S3JoinSession {
  expiresAt(): number;
  confirmationCode(): Promise<string>;
  submit(): Promise<void>;
  pollAndImport(): Promise<string | null>;
}
export interface S3JoinSnapshot { phase: string; code: string; expiresAt: number; error: string; }
export function emptyS3JoinSnapshot(): S3JoinSnapshot { return { phase: '', code: '', expiresAt: 0, error: '' }; }
export class S3JoinController {
  private session: S3JoinSession | null = null;
  private view: S3JoinSnapshot = emptyS3JoinSnapshot();
  private factory: (value: string) => Promise<S3JoinSession>;
  private clock: () => number;
  private busy: boolean = false;
  private revision: number = 0;
  constructor(factory: (value: string) => Promise<S3JoinSession>, clock: () => number = () => Date.now()) {
    this.factory = factory; this.clock = clock;
  }
  dispose(): void { this.revision++; this.session = null; this.view = emptyS3JoinSnapshot(); }
  private snapshot(error: string = ''): S3JoinSnapshot { return { phase: this.view.phase, code: this.view.code, expiresAt: this.view.expiresAt, error }; }
  async run(action: string, input: string = ''): Promise<S3JoinSnapshot> {
    if (this.busy) return this.snapshot('busy');
    const revision = this.revision;
    this.busy = true;
    let failureStage = action === 'join' ? 'initialization' : 'network';
    try {
      if (action === 'cancel') { this.dispose(); return this.snapshot(); }
      if (action === 'join') {
        if (this.session !== null) return this.snapshot('busy');
        const session = await this.factory(input.trim());
        failureStage = 'confirmation';
        const code = await session.confirmationCode();
        if (revision !== this.revision) return this.snapshot();
        this.session = session;
        this.view = { phase: 'review', code, expiresAt: session.expiresAt(), error: '' };
      } else if (this.session !== null) {
        if (this.clock() >= this.view.expiresAt && this.view.phase !== 'joined') return this.snapshot('expired');
        if (action === 'confirm' && this.view.phase === 'review') {
          await this.session.submit();
          if (revision === this.revision) this.view.phase = 'receiving';
        } else if (action === 'poll' && this.view.phase === 'receiving') {
          const result = await this.session.pollAndImport();
          if (revision === this.revision && result !== null) { this.view.phase = 'joined'; this.session = null; }
        }
      }
      return this.snapshot();
    } catch (error) {
      if (revision !== this.revision) return this.snapshot();
      const message = error instanceof Error ? error.message : '';
      if (message === 'conflict' && action === 'confirm' && this.view.phase === 'review') {
        this.view.phase = 'receiving'; return this.snapshot();
      }
      const known = ['expired', 'stale', 'identity', 'spaceKey', 'credentials', 'storage', 'invalid', 'busy',
        'settingsRead', 'identityRead', 'identityKey', 'random', 'keyAgreement', 'signing', 'requestProof', 'confirmation', 'initialization',
        'spaceKeyImport', 'spaceKeyImportAes', 'spaceKeyImportHmac', 'spaceKeyRandom', 'spaceKeyEncrypt', 'spaceKeyDecrypt',
        'spaceKeyMac', 'spaceKeyReadback', 'spaceKeyMacMatch'];
      // Before submit there is no network I/O. Never label local crypto/SDK failures as network faults.
      if (message === 'crypto') return this.snapshot(action === 'join' ? failureStage : 'crypto');
      return this.snapshot(known.includes(message) ? message : failureStage);
    } finally { this.busy = false; }
  }
}
