// Synthetic, public fixtures only. Independent Node implementation of protocol/s3/OBJECTS.md.
import { createHmac, hkdfSync, createPrivateKey, createPublicKey, createCipheriv, sign } from 'node:crypto';
import { writeFileSync } from 'node:fs';
const b64 = b => Buffer.from(b).toString('base64url');
const root = Buffer.alloc(32,7), seed = Buffer.alloc(32,11);
const privateKey = createPrivateKey({ format:'der', type:'pkcs8', key:Buffer.concat([Buffer.from('302e020100300506032b657004220420','hex'),seed]) });
const identity = b64(createPublicKey(privateKey).export({format:'der',type:'spki'}).subarray(-32));
const hmac = (key, message) => createHmac('sha256',key).update(message).digest();
const derive = (h,purpose) => hkdfSync('sha256', hmac(root,`EggClip S3 root v1\n${h.spaceId}\n${h.keyVersion}\n`),
  'EggClip S3 HKDF v1',purpose === 'content' ? 'content' : `cipher/${h.kind}/${h.deviceId}`,32);
const createdAt = 1789257600000;
const common = { relayVersion:1, kind:'event', spaceId:'11111111-1111-4111-8111-111111111111',keyVersion:1,
  deviceId:'22222222-2222-4222-8222-222222222222',objectId:'33333333-3333-4333-8333-333333333333',revision:2,createdAt,expiresAt:createdAt+86400000 };
const text = 'EggClip 向量 🙂\nline 2\u0000';
const event = { contentType:'text/plain',textBase64:b64(Buffer.from(text)),
  contentMac:b64(hmac(derive(common,'content'),Buffer.concat([Buffer.from('EggClip S3 content v1\n'),Buffer.from(text)]))),hlcWall:createdAt,hlcCounter:3 };
const index = { entries:[{ seq:2,eventId:common.objectId,createdAt,expiresAt:common.expiresAt }] };
const ack = { fromSeq:1, throughSeq:2 };
function seal(header,data,n) {
  const aad = ['EggClip S3 object v1','1',header.kind,header.spaceId,header.keyVersion,header.deviceId,header.objectId,header.revision,header.createdAt,header.expiresAt,''].join('\n');
  const nonceBytes = Buffer.alloc(12,n), nonce=b64(nonceBytes);
  const cipher=createCipheriv('aes-256-gcm',derive(header,'cipher'),nonceBytes); cipher.setAAD(Buffer.from(aad));
  const body=b64(Buffer.concat([cipher.update(JSON.stringify(data),'utf8'),cipher.final()])),tag=b64(cipher.getAuthTag());
  const signature=b64(sign(null,Buffer.from(`${aad}${nonce}\n${body}\n${tag}\n`),privateKey));
  return {header,nonce,body,tag,signature};
}
const vector={ root:b64(root),seed:b64(seed),identity,text,eventData:event,indexData:index,ackData:ack,
  event:seal(common,event,1),index:seal({...common,kind:'index',objectId:'0',revision:4},index,2),
  ack:seal({...common,kind:'ack',objectId:'44444444-4444-4444-8444-444444444444',revision:5},ack,3) };
writeFileSync(new URL('../protocol/test-vectors/s3/objects.json',import.meta.url),JSON.stringify(vector,null,2)+'\n');
const native = '// Generated synthetic fixtures; run scripts/generate-s3-object-vectors.mjs.\n' +
  ['event','index','ack'].map(kind=>`export const S3_OBJECT_${kind.toUpperCase()}: string = ${JSON.stringify(JSON.stringify(vector[kind]))};`).join('\n') +
  `\nexport const S3_OBJECT_IDENTITY: string = ${JSON.stringify(identity)};\n`;
writeFileSync(new URL('../harmony/entry/src/ohosTest/ets/test/S3ObjectVector.ets',import.meta.url),native);
