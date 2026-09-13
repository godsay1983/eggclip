import { S3RelayConfig } from '../../models/S3RelayConfig';
import { S3Condition, S3Credentials, S3Crypto, S3Error, S3Header, S3Http, S3ListPage,
  S3ListParser, S3Query, S3Response, S3Signer, MAX_S3_BYTES, MAX_S3_KEYS,
  s3Query, s3Status, s3Target, validateS3Etag, validateS3Token, validateS3Key } from './S3Protocol';

// Store/UI integration belongs to S3-03; no clipboard or database access here.
export class S3RelayClient {
  private config: S3RelayConfig;
  private signer: S3Signer;
  private http: S3Http;
  private parser: S3ListParser;
  constructor(config: S3RelayConfig, credentials: S3Credentials, crypto: S3Crypto, http: S3Http, parser: S3ListParser) {
    s3Target(config, null);
    this.config = { schemaVersion: config.schemaVersion, endpoint: config.endpoint, region: config.region,
      bucket: config.bucket, prefix: config.prefix, pathStyle: config.pathStyle };
    this.signer = new S3Signer(crypto, credentials, config.region);
    this.http = http;
    this.parser = parser;
  }
  private date(): string { return new Date().toISOString().replace(/[-:]/g, '').substring(0, 15) + 'Z'; }
  private async request(method: string, key: string | null, query: string, body: Uint8Array, condition: S3Condition): Promise<S3Response> {
    if (body.length > MAX_S3_BYTES) throw new S3Error('tooLarge');
    const extra: S3Header[] = [];
    if (condition.kind !== 'none') {
      validateS3Etag(condition.value);
      extra.push({ name: condition.kind === 'match' ? 'if-match' : 'if-none-match', value: condition.value });
    }
    try {
      const request = await this.signer.sign(this.date(), method, s3Target(this.config, key), query, body, extra);
      const response = await this.http.send(request);
      s3Status(response.status);
      if ((response.status === 304 && !(method === 'GET' && condition.kind === 'notMatch')) ||
        (response.status === 204 && method !== 'PUT' && method !== 'DELETE')) throw new S3Error('invalidResponse');
      if (response.body.length > MAX_S3_BYTES) throw new S3Error('tooLarge');
      if (response.etag !== null) {
        try { validateS3Etag(response.etag); } catch (error) { throw new S3Error('invalidResponse'); }
      }
      return response;
    } catch (error) {
      if (error instanceof S3Error) throw error;
      throw new S3Error('network');
    }
  }
  get(key: string, condition: S3Condition = { kind: 'none', value: '' }): Promise<S3Response> {
    return this.request('GET', key, '', new Uint8Array(0), condition);
  }
  head(key: string): Promise<S3Response> {
    return this.request('HEAD', key, '', new Uint8Array(0), { kind: 'none', value: '' });
  }
  put(key: string, ciphertext: Uint8Array, condition: S3Condition): Promise<S3Response> {
    return this.request('PUT', key, '', ciphertext, condition);
  }
  delete(key: string): Promise<S3Response> {
    return this.request('DELETE', key, '', new Uint8Array(0), { kind: 'none', value: '' });
  }
  deleteMatching(key:string,etag:string):Promise<S3Response>{
    return this.request('DELETE',key,'',new Uint8Array(0),{kind:'match',value:etag});
  }
  async list(token: string | null = null): Promise<S3ListPage> {
    return this.listPrefix(this.config.prefix,token);
  }
  async listPrefix(prefix:string,token:string|null=null):Promise<S3ListPage>{
    if(prefix!==this.config.prefix){if(!prefix.endsWith('/'))throw new S3Error('invalidInput');validateS3Key(prefix.slice(0,-1),this.config.prefix);}
    const query: S3Query[] = [{ name: 'list-type', value: '2' }, { name: 'max-keys', value: MAX_S3_KEYS.toString() },
      { name: 'prefix', value: prefix }];
    if (token !== null) { validateS3Token(token); query.push({ name: 'continuation-token', value: token }); }
    const response = await this.request('GET', null, s3Query(query), new Uint8Array(0), { kind: 'none', value: '' });
    if (response.status !== 200) throw new S3Error('invalidResponse');
    try { return this.parser.parse(response.body, prefix, token); }
    catch (error) {
      if (error instanceof S3Error) throw error;
      throw new S3Error('invalidResponse');
    }
  }
  invitationUrl(key: string, method: string, expires: number): Promise<string> {
    return this.invitationUrlAt(key, method, expires, Math.floor(Date.now() / 1000) * 1000);
  }
  invitationUrlAt(key: string, method: string, expires: number, createdAt: number): Promise<string> {
    if ((method !== 'GET' && method !== 'PUT') || !Number.isInteger(expires) || expires < 1 || expires > 300) throw new S3Error('invalidInput');
    if (!Number.isSafeInteger(createdAt) || createdAt <= 0 || createdAt % 1000 !== 0 || createdAt > 253402300799000) throw new S3Error('invalidInput');
    const date = new Date(createdAt).toISOString().replace(/[-:]/g, '').substring(0, 15) + 'Z';
    return this.signer.presign(date, method, s3Target(this.config, key), expires);
  }
}
