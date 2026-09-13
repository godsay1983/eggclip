import { describe, expect, it } from '@ohos/hypium';
import { ObjectHeader, IndexEntry, IndexData, validateObjectHeader, validateIndex, objectPath, objectUtf8, parseObject } from '../main/ets/services/relay/S3ObjectProtocol';
import { S3ObjectNativeCrypto } from '../main/ets/services/relay/S3ObjectNativeCrypto';

function header(): ObjectHeader {
  return { relayVersion:1, kind:'index', spaceId:'11111111-1111-4111-8111-111111111111',keyVersion:1,
    deviceId:'22222222-2222-4222-8222-222222222222',objectId:'0',revision:1,createdAt:1789257600000,expiresAt:1789344000000 };
}
export default function s3ObjectTest() {
  describe('S3Objects', () => {
    it('isolates_paths_and_rejects_invalid_versions_and_numeric_pages', 0, () => {
      const h=header(); validateObjectHeader(h);
      expect(objectPath(h)).assertEqual('spaces/11111111-1111-4111-8111-111111111111/v1/devices/22222222-2222-4222-8222-222222222222/indexes/0.json');
      h.objectId='00'; let rejected=false;
      try { validateObjectHeader(h); } catch (_) { rejected=true; } expect(rejected).assertTrue();
      h.objectId='0'; h.relayVersion=2; rejected=false;
      try { validateObjectHeader(h); } catch (_) { rejected=true; } expect(rejected).assertTrue();
    });
    it('bounds_index_slots_and_strict_utf8', 0, () => {
      const h=header(); const e: IndexEntry={seq:1,eventId:'33333333-3333-4333-8333-333333333333',createdAt:h.createdAt,expiresAt:h.expiresAt};
      const d: IndexData={entries:[e]}; validateIndex(h,d);
      e.seq=129; let rejected=false;
      try { validateIndex(h,d); } catch (_) { rejected=true; } expect(rejected).assertTrue();
      expect(objectUtf8('中🙂').length).assertEqual(7);
      rejected=false; try { objectUtf8('\ud800'); } catch (_) { rejected=true; } expect(rejected).assertTrue();
      rejected=false; try { parseObject(' '.repeat(524289)); } catch (_) { rejected=true; } expect(rejected).assertTrue();
    });
    it('native_adapter_rejects_invalid_huks_reference_without_export', 0, async () => {
      let rejected=false;
      try { await new S3ObjectNativeCrypto().rootMac('invalid-reference',new Uint8Array(1)); } catch (_) { rejected=true; }
      expect(rejected).assertTrue();
    });
  });
}
