import { S3RelayConfig, validateS3RelayConfig } from '../../models/S3RelayConfig';

export const MAX_S3_BYTES: number = 1024 * 1024;
export const MAX_S3_KEYS: number = 100;
export type S3ErrorCode = 'invalidInput' | 'crypto' | 'network' | 'timeout' | 'tooLarge' |
  'unauthorized' | 'notFound' | 'conflict' | 'throttled' | 'unavailable' | 'redirect' | 'invalidResponse';
export class S3Error extends Error {
  readonly code: S3ErrorCode;
  constructor(code: S3ErrorCode) { super(code); this.code = code; }
}
export interface S3Credentials { accessKey: string; secretKey: string; }
export interface S3Crypto {
  sha256(bytes: Uint8Array): Promise<Uint8Array>;
  hmac(key: Uint8Array, bytes: Uint8Array): Promise<Uint8Array>;
}
export interface S3Header { name: string; value: string; }
export interface S3Target { host: string; path: string; }
export interface S3Condition { kind: 'none' | 'match' | 'notMatch'; value: string; }
export interface S3Request { url: string; method: string; headers: S3Header[]; body: Uint8Array; }
export interface S3Response { status: number; etag: string | null; body: Uint8Array; }
export interface S3Http { send(request: S3Request): Promise<S3Response>; }
export interface S3ListPage { keys: string[]; nextToken: string | null; }
export interface S3ListParser { parse(bytes: Uint8Array, prefix: string, previous: string | null): S3ListPage; }
export interface S3Query { name: string; value: string; }

// Signing strings are ASCII: object keys are a deliberately narrow safe subset.
export function ascii(value: string): Uint8Array {
  const out = new Uint8Array(value.length);
  for (let i = 0; i < value.length; i++) {
    if (value.charCodeAt(i) > 127) throw new S3Error('invalidInput');
    out[i] = value.charCodeAt(i);
  }
  return out;
}
export function hex(bytes: Uint8Array): string {
  let out = '';
  for (let i = 0; i < bytes.length; i++) out += bytes[i].toString(16).padStart(2, '0');
  return out;
}
export function s3Query(pairs: S3Query[]): string {
  const encoded: string[] = [];
  for (const pair of pairs) {
    encoded.push(`${encodeURIComponent(pair.name).replace(/[!'()*]/g, (c: string) => '%' + c.charCodeAt(0).toString(16).toUpperCase())}=${encodeURIComponent(pair.value).replace(/[!'()*]/g, (c: string) => '%' + c.charCodeAt(0).toString(16).toUpperCase())}`);
  }
  return encoded.sort().join('&');
}
export function validateS3Key(key: string, prefix: string): void {
  if (!key.startsWith(prefix) || key.length <= prefix.length || key.length > 512) throw new S3Error('invalidInput');
  for (const part of key.split('/')) {
    if (part.length === 0 || part === '.' || part === '..' || /[^A-Za-z0-9_.-]/.test(part)) throw new S3Error('invalidInput');
  }
}
export function validateS3Token(value: string): void {
  if (value.length === 0 || value.length > 2048 || /[^\x20-\x7e]/.test(value)) throw new S3Error('invalidInput');
}
export function validateS3Etag(value: string): void {
  if (value.length === 0 || value.length > 256 || /[^\x21-\x7e]/.test(value)) throw new S3Error('invalidInput');
}
export function s3Target(config: S3RelayConfig, key: string | null): S3Target {
  if (validateS3RelayConfig(config) !== 'ok') throw new S3Error('invalidInput');
  let authority = config.endpoint.substring(8).replace(/\/$/, '').toLowerCase();
  const parts = authority.split(':');
  if (parts.length === 2) authority = parts[0] + (Number(parts[1]) === 443 ? '' : ':' + Number(parts[1]).toString());
  if (!config.pathStyle && (config.bucket.includes('.') || /^[0-9.]+$/.test(authority.split(':')[0]))) throw new S3Error('invalidInput');
  if (key !== null) validateS3Key(key, config.prefix);
  return {
    host: config.pathStyle ? authority : `${config.bucket}.${authority}`,
    path: (config.pathStyle ? `/${config.bucket}/` : '/') + (key === null ? '' : key)
  };
}
export function s3Status(status: number): void {
  if (status === 200 || status === 204 || status === 304) return;
  if (status === 401 || status === 403) throw new S3Error('unauthorized');
  if (status === 404) throw new S3Error('notFound');
  if (status === 409 || status === 412) throw new S3Error('conflict');
  if (status === 408) throw new S3Error('timeout');
  if (status === 429) throw new S3Error('throttled');
  if (status >= 500 && status <= 599) throw new S3Error('unavailable');
  if (status >= 300 && status <= 399) throw new S3Error('redirect');
  throw new S3Error('invalidResponse');
}

export class S3Signer {
  private crypto: S3Crypto;
  private credentials: S3Credentials;
  private region: string;
  constructor(crypto: S3Crypto, credentials: S3Credentials, region: string) {
    if (credentials.accessKey.length === 0 || credentials.accessKey.length > 128 ||
      /[^A-Za-z0-9_-]/.test(credentials.accessKey) || credentials.secretKey.length === 0 ||
      credentials.secretKey.length > 256 || /[^\x21-\x7e]/.test(credentials.secretKey)) throw new S3Error('invalidInput');
    this.crypto = crypto;
    this.credentials = { accessKey: credentials.accessKey, secretKey: credentials.secretKey };
    this.region = region;
  }
  private async signature(date: string, canonical: string): Promise<string> {
    if (date.length !== 16 || !/^[0-9]{8}T[0-9]{6}Z$/.test(date)) throw new S3Error('invalidInput');
    let key = ascii('AWS4' + this.credentials.secretKey);
    try {
      const parts = [date.substring(0, 8), this.region, 's3', 'aws4_request'];
      for (const part of parts) {
        const next = await this.crypto.hmac(key, ascii(part));
        key.fill(0);
        key = next;
      }
      const scope = `${date.substring(0, 8)}/${this.region}/s3/aws4_request`;
      const hash = hex(await this.crypto.sha256(ascii(canonical)));
      return hex(await this.crypto.hmac(key, ascii(`AWS4-HMAC-SHA256\n${date}\n${scope}\n${hash}`)));
    } catch (error) { throw new S3Error('crypto'); }
    finally { key.fill(0); }
  }
  async sign(date: string, method: string, target: S3Target, query: string, body: Uint8Array, extra: S3Header[]): Promise<S3Request> {
    const hash = hex(await this.crypto.sha256(body));
    const headers: S3Header[] = [
      { name: 'host', value: target.host }, { name: 'x-amz-date', value: date },
      { name: 'x-amz-content-sha256', value: hash }
    ];
    for (const header of extra) headers.push(header);
    headers.sort((a: S3Header, b: S3Header) => a.name < b.name ? -1 : a.name > b.name ? 1 : 0);
    const names = headers.map((h: S3Header) => h.name).join(';');
    const lines = headers.map((h: S3Header) => `${h.name}:${h.value.trim().replace(/\s+/g, ' ')}\n`).join('');
    const canonical = `${method}\n${target.path}\n${query}\n${lines}\n${names}\n${hash}`;
    const signature = await this.signature(date, canonical);
    headers.push({ name: 'authorization', value: `AWS4-HMAC-SHA256 Credential=${this.credentials.accessKey}/${date.substring(0, 8)}/${this.region}/s3/aws4_request, SignedHeaders=${names}, Signature=${signature}` });
    return { url: `https://${target.host}${target.path}${query.length > 0 ? '?' + query : ''}`, method, headers, body };
  }
  async presign(date: string, method: string, target: S3Target, expires: number): Promise<string> {
    if (!Number.isInteger(expires) || expires < 1 || expires > 604800) throw new S3Error('invalidInput');
    const query: S3Query[] = [
      { name: 'X-Amz-Algorithm', value: 'AWS4-HMAC-SHA256' },
      { name: 'X-Amz-Credential', value: `${this.credentials.accessKey}/${date.substring(0, 8)}/${this.region}/s3/aws4_request` },
      { name: 'X-Amz-Date', value: date }, { name: 'X-Amz-Expires', value: expires.toString() },
      { name: 'X-Amz-SignedHeaders', value: 'host' }
    ];
    const canonical = `${method}\n${target.path}\n${s3Query(query)}\nhost:${target.host}\n\nhost\nUNSIGNED-PAYLOAD`;
    query.push({ name: 'X-Amz-Signature', value: await this.signature(date, canonical) });
    return `https://${target.host}${target.path}?${s3Query(query)}`;
  }
}
