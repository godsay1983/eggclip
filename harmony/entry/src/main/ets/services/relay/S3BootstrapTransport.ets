import { encodeBase64Url, decodeBase64Url } from '../crypto/CryptoVectorService';
import { JoinInvitation, JoinRequest, JoinResponse, JoinError, S3BootstrapProtocol, joinBytes,
  validateJoinInvitation, parseJoinInvitation } from './S3BootstrapProtocol';
import { S3Http, S3Error, S3Request, s3Status } from './S3Protocol';

const PREFIX: string = 'eggclip-s3://join/';
export function invitationString(i: JoinInvitation, now: number): string {
  validateJoinInvitation(i, now);
  const wire = JSON.stringify(i);
  if (wire.length > 8192) throw new JoinError('tooLarge');
  return PREFIX + encodeBase64Url(joinBytes(wire));
}
export function parseInvitationString(value: string, now: number): JoinInvitation {
  if (value.length > PREFIX.length + Math.ceil(8192 * 4 / 3)) throw new JoinError('tooLarge');
  if (!value.startsWith(PREFIX)) throw new JoinError('invalid');
  const encoded = value.substring(PREFIX.length); const bytes = decodeBase64Url(encoded);
  if (bytes === null || bytes.length > 8192 || encodeBase64Url(bytes) !== encoded) throw new JoinError('invalid');
  let wire = '';
  for (const byte of bytes) { if (byte > 127) throw new JoinError('invalid'); wire += String.fromCharCode(byte); }
  return parseJoinInvitation(wire, now);
}
export class S3BootstrapTransport {
  private http: S3Http;
  private protocol: S3BootstrapProtocol;
  private clock: () => number;
  // Native assembly must supply S3NativeHttp(8192), which limits bytes while downloading.
  constructor(http: S3Http, protocol: S3BootstrapProtocol, clock: () => number) {
    this.http = http; this.protocol = protocol; this.clock = clock;
  }
  private async send(url: string, body: Uint8Array | null): Promise<Uint8Array | null> {
    const isPut = body !== null;
    if (body !== null && body.length > 8192) throw new JoinError('tooLarge');
    const request: S3Request = { url, method: isPut ? 'PUT' : 'GET',
      headers: isPut ? [{ name: 'if-none-match', value: '*' }] : [], body: body ?? new Uint8Array(0) };
    try {
      const response = await this.http.send(request);
      if (response.status === 404 && !isPut) return null;
      s3Status(response.status);
      if (response.status !== 200 && !(isPut && response.status === 204)) throw new JoinError('invalidResponse');
      if (response.body.length > 8192) throw new JoinError('tooLarge');
      return response.body;
    } catch (error) {
      if (error instanceof JoinError) throw error;
      if (error instanceof S3Error) throw new JoinError(error.code);
      throw new JoinError('network');
    }
  }
  async submit(i: JoinInvitation, request: JoinRequest): Promise<void> {
    await this.protocol.verifyRequest(i, request, this.clock());
    validateJoinInvitation(i, this.clock());
    await this.send(i.requestUrl, joinBytes(JSON.stringify(request)));
    validateJoinInvitation(i, this.clock());
  }
  async receive(i: JoinInvitation, request: JoinRequest): Promise<JoinResponse | null> {
    await this.protocol.verifyRequest(i, request, this.clock());
    validateJoinInvitation(i, this.clock());
    const bytes = await this.send(i.responseUrl, null);
    validateJoinInvitation(i, this.clock());
    if (bytes === null) return null;
    let wire = '';
    for (const byte of bytes) { if (byte > 127) throw new JoinError('invalidResponse'); wire += String.fromCharCode(byte); }
    let response: JoinResponse;
    try { response = JSON.parse(wire) as JoinResponse; }
    catch (_) { throw new JoinError('invalidResponse'); }
    await this.protocol.verifyResponse(i, request, response, this.clock());
    validateJoinInvitation(i, this.clock());
    return response;
  }
}
