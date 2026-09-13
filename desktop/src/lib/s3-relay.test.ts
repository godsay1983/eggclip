import { afterAll, beforeAll, describe, expect, it, vi } from 'vitest';
import { createHash, createHmac, randomUUID } from 'node:crypto';
import { createServer, request as httpRequest, type Server } from 'node:http';
import { readFileSync } from 'node:fs';
import { resolve, dirname } from 'node:path';
import { SaxesParser } from 'saxes';
import ts from 'typescript';

type Config = { schemaVersion: number; endpoint: string; region: string; bucket: string; prefix: string; pathStyle: boolean };
type Credentials = { accessKey: string; secretKey: string };
type Header = { name: string; value: string };
type Request = { url: string; method: string; headers: Header[]; body: Uint8Array };
type Response = { status: number; etag: string | null; body: Uint8Array };
type Condition = { kind: 'none' | 'match' | 'notMatch'; value: string };
type Page = { keys: string[]; nextToken: string | null };
type Parser = { parse(bytes: Uint8Array, prefix: string, previous: string | null): Page };
type Http = { send(request: Request): Promise<Response> };
type Client = {
  get(key: string, condition?: Condition): Promise<Response>; head(key: string): Promise<Response>;
  put(key: string, body: Uint8Array, condition: Condition): Promise<Response>; delete(key: string): Promise<Response>;
  list(token?: string | null): Promise<Page>; invitationUrl(key: string, method: string, expires: number): Promise<string>;
  listPrefix(prefix:string,token?:string|null):Promise<Page>;
};
type Signer = {
  sign(date: string, method: string, target: { host: string; path: string }, query: string, body: Uint8Array, extra: Header[]): Promise<Request>;
  presign(date: string, method: string, target: { host: string; path: string }, expires: number): Promise<string>;
};
type Options = { method: string; header: Record<string, string>; maxRedirects: number; usingCache: boolean; maxLimit: number; extraData?: ArrayBuffer };

// Execute actual ArkTS code. Only OS SDK primitives are substituted on the host:
// Node crypto, a strict XML parser, and a loopback HTTP server; never a real bucket.
let port = 0;
let destroyCount = 0;
let nextSdkError = 0;
let hang = false;
const optionsSeen: Options[] = [];
const cryptoFramework = {
  createMd: () => {
    const hash = createHash('sha256');
    return { update: async (v: { data: Uint8Array }) => {
      // Match Harmony's native contract; Node accepts empty updates and hid this defect.
      if(v.data.length===0)throw new Error('empty native digest update');
      hash.update(v.data);
    }, digest: async () => ({ data: new Uint8Array(hash.digest()) }) };
  },
  createSymKeyGenerator: () => ({ convertKey: async (v: { data: Uint8Array }) => ({ data: Buffer.from(v.data), clearMem() { this.data.fill(0); } }) }),
  createMac: () => {
    let mac: ReturnType<typeof createHmac>;
    return { init: async (key: { data: Uint8Array }) => { mac = createHmac('sha256', key.data); },
      update: async (v: { data: Uint8Array }) => { mac.update(v.data); }, doFinal: async () => ({ data: new Uint8Array(mac.digest()) }) };
  }
};
const http = {
  HttpDataType: { ARRAY_BUFFER: 2 },
  createHttp: () => {
    let active: ReturnType<typeof httpRequest> | null = null;
    return {
      destroy: () => { destroyCount++; active?.destroy(); },
      request: (url: string, options: Options) => new Promise((resolveResponse, reject) => {
        optionsSeen.push(options);
        if (nextSdkError) { const code = nextSdkError; nextSdkError = 0; reject({ code, message: 'private sdk diagnostic' }); return; }
        if (hang) return;
        const target = new URL(url);
        if (target.hostname !== 's3.example.com' || target.protocol !== 'https:') { reject(new Error('unexpected test host')); return; }
        active = httpRequest({ host: '127.0.0.1', port, path: target.pathname + target.search, method: options.method, headers: options.header }, (res) => {
          const chunks: Buffer[] = [];
          let size = 0;
          if ((res.statusCode ?? 0) >= 300 && (res.statusCode ?? 0) < 400 && res.statusCode !== 304) {
            res.resume(); reject({ code: 2300047 }); return;
          }
          res.on('data', (data: Buffer) => {
            size += data.length;
            if (size > options.maxLimit) { reject({ code: 2300063 }); active?.destroy(); return; }
            chunks.push(data);
          });
          res.on('end', () => {
            const bytes = Uint8Array.from(Buffer.concat(chunks));
            resolveResponse({ responseCode: res.statusCode, header: res.headers, result: bytes.buffer });
          });
        });
        active.on('error', reject);
        if (options.extraData) active.write(Buffer.from(options.extraData));
        active.end();
      })
    };
  }
};
const xml = {
  EventType: { START_TAG: 1, TEXT: 2, END_TAG: 3, ENTITY_REFERENCE: 4, WHITESPACE: 5 },
  XmlPullParser: class {
    constructor(private buffer: ArrayBuffer) {}
    parseXml(options: { tokenValueCallbackFunction: (event: number, info: { getName(): string; getText(): string }) => boolean }) {
      const sax = new SaxesParser({ xmlns: true });
      const emit = (event: number, name: string, text: string) => options.tokenValueCallbackFunction(event, { getName: () => name, getText: () => text });
      sax.on('opentag', (tag) => emit(1, tag.local, ''));
      sax.on('text', (text) => emit(2, '', text));
      sax.on('closetag', (tag) => emit(3, tag.local, ''));
      sax.write(new TextDecoder('utf-8', { fatal: true }).decode(this.buffer)).close();
    }
  }
};
const sdk: Record<string, unknown> = {
  '@kit.NetworkKit': { http }, '@kit.CryptoArchitectureKit': { cryptoFramework },
  '@kit.ArkTS': { xml, util: { TextEncoder: class { encodeInto(value: string) { return new TextEncoder().encode(value); } },
    generateRandomUUID: () => randomUUID(), TextDecoder: { create: () => ({ decodeToString: (v: Uint8Array) => new TextDecoder('utf-8', { fatal: true }).decode(v) }) } } }
};
const cache = new Map<string, unknown>();
function load<T>(file: string): T {
  const path = resolve(file);
  if (cache.has(path)) return cache.get(path) as T;
  const compiled = ts.transpileModule(readFileSync(path, 'utf8'), { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2020 } });
  const exports: Record<string, unknown> = {};
  cache.set(path, exports);
  new Function('exports', 'require', compiled.outputText)(exports, (id: string) => {
    if (id in sdk) return sdk[id];
    if (!id.startsWith('.')) throw new Error('unexpected SDK dependency');
    return load(resolve(dirname(path), id + '.ets'));
  });
  return exports as T;
}
const base = '../harmony/entry/src/main/ets/services/relay/';
const native = load<{ S3NativeCrypto: new () => unknown; S3NativeHttp: new () => Http; S3NativeListParser: new () => Parser }>(base + 'S3NativeAdapters.ets');
const core = load<{ S3Signer: new (crypto: unknown, c: Credentials, region: string) => Signer; s3Query(pairs: Header[]): string; s3Target(c: Config, key: string | null): { host: string; path: string } }>(base + 'S3Protocol.ets');
const { S3RelayClient } = load<{ S3RelayClient: new (c: Config, creds: Credentials, crypto: unknown, http: Http, parser: Parser) => Client }>(base + 'S3RelayClient.ets');
const config: Config = { schemaVersion: 1, endpoint: 'https://s3.example.com', region: 'us-east-1', bucket: 'clip-test', prefix: 'eggclip/', pathStyle: true };
const creds: Credentials = { accessKey: 'synthetic', secretKey: 'synthetic' };
const crypto = new native.S3NativeCrypto();
const parser = new native.S3NativeListParser();
const client = new S3RelayClient(config, creds, crypto, new native.S3NativeHttp(), parser);

type SettingsView = { generation: number; enabled: boolean; config: Config | null; credentialsConfigured: boolean };
type Metadata = { read(): Promise<string | null>; compareAndSet(previous: string | null, next: string): Promise<void> };
type Vault = { read(key: string): Promise<Credentials | null>; write(key: string, pair: Credentials): Promise<void>; remove(key: string): Promise<void> };
type Probe = { run(config: Config, pair: Credentials): Promise<void> };
type SettingsService = {
  load(): Promise<SettingsView>; save(generation: number, config: Config, input: Credentials | null, enabled: boolean): Promise<SettingsView>;
  disable(generation: number): Promise<SettingsView>; test(generation: number): Promise<void>;
};
const { S3SettingsService, S3SettingsError } = load<{
  S3SettingsService: new (metadata: Metadata, vault: Vault, probe: Probe, randomId: () => string) => SettingsService;
  S3SettingsError: new (code: string) => Error;
}>(base + 'S3SettingsService.ets');
const { S3NativeSettingsProbe } = load<{ S3NativeSettingsProbe: new () => Probe }>(base + 'S3SettingsProbe.ets');

function settingsFixture(probe: Probe = { run: async () => {} }) {
  let raw: string | null = null, failRead = false, failWrite = false, failVault = false, failVaultRead = false;
  const values = new Map<string, Credentials>();
  const metadata: Metadata = {
    read: async () => { if (failRead) throw new S3SettingsError('storage'); return raw; },
    compareAndSet: async (previous, next) => {
      if (failWrite) throw new S3SettingsError('storage');
      if (previous !== raw) throw new S3SettingsError('stale');
      raw = next;
    }
  };
  const vault: Vault = {
    read: async (key) => { if (failVaultRead) throw new Error('private SDK error'); return values.get(key) ?? null; },
    write: async (key, value) => { if (failVault) throw new Error('private SDK error'); values.set(key, { ...value }); },
    remove: async (key) => { values.delete(key); },
  };
  const service = () => new S3SettingsService(metadata, vault, probe, randomUUID);
  return { service, values, raw: () => raw, corrupt: (value: string) => { raw = value; },
    failRead: () => { failRead = true; }, failWrite: () => { failWrite = true; },
    failVault: () => { failVault = true; }, failVaultRead: () => { failVaultRead = true; } };
}

describe('actual ArkTS S3 settings service', () => {
  it('restores a saved target after a new service instance without leaking credentials to metadata/UI', async () => {
    const f = settingsFixture();
    expect(await f.service().load()).toMatchObject({ generation: 0, enabled: false, config: null });
    await f.service().save(0, config, creds, true);
    const restored = await f.service().load();
    expect(restored).toEqual({ generation: 1, config, enabled: true, credentialsConfigured: true });
    expect(f.raw()).not.toContain('synthetic'); expect(JSON.stringify(restored)).not.toContain('synthetic');
    restored.config!.bucket = 'external-mutation';
    expect((await f.service().load()).config).toEqual(config);
  });
  it('rolls back a new credential revision if metadata commit fails', async () => {
    const f = settingsFixture(); await f.service().save(0, config, creds, true);
    const old = f.raw(); f.failWrite();
    await expect(f.service().save(1, config, { accessKey: 'new', secretKey: 'new' }, true)).rejects.toMatchObject({ code: 'storage' });
    expect(f.raw()).toBe(old); expect(f.values.size).toBe(1);
  });
  it.each(['write', 'readback'])('does not commit when vault %s fails', async (stage) => {
    const f = settingsFixture(); await f.service().save(0, config, creds, true); const old = f.raw();
    if (stage === 'write') f.failVault(); else f.failVaultRead();
    await expect(f.service().save(1, config, creds, true)).rejects.toMatchObject({ code: 'credentials' });
    expect(f.raw()).toBe(old); expect(f.values.size).toBe(1);
  });
  it('does not replace unreadable or corrupt persisted settings with defaults', async () => {
    const broken = settingsFixture(); broken.failRead();
    await expect(broken.service().save(0, config, creds, true)).rejects.toMatchObject({ code: 'storage' });
    expect(broken.values.size).toBe(0);
    const corrupt = settingsFixture(); corrupt.corrupt('{invalid');
    await expect(corrupt.service().load()).rejects.toMatchObject({ code: 'storage' });
    await expect(corrupt.service().save(0, config, creds, true)).rejects.toMatchObject({ code: 'storage' });
    expect(corrupt.raw()).toBe('{invalid');
  });
  it('requires new keys on target change, rejects stale saves, keeps keys when disabled', async () => {
    const f = settingsFixture(); await f.service().save(0, config, creds, true);
    await expect(f.service().save(1, { ...config, prefix: 'eggclip/new/' }, null, true)).rejects.toMatchObject({ code: 'credentials' });
    await expect(f.service().save(0, config, creds, true)).rejects.toMatchObject({ code: 'stale' });
    expect((await f.service().save(1, config, null, false)).enabled).toBe(false);
    expect(f.values.size).toBe(1);
    const disabled = await f.service().disable(2);
    expect(disabled).toMatchObject({ generation: 3, enabled: false, credentialsConfigured: true });
  });
  it('rejects a late probe result after another service saves a different target', async () => {
    let finish!: () => void, started!: () => void;
    const start = new Promise<void>((resolve) => { started = resolve; });
    const probed: Config[] = [];
    const f = settingsFixture({ run: async (target) => { probed.push(target); started(); await new Promise<void>((resolve) => { finish = resolve; }); } });
    await f.service().save(0, config, creds, true);
    const pending = f.service().test(1); await start;
    await f.service().save(1, { ...config, bucket: 'new-bucket' }, creds, true);
    finish(); await expect(pending).rejects.toMatchObject({ code: 'stale' });
    expect(probed).toEqual([config]); expect((await f.service().load()).config!.bucket).toBe('new-bucket');
  });
  it('CAS prevents two new services from committing competing initial targets', async () => {
    const f = settingsFixture();
    const results = await Promise.allSettled([f.service().save(0, config, creds, true), f.service().save(0, { ...config, bucket: 'other-bucket' }, creds, true)]);
    expect(results.filter((r) => r.status === 'fulfilled')).toHaveLength(1);
    expect(f.values.size).toBe(1); expect((await f.service().load()).generation).toBe(1);
  });
  it('runs the native probe orchestration against isolated HTTP and cleans its random object', async () => {
    const before = new Set(objects.keys());
    await new S3NativeSettingsProbe().run(config, creds);
    expect(new Set(objects.keys())).toEqual(before);
  });
});
const bytes = (s: string) => new TextEncoder().encode(s);
let server: Server;
const objects = new Map<string, { body: Buffer; etag: string }>();
let version = 0;
let calls = 0;

// Independent verifier over the request actually received at the socket.
function verify(method: string, url: string, headers: Record<string, string | string[] | undefined>, body: Buffer): boolean {
  const auth = String(headers.authorization);
  const parts = /Credential=([^, ]+),\s*SignedHeaders=([^, ]+),\s*Signature=([a-f0-9]+)/.exec(auth);
  if (!parts) return false;
  const [access, day, region, service, end] = parts[1].split('/');
  if (access !== creds.accessKey || region !== 'us-east-1' || service !== 's3' || end !== 'aws4_request') return false;
  const u = new URL(url, 'https://s3.example.com');
  const names = parts[2].split(';');
  const lines = names.map((n) => `${n}:${String(headers[n]).trim().replace(/\s+/g, ' ')}\n`).join('');
  const payloadHash = createHash('sha256').update(body).digest('hex');
  if (payloadHash !== headers['x-amz-content-sha256']) return false;
  const canonical = [method, u.pathname, u.search.substring(1), lines, parts[2], payloadHash].join('\n');
  let key = Buffer.from('AWS4' + creds.secretKey);
  for (const v of [day, region, service, end]) key = createHmac('sha256', key).update(v).digest();
  const sig = createHmac('sha256', key).update(`AWS4-HMAC-SHA256\n${headers['x-amz-date']}\n${day}/${region}/${service}/${end}\n${createHash('sha256').update(canonical).digest('hex')}`).digest('hex');
  return parts[3] === sig;
}
beforeAll(async () => {
  server = createServer(async (req, res) => {
    calls++;
    const chunks: Buffer[] = [];
    for await (const chunk of req) chunks.push(Buffer.from(chunk));
    const body = Buffer.concat(chunks);
    const url = new URL(req.url!, 'https://s3.example.com');
    if (!verify(req.method!, req.url!, req.headers, body)) { res.writeHead(403).end('private'); return; }
    const key = url.pathname.substring('/clip-test/'.length);
    if (key.startsWith('eggclip/status-')) { res.writeHead(Number(key.split('-')[1])).end('private'); return; }
    if (key === 'eggclip/large') { res.end(Buffer.alloc(1048577)); return; }
    if (url.searchParams.has('list-type')) {
      const token = url.searchParams.get('continuation-token');
      res.end(token ? '<ListBucketResult><IsTruncated>false</IsTruncated></ListBucketResult>' : '<ListBucketResult><IsTruncated>true</IsTruncated><Contents><Key>eggclip/a</Key></Contents><NextContinuationToken>a+/=&amp;b</NextContinuationToken></ListBucketResult>'); return;
    }
    const item = objects.get(key);
    if (req.method === 'PUT') {
      if ((req.headers['if-none-match'] === '*' && item) || (req.headers['if-match'] && req.headers['if-match'] !== item?.etag)) { res.writeHead(412).end(); return; }
      const etag = `"v${++version}"`;
      objects.set(key, { body, etag }); res.writeHead(200, { etag }).end(); return;
    }
    if (req.method === 'DELETE') { objects.delete(key); res.writeHead(204).end(); return; }
    if (!item) { res.writeHead(404).end(); return; }
    if (req.headers['if-none-match'] === item.etag) { res.writeHead(304).end(); return; }
    res.writeHead(200, { etag: item.etag }).end(req.method === 'HEAD' ? undefined : item.body);
  });
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
  const addr = server.address();
  if (!addr || typeof addr === 'string') throw new Error('fixture bind failed');
  port = addr.port;
});
afterAll(async () => { server.closeAllConnections(); await new Promise<void>((resolve) => server.close(() => resolve())); });

describe('S3 dual-language fixtures', () => {
  it('rejects manual index scans outside the configured prefix before network access',async()=>{
    const before=optionsSeen.length;
    for(const prefix of ['other/','eggclip/../other/','eggclip/events']){
      await expect(client.listPrefix(prefix)).rejects.toMatchObject({code:'invalidInput'});
    }
    expect(optionsSeen.length).toBe(before);
  });
  const v = JSON.parse(readFileSync('../protocol/test-vectors/s3/signing.json', 'utf8')) as {
    accessKey: string; secretKey: string; region: string; date: string; host: string;
    cases: Array<{ method: string; path: string; query: string; body: string; headers: Record<string, string>; signature: string }>;
    presign: { method: string; path: string; expires: number; signature: string };
  };
  for (const sample of v.cases) it(`official AWS ${sample.method} signature`, async () => {
    const signer = new core.S3Signer(crypto, v, v.region);
    const req = await signer.sign(v.date, sample.method, { host: v.host, path: sample.path }, sample.query,
      bytes(sample.body), Object.entries(sample.headers).map(([name, value]) => ({ name, value })));
    expect(req.headers.find((h) => h.name === 'authorization')?.value).toContain(sample.signature);
  });
  it('official AWS pre-signed GET signature', async () => {
    const signer = new core.S3Signer(crypto, v, v.region);
    expect(await signer.presign(v.date, 'GET', { host: v.host, path: v.presign.path }, v.presign.expires)).toContain(v.presign.signature);
  });
  const vectors = JSON.parse(readFileSync('../protocol/test-vectors/s3/listing.json', 'utf8')) as Array<{ name: string; xml: string; previous: string | null; keys?: string[]; token?: string; ok: boolean }>;
  for (const v of vectors) it(`LIST ${v.name}`, () => {
    const parse = () => parser.parse(bytes(v.xml), 'eggclip/', v.previous);
    if (v.ok) expect(parse()).toEqual({ keys: v.keys, nextToken: v.token });
    else expect(parse).toThrow();
  });
  it('GET HEAD PUT DELETE, conditional conflict and two-page LIST over isolated socket', async () => {
    const first = await client.put('eggclip/a', bytes('synthetic ciphertext'), { kind: 'notMatch', value: '*' });
    expect(first.etag).toMatch(/^"v\d+"$/);
    expect((await client.get('eggclip/a')).body).toEqual(bytes('synthetic ciphertext'));
    expect((await client.head('eggclip/a')).etag).toBe(first.etag);
    await expect(client.put('eggclip/a', bytes('bad'), { kind: 'match', value: '"old"' })).rejects.toMatchObject({ code: 'conflict' });
    expect((await client.get('eggclip/a', { kind: 'notMatch', value: first.etag! })).status).toBe(304);
    await client.put('eggclip/a', bytes('updated'), { kind: 'match', value: first.etag! });
    const page = await client.list();
    expect(page).toEqual({ keys: ['eggclip/a'], nextToken: 'a+/=&b' });
    expect((await client.list(page.nextToken)).keys).toEqual([]);
    expect((await client.delete('eggclip/a')).status).toBe(204);
    await expect(client.get('eggclip/a')).rejects.toMatchObject({ code: 'notFound' });
    expect(optionsSeen.every((o) => o.maxRedirects === 0 && o.usingCache === false && o.maxLimit === 1048576)).toBe(true);
  });
  for (const [status, code] of [[403, 'unauthorized'], [409, 'conflict'], [429, 'throttled'], [503, 'unavailable'], [301, 'redirect'], [418, 'invalidResponse']] as const) {
    it(`safe status ${status} with no retry`, async () => {
      const before = calls;
      await expect(client.get(`eggclip/status-${status}`)).rejects.toMatchObject({ code, message: code });
      expect(calls).toBe(before + 1);
    });
  }
  it('rejects upload/download overflow and unsafe keys before network', async () => {
    const before = calls;
    for (const key of ['todo/a', 'eggclip/../a', 'eggclip/a%2F', 'eggclip//a']) await expect(client.get(key)).rejects.toMatchObject({ code: 'invalidInput' });
    await expect(client.put('eggclip/a', new Uint8Array(1048577), { kind: 'none', value: '' })).rejects.toMatchObject({ code: 'tooLarge' });
    expect(calls).toBe(before);
    await expect(client.get('eggclip/large')).rejects.toMatchObject({ code: 'tooLarge' });
  });
  it('maps SDK timeout/redirect/size without leaking diagnostic and destroys requests', async () => {
    for (const [sdkCode, code] of [[2300028, 'timeout'], [2300047, 'redirect'], [2300063, 'tooLarge'], [2300006, 'network']] as const) {
      const before = destroyCount;
      nextSdkError = sdkCode;
      await expect(client.get('eggclip/a')).rejects.toMatchObject({ code, message: code });
      expect(destroyCount).toBe(before + 1);
    }
  });
  it('enforces total deadline even if SDK never resolves', async () => {
    vi.useFakeTimers(); hang = true;
    const before = destroyCount;
    try {
      const pending = client.get('eggclip/a');
      const assertion = expect(pending).rejects.toMatchObject({ code: 'timeout' });
      await vi.advanceTimersByTimeAsync(15001);
      await assertion;
      expect(destroyCount).toBe(before + 1);
    } finally { hang = false; vi.useRealTimers(); }
  });
  it('canonical Host/default port, five minute caps and token escaping', async () => {
    expect(core.s3Target({ ...config, endpoint: 'https://S3.EXAMPLE.COM:443/' }, 'eggclip/a')).toEqual({ host: 's3.example.com', path: '/clip-test/eggclip/a' });
    expect(() => core.s3Target({ ...config, endpoint: 'https://127.0.0.1/', pathStyle: false }, 'eggclip/a')).toThrow();
    expect(() => client.invitationUrl('eggclip/a', 'GET', 301)).toThrow();
    expect(() => client.invitationUrl('eggclip/a', 'DELETE', 300)).toThrow();
    expect(await client.invitationUrl('eggclip/a', 'PUT', 300)).toContain('X-Amz-Expires=300');
    expect(core.s3Query([{ name: 'continuation-token', value: 'a+/= &!' }])).toBe('continuation-token=a%2B%2F%3D%20%26%21');
  });
});
