import { describe, expect, it } from '@ohos/hypium';
import { S3NativeCrypto, S3NativeListParser } from '../../../main/ets/services/relay/S3NativeAdapters';
import { S3Signer, ascii, hex } from '../../../main/ets/services/relay/S3Protocol';
import { util } from '@kit.ArkTS';
import { S3CredentialAssetStore } from '../../../main/ets/services/relay/S3CredentialAssetStore';
import { S3BootstrapNativeCrypto } from '../../../main/ets/services/relay/S3BootstrapNativeCrypto';
import { encodeBase64Url } from '../../../main/ets/services/crypto/CryptoVectorService';
import { abilityDelegatorRegistry } from '@kit.TestKit';
import { S3BootstrapRdbRepository } from '../../../main/ets/data/repositories/S3BootstrapRdbRepository';
import { Database } from '../../../main/ets/data/db/Database';
import { S3BootstrapLedger } from '../../../main/ets/services/relay/S3BootstrapLedger';
import { S3BootstrapProtocol } from '../../../main/ets/services/relay/S3BootstrapProtocol';
import { S3EnrollmentNativeFactory } from '../../../main/ets/services/relay/S3EnrollmentNativeFactory';
import { S3SpaceKeyHuksVault } from '../../../main/ets/services/relay/S3SpaceKeyHuksVault';
import { S3ObjectNativeCrypto } from '../../../main/ets/services/relay/S3ObjectNativeCrypto';
import { S3ObjectProtocol, ObjectContext, parseObject, eventText } from '../../../main/ets/services/relay/S3ObjectProtocol';
import { S3_OBJECT_EVENT, S3_OBJECT_INDEX, S3_OBJECT_ACK, S3_OBJECT_IDENTITY } from './S3ObjectVector';
import { S3JournalRdbRepository } from '../../../main/ets/data/repositories/S3JournalRdbRepository';
import { Journal, loadJournal, updateJournal } from '../../../main/ets/services/sync/S3Journal';
import { TransferScope, transferNamespace } from '../../../main/ets/services/relay/S3TransferContext';

// Requires a Harmony device runtime. Local Test SDK stubs return empty digests.
export default function s3RelayNativeTest() {
  describe('S3RelayNative', () => {
    it('signs_empty_body_header_requests_with_native_crypto', 0, async () => {
      const crypto=new S3NativeCrypto();
      expect(hex(await crypto.sha256(new Uint8Array(0)))).assertEqual('e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855');
      const signer=new S3Signer(crypto,{accessKey:'AKIAIOSFODNN7EXAMPLE',secretKey:'wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY'},'us-east-1');
      const request=await signer.sign('20130524T000000Z','GET',{host:'examplebucket.s3.amazonaws.com',path:'/test.txt'},'',new Uint8Array(0),[]);
      expect(request.headers.some((h)=>h.name==='authorization')).assertTrue();
    });
    it('transfer_namespace_matches_shared_scope_vector_with_native_hash', 0, async () => {
      const scope:TransferScope={config:{schemaVersion:1,endpoint:'https://s3.example.com',region:'us-east-1',bucket:'clip-test',prefix:'eggclip/',pathStyle:true},
        spaceId:'20000000-0000-4000-8000-000000000001',keyVersion:1,deviceId:'40000000-0000-4000-8000-000000000001',identity:'5_FioQvsVZr-oZXk3OhLaVaNXSywlj60RsBoXisX8vA'};
      expect(await transferNamespace(scope,new S3NativeCrypto())).assertEqual('f80d772f-64c7-8f73-a62a-7ff6458f823c');
    });
    it('relay_journal_rdb_reopens_and_rejects_stale_commit', 0, async () => {
      const context=abilityDelegatorRegistry.getAbilityDelegator().getAppContext();
      const namespace=util.generateRandomUUID(false);const store=new S3JournalRdbRepository(context,namespace);
      try {
        await updateJournal(store,async(s:Journal)=>{s.latest=S3_OBJECT_EVENT;});
        const old=await store.read();
        await updateJournal(store,async(s:Journal)=>{s.publishedSeq=2;});
        let rejected=false;
        try { await store.compareAndSet(old,old ?? ''); } catch (_) { rejected=true; }
        expect(rejected).assertTrue();
        const restored=(await loadJournal(new S3JournalRdbRepository(context,namespace))).state;
        expect(restored.publishedSeq).assertEqual(2);expect(restored.latest).assertEqual(S3_OBJECT_EVENT);
      } finally {
        const db=await Database.getStore(context);await db.executeSql('DELETE FROM app_metadata WHERE key=? OR key LIKE ?',[`s3_journal_v1:${namespace}`,`s3_journal_v1:${namespace}:chunk:%`]);
      }
    });
    it('relay_journal_rdb_full_capacity_uses_small_rows', 0, async () => {
      const context=abilityDelegatorRegistry.getAbilityDelegator().getAppContext();
      const namespace=util.generateRandomUUID(false),store=new S3JournalRdbRepository(context,namespace);
      // Synthetic ASCII payload exercises the adapter's full envelope, not real clipboard content.
      const value='a'.repeat(16777216);
      try {
        await store.compareAndSet(null,value);
        expect(await new S3JournalRdbRepository(context,namespace).read()).assertEqual(value);
        const db=await Database.getStore(context);
        const rows=await db.querySql('SELECT MAX(LENGTH(value)) AS size FROM app_metadata WHERE key LIKE ?',[`s3_journal_v1:${namespace}:chunk:%`]);
        try {expect(rows.goToFirstRow()).assertTrue();expect(rows.getLong(rows.getColumnIndex('size'))).assertEqual(65536);}finally{rows.close();}
      } finally {
        const db=await Database.getStore(context);await db.executeSql('DELETE FROM app_metadata WHERE key=? OR key LIKE ?',[`s3_journal_v1:${namespace}`,`s3_journal_v1:${namespace}:chunk:%`]);
      }
    });
    it('relay_journal_manifest_rejects_changed_setting_without_partial_publication', 0, async () => {
      const context=abilityDelegatorRegistry.getAbilityDelegator().getAppContext();
      const namespace=util.generateRandomUUID(false),key=`synthetic-setting:${namespace}`;
      const db=await Database.getStore(context);
      const store=new S3JournalRdbRepository(context,namespace,async()=>{},[{key,value:'old'}]);
      try {
        await db.insert('app_metadata',{key,value:'changed',updated_at:Date.now()});
        let rejected=false;try{await store.compareAndSet(null,'{}');}catch(_){rejected=true;}
        expect(rejected).assertTrue();expect(await new S3JournalRdbRepository(context,namespace).read()).assertNull();
      } finally {
        await db.executeSql('DELETE FROM app_metadata WHERE key=? OR key=? OR key LIKE ?',[key,`s3_journal_v1:${namespace}`,`s3_journal_v1:${namespace}:chunk:%`]);
      }
    });
    it('s3_object_vectors_decrypt_with_non_exportable_huks_root', 0, async () => {
      const ref = `huks://eggclip/space-key/${util.generateRandomUUID(false)}/v1`;
      const vault = new S3SpaceKeyHuksVault(); const root = new Uint8Array(32); root.fill(7);
      try {
        await vault.write(ref,root);
        const protocol = new S3ObjectProtocol(new S3ObjectNativeCrypto());
        for (const wire of [S3_OBJECT_EVENT,S3_OBJECT_INDEX,S3_OBJECT_ACK]) {
          const h = parseObject(wire).header;
          const context: ObjectContext = { kind:h.kind,spaceId:h.spaceId,keyVersion:h.keyVersion,
            deviceId:h.deviceId,objectId:h.objectId,identity:S3_OBJECT_IDENTITY };
          if (h.kind === 'event') {
            const opened = await protocol.openEvent(wire,context,ref,h.createdAt);
            expect(eventText(opened.data)).assertEqual('EggClip 向量 🙂\nline 2\u0000');
          } else if (h.kind === 'index') {
            expect((await protocol.openIndex(wire,context,ref,h.createdAt)).data.entries[0].seq).assertEqual(2);
          } else {
            expect((await protocol.openAck(wire,context,ref,h.createdAt,0,2)).data.throughSeq).assertEqual(2);
          }
        }
      } finally { root.fill(0); await vault.remove(ref); }
    });
    it('joined_space_huks_readback_and_restart_reject_wrong_or_missing_key', 0, async () => {
      const ref = `huks://eggclip/space-key/${util.generateRandomUUID(false)}/v1`;
      const vault = new S3SpaceKeyHuksVault();
      const key = new Uint8Array(32); key.fill(19);
      try {
        await vault.write(ref, key);
        await vault.verify(ref, key);
        await new S3SpaceKeyHuksVault().verify(ref, null);
        const wrong = new Uint8Array(32); wrong.fill(20);
        let rejected = false;
        try { await vault.verify(ref, wrong); } catch (_) { rejected = true; }
        expect(rejected).assertTrue();
        wrong.fill(0);
      } finally { key.fill(0); await vault.remove(ref); }
      let missing = false;
      try { await vault.verify(ref, null); } catch (_) { missing = true; }
      expect(missing).assertTrue();
    });
    it('enrollment_factory_rejects_invalid_string_before_keys_or_network', 0, async () => {
      let rejected = false;
      try { await S3EnrollmentNativeFactory.join('not-an-invitation', { deviceId: '', publicKey: '', privateKeyRef: '' }); }
      catch (_) { rejected = true; }
      expect(rejected).assertTrue();
    });
    it('bootstrap_rdb_compare_and_set_preserves_the_winner', 0, async () => {
      const context = abilityDelegatorRegistry.getAbilityDelegator().getAppContext();
      const store = new S3BootstrapRdbRepository(context);
      const id = util.generateRandomUUID(false);
      const pending = '{"version":1,"expiresAt":1789265100000,"generation":1,"state":"pending","binding":null,"response":null}';
      try {
        await store.compareAndSet(id, null, pending);
        const gate = new S3BootstrapLedger(store, new S3BootstrapProtocol(new S3BootstrapNativeCrypto()), () => Date.now());
        await gate.cancel(id);
        let rejected: boolean = false;
        try { await store.compareAndSet(id, pending, 'synthetic-approved'); }
        catch (_) { rejected = true; }
        expect(rejected).assertTrue();
        const reopened = new S3BootstrapRdbRepository(context);
        expect(await reopened.read(id)).assertEqual(pending.replace('pending', 'cancelled'));
      } finally {
        const db = await Database.getStore(context);
        await db.executeSql('DELETE FROM app_metadata WHERE key=?', [`s3_bootstrap_owner_v1:${id}`]);
      }
    });
    it('bootstrap_native_x25519_public_key_and_aes_roundtrip', 0, async () => {
      const crypto = new S3BootstrapNativeCrypto();
      // Synthetic scalar from protocol/test-vectors/s3/bootstrap.json, never a real device key.
      const publicKey = await crypto.publicKey('QUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVpbXF1eX2A');
      expect(publicKey).assertEqual('ZLEBsdC-WocEvQePmJUAH8A-jp-VIvGI3RKNmEbUhGY');
      // RFC 7748 shared secret checks actual peer agreement, not only base-point multiplication.
      const secret = await crypto.agree('dwdtCnMYpX08FsFyUbJmRd9ML4frwJkqsXf7pR25LCo', '3p7bfXt9wbTTW2HC7OQ1Nz-DQ8hbeGdNrfx-FG-IK08');
      expect(encodeBase64Url(secret)).assertEqual('Sl2dW6TOLeFyjjv0gDUPJeB-IclH0Z4zdvCbPB4WF0I');
      secret.fill(0);
      const key = new Uint8Array(32); key.fill(7);
      const nonce = '4eLj5OXm5-jp6uvs';
      const cipher = await crypto.encrypt(key, nonce, 'synthetic-aad', 'synthetic-grant');
      expect(await crypto.decrypt(key, nonce, 'synthetic-aad', cipher.body, cipher.tag)).assertEqual('synthetic-grant');
      key.fill(0);
    });
    it('stores_and_removes_a_unique_synthetic_asset_record', 0, async () => {
      const vault = new S3CredentialAssetStore();
      const reference = `eggclip.s3.${util.generateRandomUUID(false)}`;
      try {
        await vault.write(reference, { accessKey: 'syntheticAK', secretKey: 'syntheticSK' });
        const restored = await vault.read(reference);
        expect(restored?.accessKey).assertEqual('syntheticAK');
        expect(restored?.secretKey).assertEqual('syntheticSK');
      } finally { await vault.remove(reference); }
      expect(await vault.read(reference)).assertNull();
    });
    it('signs_official_aws_vector_with_native_crypto', 0, async () => {
      const crypto = new S3NativeCrypto();
      expect(hex(await crypto.sha256(ascii('abc')))).assertEqual('ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad');
      const signer = new S3Signer(crypto, { accessKey: 'AKIAIOSFODNN7EXAMPLE',
        secretKey: 'wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY' }, 'us-east-1');
      const url = await signer.presign('20130524T000000Z', 'GET',
        { host: 'examplebucket.s3.amazonaws.com', path: '/test.txt' }, 86400);
      expect(url.includes('aeeed9bbccd4d02ee5c0109b86d86835f995330da4c265957d157751f604d404')).assertTrue();
    });
    it('parses_real_xml_entities_and_continuation_token', 0, () => {
      const parser = new S3NativeListParser();
      const page = parser.parse(ascii('<ListBucketResult><IsTruncated>true</IsTruncated><Contents><Key>eggclip/a</Key></Contents><NextContinuationToken>a+/=&amp;b</NextContinuationToken></ListBucketResult>'), 'eggclip/', null);
      expect(page.keys[0]).assertEqual('eggclip/a');
      expect(page.nextToken).assertEqual('a+/=&b');
    });
  });
}
