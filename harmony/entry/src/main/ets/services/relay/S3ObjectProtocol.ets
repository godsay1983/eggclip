import { decodeBase64Url, encodeBase64Url } from '../crypto/CryptoVectorService';
import { JoinCrypto, JoinError, joinBytes, joinFixed } from './S3BootstrapProtocol';

export const S3_OBJECT_MAX_TEXT: number = 262144;
export const S3_OBJECT_MAX_WIRE: number = 524288;
export const S3_OBJECT_TTL: number = 86400000;
const MAX_INT: number = 9007199254740991;
const MAX_TIME: number = 253402300799000;
export interface ObjectHeader {
  relayVersion: number; kind: string; spaceId: string; keyVersion: number; deviceId: string;
  objectId: string; revision: number; createdAt: number; expiresAt: number;
}
export interface SealedObject { header: ObjectHeader; nonce: string; body: string; tag: string; signature: string; }
export interface EventData { contentType: string; textBase64: string; contentMac: string; hlcWall: number; hlcCounter: number; }
export interface IndexEntry { seq: number; eventId: string; createdAt: number; expiresAt: number; }
export interface IndexData { entries: IndexEntry[]; }
export interface AckData { fromSeq: number; throughSeq: number; }
export interface ObjectContext { kind: string; spaceId: string; keyVersion: number; deviceId: string; objectId: string; identity: string; }
export interface ObjectCheckpoint { path: string; revision: number; signature: string; }
export interface OpenedEvent { object: SealedObject; data: EventData; }
export interface OpenedIndex { object: SealedObject; data: IndexData; }
export interface OpenedAck { object: SealedObject; data: AckData; }
interface OpenedObject { object: SealedObject; clear: string; }
export interface ObjectCrypto extends JoinCrypto {
  rootMac(reference: string, message: Uint8Array): Promise<Uint8Array>;
  randomNonce(): Promise<string>;
}
function fail(code: string = 'invalid'): never { throw new JoinError(code); }
function keys(v: Object, expected: string[]): void {
  if (v === null || typeof v !== 'object' || Object.keys(v).length !== expected.length ||
    Object.keys(v).some((key: string) => !expected.includes(key))) fail();
}
function uuid(v: string): void { if (typeof v !== 'string' || !/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(v)) fail(); }
function number(v: number, min: number, max: number): void { if (!Number.isSafeInteger(v) || v < min || v > max) fail(); }
function lifetime(created: number, expires: number): void {
  number(created, 1, MAX_TIME - S3_OBJECT_TTL); if (expires !== created + S3_OBJECT_TTL) fail();
}
// Strict UTF-8, including rejection of unpaired UTF-16 surrogates; no OS API needed in wire validators.
export function objectUtf8(value: string): Uint8Array {
  if (typeof value !== 'string' || value.length > S3_OBJECT_MAX_WIRE) fail('tooLarge');
  let encoded: string; try { encoded = encodeURIComponent(value); } catch (_) { return fail(); }
  const result: number[] = [];
  for (let i = 0; i < encoded.length; i++) {
    if (encoded[i] === '%') { result.push(parseInt(encoded.substring(i + 1, i + 3), 16)); i += 2; }
    else result.push(encoded.charCodeAt(i));
  }
  return new Uint8Array(result);
}
function base64(value: string, max: number): Uint8Array {
  if (typeof value !== 'string' || value.length > Math.ceil(max * 4 / 3)) fail('tooLarge');
  const b = decodeBase64Url(value);
  if (b === null || b.length === 0 || b.length > max || encodeBase64Url(b) !== value) fail('invalid');
  return b;
}
export function eventText(data: EventData): string {
  const b = base64(data.textBase64, S3_OBJECT_MAX_TEXT);
  try { return decodeURIComponent(Array.from(b).map((v: number) => '%' + v.toString(16).padStart(2, '0')).join('')); }
  catch (_) { return fail(); } finally { b.fill(0); }
}
export function validateObjectHeader(h: ObjectHeader): void {
  keys(h, ['relayVersion', 'kind', 'spaceId', 'keyVersion', 'deviceId', 'objectId', 'revision', 'createdAt', 'expiresAt']);
  if (h.relayVersion !== 1) fail('version');
  uuid(h.spaceId); uuid(h.deviceId); number(h.keyVersion, 1, 4294967295); number(h.revision, 1, MAX_INT); lifetime(h.createdAt, h.expiresAt);
  if (h.kind === 'event' || h.kind === 'ack') uuid(h.objectId);
  else if (h.kind === 'index') {
    if (typeof h.objectId !== 'string' || !/^(0|[1-9][0-9]{0,13})$/.test(h.objectId)) fail();
    number(Number(h.objectId), 0, Math.floor((MAX_INT - 1) / 128));
  } else fail('kind');
  if (h.kind === 'ack' && h.objectId === h.deviceId) fail();
}
function canonicalHeader(h: ObjectHeader): ObjectHeader {
  validateObjectHeader(h);
  return { relayVersion: h.relayVersion, kind: h.kind, spaceId: h.spaceId, keyVersion: h.keyVersion,
    deviceId: h.deviceId, objectId: h.objectId, revision: h.revision, createdAt: h.createdAt, expiresAt: h.expiresAt };
}
export function objectPath(h: ObjectHeader): string {
  validateObjectHeader(h);
  const leaf = h.kind === 'event' ? `events/${h.revision}-${h.objectId}.json` :
    h.kind === 'index' ? `indexes/${h.objectId}.json` : `acks/${h.objectId}.json`;
  return `spaces/${h.spaceId}/v${h.keyVersion}/devices/${h.deviceId}/${leaf}`;
}
function aad(h: ObjectHeader): string {
  validateObjectHeader(h);
  return ['EggClip S3 object v1', '1', h.kind, h.spaceId, h.keyVersion.toString(), h.deviceId,
    h.objectId, h.revision.toString(), h.createdAt.toString(), h.expiresAt.toString(), ''].join('\n');
}
function signed(v: SealedObject): string { return `${aad(v.header)}${v.nonce}\n${v.body}\n${v.tag}\n`; }
export function parseObject(wire: string): SealedObject {
  if (typeof wire !== 'string' || wire.length > S3_OBJECT_MAX_WIRE) fail('tooLarge');
  let v: SealedObject; try { v = JSON.parse(wire) as SealedObject; } catch (_) { return fail(); }
  keys(v, ['header', 'nonce', 'body', 'tag', 'signature']);
  const canonical: SealedObject = { header: canonicalHeader(v.header), nonce: v.nonce, body: v.body, tag: v.tag, signature: v.signature };
  if (JSON.stringify(canonical) !== wire) fail();
  joinFixed(v.nonce, 12); joinFixed(v.tag, 16); joinFixed(v.signature, 64); base64(v.body, 360000);
  return canonical;
}
export function validateIndex(h: ObjectHeader, d: IndexData): void {
  validateObjectHeader(h); keys(d, ['entries']);
  if (h.kind !== 'index' || !Array.isArray(d.entries) || d.entries.length > 128) fail('tooLarge');
  let last = 0; const ids: Set<string> = new Set();
  for (const e of d.entries) {
    keys(e, ['seq', 'eventId', 'createdAt', 'expiresAt']);
    number(e.seq, 1, MAX_INT); uuid(e.eventId); lifetime(e.createdAt, e.expiresAt);
    if (Math.floor((e.seq - 1) / 128) !== Number(h.objectId) || e.seq <= last || ids.has(e.eventId) || e.createdAt > h.createdAt) fail();
    ids.add(e.eventId); last = e.seq;
  }
}
function canonicalIndex(d: IndexData): IndexData {
  return { entries: d.entries.map((e: IndexEntry): IndexEntry => { return { seq: e.seq, eventId: e.eventId, createdAt: e.createdAt, expiresAt: e.expiresAt }; }) };
}
export function nextCheckpoint(v: SealedObject, old: ObjectCheckpoint | null): ObjectCheckpoint {
  const path = objectPath(v.header);
  if (old !== null) {
    if (old.path !== path || v.header.revision < old.revision) fail('rollback');
    if (v.header.revision === old.revision && v.signature !== old.signature) fail('equivocation');
  }
  return { path, revision: v.header.revision, signature: v.signature };
}
export class S3ObjectProtocol {
  async verifyCleanup(wire:string,identity:string):Promise<SealedObject>{
    const value=parseObject(wire);joinFixed(identity,32);
    if(!await this.crypto.verify(identity,signed(value),value.signature))throw new JoinError('signature');
    return value;
  }
  private crypto: ObjectCrypto;
  constructor(crypto: ObjectCrypto) { this.crypto = crypto; }
  private async derive(ref: string, h: ObjectHeader, purpose: string): Promise<Uint8Array> {
    const seed = await this.crypto.rootMac(ref, joinBytes(`EggClip S3 root v1\n${h.spaceId}\n${h.keyVersion}\n`));
    let prk: Uint8Array = new Uint8Array(0);
    try {
      if (seed.length !== 32) fail('crypto');
      prk = await this.crypto.hmac(joinBytes('EggClip S3 HKDF v1'), seed);
      const info = purpose === 'content' ? 'content' : `cipher/${h.kind}/${h.deviceId}`;
      const key = await this.crypto.hmac(prk, joinBytes(info + '\x01'));
      if (key.length !== 32) fail('crypto'); return key;
    } finally { seed.fill(0); prk.fill(0); }
  }
  private async contentMac(ref: string, h: ObjectHeader, bytes: Uint8Array): Promise<string> {
    const key = await this.derive(ref, h, 'content'); const prefix = joinBytes('EggClip S3 content v1\n');
    const input = new Uint8Array(prefix.length + bytes.length); input.set(prefix); input.set(bytes, prefix.length);
    try { return encodeBase64Url(await this.crypto.hmac(key, input)); } finally { key.fill(0); input.fill(0); }
  }
  async eventData(h: ObjectHeader, text: string, counter: number, ref: string): Promise<EventData> {
    validateObjectHeader(h); number(counter, 0, 4294967295);
    const bytes = objectUtf8(text);
    try {
      if (h.kind !== 'event' || bytes.length === 0 || bytes.length > S3_OBJECT_MAX_TEXT) fail('tooLarge');
      return { contentType: 'text/plain', textBase64: encodeBase64Url(bytes), contentMac: await this.contentMac(ref,h,bytes), hlcWall: h.createdAt, hlcCounter: counter };
    } finally { bytes.fill(0); }
  }
  private async seal(h: ObjectHeader, clear: string, ref: string, identity: string): Promise<SealedObject> {
    const header = canonicalHeader(h); const key = await this.derive(ref,header,'cipher');
    try {
      const nonce = await this.crypto.randomNonce(); joinFixed(nonce,12);
      const cipher = await this.crypto.encrypt(key,nonce,aad(header),clear);
      const value: SealedObject = { header, nonce, body: cipher.body, tag: cipher.tag, signature: '' };
      value.signature = await this.crypto.sign(identity,signed(value)); return parseObject(JSON.stringify(value));
    } finally { key.fill(0); }
  }
  private async open(wire: string, c: ObjectContext, ref: string, now: number): Promise<OpenedObject> {
    const v = parseObject(wire); const h = v.header;
    if (h.kind !== c.kind || h.spaceId !== c.spaceId || h.keyVersion !== c.keyVersion || h.deviceId !== c.deviceId || h.objectId !== c.objectId) fail('target');
    number(now,1,MAX_TIME); if (now >= h.expiresAt) fail('expired'); if (h.createdAt > now + 300000) fail('future');
    joinFixed(c.identity,32);
    if (!(await this.crypto.verify(c.identity,signed(v),v.signature))) fail('signature');
    const key = await this.derive(ref,h,'cipher');
    try { return { object: v, clear: await this.crypto.decrypt(key,v.nonce,aad(h),v.body,v.tag) }; }
    catch (_) { return fail('crypto'); } finally { key.fill(0); }
  }
  async sealEvent(h: ObjectHeader, text: string, counter: number, ref: string, identity: string): Promise<SealedObject> {
    return this.seal(h,JSON.stringify(await this.eventData(h,text,counter,ref)),ref,identity);
  }
  async openEvent(wire: string, c: ObjectContext, ref: string, now: number): Promise<OpenedEvent> {
    if (c.kind !== 'event') fail('kind'); const opened = await this.open(wire,c,ref,now);
    let d: EventData; try { d = JSON.parse(opened.clear) as EventData; } catch (_) { return fail(); }
    keys(d,['contentType','textBase64','contentMac','hlcWall','hlcCounter']);
    const expected = await this.eventData(opened.object.header,eventText(d),d.hlcCounter,ref);
    const a = joinFixed(d.contentMac,32), b = joinFixed(expected.contentMac,32); let diff = 0;
    for (let i = 0; i < 32; i++) diff |= a[i] ^ b[i]; if (diff !== 0) fail('crypto');
    if (JSON.stringify(expected) !== opened.clear) fail(); return { object: opened.object, data: d };
  }
  async sealIndex(h: ObjectHeader, d: IndexData, ref: string, identity: string): Promise<SealedObject> {
    validateIndex(h,d); return this.seal(h,JSON.stringify(canonicalIndex(d)),ref,identity);
  }
  async openIndex(wire: string, c: ObjectContext, ref: string, now: number): Promise<OpenedIndex> {
    if (c.kind !== 'index') fail('kind'); const opened = await this.open(wire,c,ref,now);
    let d: IndexData; try { d = JSON.parse(opened.clear) as IndexData; } catch (_) { return fail(); }
    validateIndex(opened.object.header,d); if (JSON.stringify(canonicalIndex(d)) !== opened.clear) fail();
    return { object: opened.object, data: d };
  }
  async sealAck(h: ObjectHeader, d: AckData, ref: string, identity: string): Promise<SealedObject> {
    if (h.kind !== 'ack') fail('kind'); keys(d,['fromSeq','throughSeq']); number(d.fromSeq,1,MAX_INT); number(d.throughSeq,d.fromSeq,MAX_INT);
    const data: AckData = { fromSeq: d.fromSeq, throughSeq: d.throughSeq }; return this.seal(h,JSON.stringify(data),ref,identity);
  }
  async openAck(wire: string, c: ObjectContext, ref: string, now: number, previous: number, published: number): Promise<OpenedAck> {
    if (c.kind !== 'ack') fail('kind'); const opened = await this.open(wire,c,ref,now);
    let d: AckData; try { d = JSON.parse(opened.clear) as AckData; } catch (_) { return fail(); }
    keys(d,['fromSeq','throughSeq']); number(previous,0,MAX_INT); number(published,0,MAX_INT); number(d.fromSeq,1,MAX_INT); number(d.throughSeq,d.fromSeq,MAX_INT);
    if (previous > published || d.throughSeq < previous || d.throughSeq > published) fail('rollback');
    const data: AckData = { fromSeq: d.fromSeq, throughSeq: d.throughSeq }; if (JSON.stringify(data) !== opened.clear) fail();
    return { object: opened.object, data };
  }
}
