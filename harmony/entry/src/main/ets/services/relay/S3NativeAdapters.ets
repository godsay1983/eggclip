import { http } from '@kit.NetworkKit';
import { cryptoFramework } from '@kit.CryptoArchitectureKit';
import { util, xml } from '@kit.ArkTS';
import { BusinessError } from '@kit.BasicServicesKit';
import { S3Crypto, S3Http, S3Request, S3Response, S3Error, S3ListParser, S3ListPage,
  MAX_S3_BYTES, MAX_S3_KEYS, validateS3Key, validateS3Token } from './S3Protocol';

export class S3NativeCrypto implements S3Crypto {
  async sha256(bytes: Uint8Array): Promise<Uint8Array> {
    try {
      const md = cryptoFramework.createMd('SHA256');
      // Native Md.update rejects empty DataBlob, while SigV4 GET/LIST/HEAD
      // require SHA-256 of an empty body. Finalize the untouched digest instead.
      if (bytes.length > 0) await md.update({ data: bytes });
      const result = (await md.digest()).data;
      if (result.length !== 32) throw new S3Error('crypto');
      return result;
    } catch (error) { throw new S3Error('crypto'); }
  }
  async hmac(key: Uint8Array, bytes: Uint8Array): Promise<Uint8Array> {
    // HMAC (without a digest suffix) accepts the variable-length AWS4 seed;
    // HMAC|SHA256 would restrict imported keys to exactly 32 bytes.
    let symKey: cryptoFramework.SymKey | null = null;
    try {
      symKey = await cryptoFramework.createSymKeyGenerator('HMAC').convertKey({ data: key });
      const mac = cryptoFramework.createMac('SHA256');
      await mac.init(symKey);
      await mac.update({ data: bytes });
      const result = (await mac.doFinal()).data;
      if (result.length !== 32) throw new S3Error('crypto');
      return result;
    } catch (error) { throw new S3Error('crypto'); }
    finally { if (symKey !== null) symKey.clearMem(); }
  }
}

export class S3NativeHttp implements S3Http {
  private objectLimit: number;
  constructor(objectLimit: number = MAX_S3_BYTES) {
    if (!Number.isInteger(objectLimit) || objectLimit < 1 || objectLimit > MAX_S3_BYTES) throw new S3Error('invalidInput');
    this.objectLimit = objectLimit;
  }
  async send(request: S3Request): Promise<S3Response> {
    if (!request.url.startsWith('https://')) throw new S3Error('invalidInput');
    if (request.body.length > this.objectLimit) throw new S3Error('tooLarge');
    const headers: Record<string, string> = {};
    for (const header of request.headers) headers[header.name] = header.value;
    const client = http.createHttp();
    let timer: number = -1;
    let destroyed: boolean = false;
    // Total deadline covers trickle responses, not only the per-read timeout.
    const deadline = new Promise<S3Response>((resolve, reject) => {
      timer = setTimeout(() => {
        reject(new S3Error('timeout'));
        destroyed = true;
        client.destroy();
      }, 15000);
    });
    try {
      const options: http.HttpRequestOptions = {
        method: request.method as http.RequestMethod, header: headers,
        expectDataType: http.HttpDataType.ARRAY_BUFFER, usingCache: false,
        connectTimeout: 5000, readTimeout: 15000, maxLimit: this.objectLimit, maxRedirects: 0
      };
      if (request.method === 'PUT') {
        const bytes = new Uint8Array(request.body.length);
        bytes.set(request.body);
        options.extraData = bytes.buffer;
      }
      const pending = client.request(request.url, options).then((response: http.HttpResponse): S3Response => {
        const result = response.result;
        if (!(result instanceof ArrayBuffer)) throw new S3Error('invalidResponse');
        if (result.byteLength > this.objectLimit) throw new S3Error('tooLarge');
        const values = response.header as Record<string, Object>;
        let etag: string | null = null;
        for (const name of Object.keys(values)) {
          if (name.toLowerCase() === 'etag') {
            const value = values[name];
            if (typeof value !== 'string') throw new S3Error('invalidResponse');
            etag = value;
          }
        }
        return { status: response.responseCode, etag, body: new Uint8Array(result) };
      });
      return await Promise.race([pending, deadline]);
    } catch (error) {
      if (error instanceof S3Error) throw error;
      const code = (error as BusinessError).code;
      if (code === 2300028) throw new S3Error('timeout');
      if (code === 2300047) throw new S3Error('redirect');
      if (code === 2300063) throw new S3Error('tooLarge');
      throw new S3Error('network');
    } finally {
      clearTimeout(timer);
      if (!destroyed) client.destroy();
    }
  }
}

export class S3NativeListParser implements S3ListParser {
  parse(bytes: Uint8Array, prefix: string, previous: string | null): S3ListPage {
    if (bytes.length > MAX_S3_BYTES) throw new S3Error('tooLarge');
    const text = util.TextDecoder.create('utf-8', { fatal: true }).decodeToString(bytes);
    if (text.includes('<!')) throw new S3Error('invalidResponse');
    const buffer = new Uint8Array(bytes.length);
    buffer.set(bytes);
    const stack: string[] = [];
    const keys: string[] = [];
    let currentText = '';
    let truncated = '';
    let nextToken: string | null = null;
    let roots = 0;
    let objectKeys = 0;
    const parser = new xml.XmlPullParser(buffer.buffer as ArrayBuffer, 'UTF-8');
    parser.parseXml({ supportDoctype: false, ignoreNameSpace: true,
      tokenValueCallbackFunction: (event: xml.EventType, info: xml.ParseInfo): boolean => {
        if (event === xml.EventType.START_TAG) {
          const name = info.getName();
          const parent = stack.length > 0 ? stack[stack.length - 1] : '';
          if (parent === 'Key' || parent === 'IsTruncated' || parent === 'NextContinuationToken') throw new S3Error('invalidResponse');
          if (stack.length === 0) {
            if (name !== 'ListBucketResult' || roots !== 0) throw new S3Error('invalidResponse');
            roots++;
          }
          if (stack.length >= 8) throw new S3Error('invalidResponse');
          if (name === 'Contents' && stack.length === 1) objectKeys = 0;
          stack.push(name);
          currentText = '';
        } else if (event === xml.EventType.TEXT || event === xml.EventType.ENTITY_REFERENCE || event === xml.EventType.WHITESPACE) {
          currentText += info.getText();
        } else if (event === xml.EventType.END_TAG) {
          const path = stack.join('/');
          if (path === 'ListBucketResult/Contents/Key') {
            validateS3Key(currentText, prefix);
            if (objectKeys > 0 || keys.includes(currentText)) throw new S3Error('invalidResponse');
            keys.push(currentText);
            objectKeys++;
            if (keys.length > MAX_S3_KEYS) throw new S3Error('tooLarge');
          } else if (path === 'ListBucketResult/Contents' && objectKeys !== 1) throw new S3Error('invalidResponse');
          else if (path === 'ListBucketResult/IsTruncated') {
            if (truncated.length > 0) throw new S3Error('invalidResponse');
            truncated = currentText;
          } else if (path === 'ListBucketResult/NextContinuationToken') {
            if (nextToken !== null) throw new S3Error('invalidResponse');
            nextToken = currentText;
          }
          stack.pop();
          currentText = '';
        }
        return true;
      }
    });
    if (roots !== 1 || stack.length !== 0 || (truncated !== 'true' && truncated !== 'false')) throw new S3Error('invalidResponse');
    if (truncated === 'true') {
      if (nextToken === null || nextToken === previous) throw new S3Error('invalidResponse');
      validateS3Token(nextToken);
    } else if (nextToken !== null) throw new S3Error('invalidResponse');
    return { keys, nextToken };
  }
}
