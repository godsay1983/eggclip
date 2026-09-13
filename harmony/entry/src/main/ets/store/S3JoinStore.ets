import { common } from '@kit.AbilityKit';
import { LocalIdentityRdbRepository } from '../data/repositories/LocalIdentityRdbRepository';
import { LocalDeviceIdentityService } from '../services/crypto/LocalDeviceIdentityService';
import { ClipboardBridgeService } from '../services/clipboard/ClipboardBridgeService';
import { S3EnrollmentNativeFactory } from '../services/relay/S3EnrollmentNativeFactory';
import { S3JoinController, S3JoinSnapshot, emptyS3JoinSnapshot } from '../services/relay/S3JoinController';
import { JoinError } from '../services/relay/S3BootstrapProtocol';
import { parseInvitationString } from '../services/relay/S3BootstrapTransport';

export class S3JoinStore {
  private controller: S3JoinController;
  private clipboard: ClipboardBridgeService = new ClipboardBridgeService();
  constructor(context: common.Context) {
    this.controller = new S3JoinController(async (value: string) => {
      parseInvitationString(value, Date.now());
      const result = await new LocalDeviceIdentityService(new LocalIdentityRdbRepository(context)).ensureLocalIdentity(Date.now(), 'v1');
      if (!result.ok || result.identity === undefined) throw new JoinError('identity');
      const local = result.identity;
      return S3EnrollmentNativeFactory.joinForImport(context, value,
        { deviceId: local.deviceId, publicKey: local.identityPublicKey, privateKeyRef: local.identityPrivateKeyRef });
    });
  }
  // Call only from a successful real PasteButton click; no timer/foreground clipboard reads.
  async pasteInvitation(): Promise<S3JoinSnapshot> {
    try {
      const result = await this.clipboard.readPlainTextAfterPasteButton();
      if (!result.ok || result.text === undefined) throw new JoinError('invalid');
      return this.controller.run('join', result.text);
    } catch (_) { const view = emptyS3JoinSnapshot(); view.error = 'invalid'; return view; }
  }
  run(action: string): Promise<S3JoinSnapshot> { return this.controller.run(action); }
  dispose(): void { this.controller.dispose(); }
}
