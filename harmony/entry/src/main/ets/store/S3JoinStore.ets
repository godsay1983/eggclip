import { common } from '@kit.AbilityKit';
import { PairingScanService } from '../services/pairing/PairingScanService';
import { S3QrCollector } from '../services/relay/S3QrCollector';
import { LocalIdentityRdbRepository } from '../data/repositories/LocalIdentityRdbRepository';
import { LocalDeviceIdentityService, LocalDeviceIdentityError } from '../services/crypto/LocalDeviceIdentityService';
import { ClipboardBridgeService } from '../services/clipboard/ClipboardBridgeService';
import { S3EnrollmentNativeFactory } from '../services/relay/S3EnrollmentNativeFactory';
import { S3JoinController, S3JoinSnapshot, emptyS3JoinSnapshot } from '../services/relay/S3JoinController';
import { JoinError } from '../services/relay/S3BootstrapProtocol';
import { parseInvitationString } from '../services/relay/S3BootstrapTransport';
import { settingsChangeStore } from './SettingsChangeStore';

export class S3JoinStore {
  private disposed:boolean=false;
  private context:common.Context;
  private qr:S3QrCollector=new S3QrCollector();
  scanProgress():string{return this.qr.progress();}
  async scanInvitation():Promise<S3JoinSnapshot>{
    const result=await new PairingScanService().scanPairingInvitation(this.context);
    const view=emptyS3JoinSnapshot();
    if(this.disposed)return view;
    if(!result.ok){view.error='scanFailed';return view;}
    try {
      const text=this.qr.accept(result.invitationText,Date.now());
      if(text===null)return view;
      return await this.controller.run('join',text);
    }catch(_){view.error='invalid';return view;}
  }
  private controller: S3JoinController;
  private clipboard: ClipboardBridgeService = new ClipboardBridgeService();
  private joinedNotified: boolean = false;
  constructor(context: common.Context) {
    this.context=context;
    this.controller = new S3JoinController(async (value: string) => {
      parseInvitationString(value, Date.now());
      const result = await new LocalDeviceIdentityService(new LocalIdentityRdbRepository(context)).ensureLocalIdentity(Date.now(), 'v1');
      if (!result.ok || result.identity === undefined) {
        throw new JoinError(result.error === LocalDeviceIdentityError.STORAGE_FAILED ? 'identityRead' : 'identityKey');
      }
      const local = result.identity;
      return S3EnrollmentNativeFactory.joinForImport(context, value,
        { deviceId: local.deviceId, publicKey: local.identityPublicKey, privateKeyRef: local.identityPrivateKeyRef });
    });
  }
  // Call only from a successful real PasteButton click; no timer/foreground clipboard reads.
  async pasteInvitation(): Promise<S3JoinSnapshot> {
    try {
      const result = await this.clipboard.readPlainTextAfterPasteButton();
      if(this.disposed)return emptyS3JoinSnapshot();
      if (!result.ok || result.text === undefined) throw new JoinError('invalid');
      return this.controller.run('join', result.text);
    } catch (_) { const view = emptyS3JoinSnapshot(); view.error = 'clipboardRead'; return view; }
  }
  async run(action: string): Promise<S3JoinSnapshot> {
    const view = await this.controller.run(action);
    if (view.phase === 'joined' && !this.joinedNotified) {
      this.joinedNotified = true;
      settingsChangeStore.publish();
    }
    if (action === 'cancel') {this.joinedNotified = false;this.qr.reset();}
    return view;
  }
  dispose(): void { this.disposed=true;this.qr.reset();this.controller.dispose(); }
}
