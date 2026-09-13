import { describe, it, expect, vi } from 'vitest';
import { createPrivateKey, createPublicKey, diffieHellman, type KeyObject } from 'node:crypto';
import { readFileSync } from 'node:fs';
import ts from 'typescript';
import vector from '../../../protocol/test-vectors/s3/bootstrap.json';

interface Blob { data: Uint8Array; }
interface NativeKey { key: KeyObject; clearMem: () => void; }
interface Agreement { deriveSharedSecret(privateKey:Uint8Array, peer:Uint8Array):Promise<Uint8Array>; }
const bytes = (value:string) => new Uint8Array(Buffer.from(value,'base64url'));
const encoded = (value:Uint8Array) => Buffer.from(value).toString('base64url');

// Run the real ArkTS byte adapter with DER imports handled by host OpenSSL.
// This checks SDK boundary inputs, unlike tests replacing the entire JoinCrypto provider.
function fixture() {
  const clear = vi.fn();
  const privateBuffers:Uint8Array[] = [];
  const convertKey = vi.fn(async(pub:Blob|null, pri:Blob|null) => {
    if (pri) {
      privateBuffers.push(pri.data);
      return {priKey:{key:createPrivateKey({key:Buffer.from(pri.data),format:'der',type:'pkcs8'}),clearMem:clear}};
    }
    if (!pub) throw new Error('Missing material');
    return {pubKey:{key:createPublicKey({key:Buffer.from(pub.data),format:'der',type:'spki'}),clearMem:clear}};
  });
  const generateSecret = vi.fn(async(pri:NativeKey,pub:NativeKey) => ({data:new Uint8Array(diffieHellman({privateKey:pri.key,publicKey:pub.key}))}));
  const sdk = {
    createAsyKeyGenerator:(algorithm:string) => { expect(algorithm).toBe('X25519'); return {convertKey}; },
    createKeyAgreement:(algorithm:string) => { expect(algorithm).toBe('X25519'); return {generateSecret}; }
  };
  const exports:Record<string,unknown> = {};
  const source=readFileSync('../harmony/entry/src/main/ets/services/crypto/X25519RawKeyAgreementService.ets','utf8');
  const js=ts.transpileModule(source,{compilerOptions:{module:ts.ModuleKind.CommonJS,target:ts.ScriptTarget.ES2020}}).outputText;
  new Function('exports','require',js)(exports,(id:string)=>{
    if(id==='@ohos.security.cryptoFramework')return {default:sdk};
    throw new Error('Unexpected import');
  });
  const Service=exports.X25519RawKeyAgreementService as new()=>Agreement;
  return {service:new Service(),convertKey,generateSecret,clear,privateBuffers};
}

describe('Harmony raw X25519 SDK boundary',()=>{
  it('preserves the 32-byte base point and matches both S3 public keys',async()=>{
    const f=fixture(),base=new Uint8Array(32);base[0]=9;
    for(const [privateKey,publicKey] of [[vector.keys.clientPrivate,vector.request.clientEphemeral],[vector.keys.ownerPrivate,vector.invitation.ownerEphemeral]]) {
      expect(encoded(await f.service.deriveSharedSecret(bytes(privateKey),base))).toBe(publicKey);
    }
    expect(f.clear).toHaveBeenCalledTimes(2);
    expect(f.privateBuffers.every(b=>b.every(v=>v===0))).toBe(true);
  });
  it('matches RFC 7748 shared secret without reversing key bytes',async()=>{
    const f=fixture();
    expect(encoded(await f.service.deriveSharedSecret(bytes('dwdtCnMYpX08FsFyUbJmRd9ML4frwJkqsXf7pR25LCo'),bytes('3p7bfXt9wbTTW2HC7OQ1Nz-DQ8hbeGdNrfx-FG-IK08')))).toBe('Sl2dW6TOLeFyjjv0gDUPJeB-IclH0Z4zdvCbPB4WF0I');
  });
  it('preserves leading zero scalar bytes and matches standard public derivation',async()=>{
    const f=fixture(),scalar=new Uint8Array(32),base=new Uint8Array(32);scalar[31]=64;base[0]=9;
    const der=Buffer.concat([Buffer.from('302e020100300506032b656e04220420','hex'),scalar]);
    const expected=createPublicKey(createPrivateKey({key:der,format:'der',type:'pkcs8'})).export({format:'der',type:'spki'}).subarray(-32);
    expect(encoded(await f.service.deriveSharedSecret(scalar,base))).toBe(expected.toString('base64url'));
    expect(scalar[31]).toBe(64);
  });
  it('rejects invalid lengths before native calls and zero-output agreement',async()=>{
    const f=fixture();
    await expect(f.service.deriveSharedSecret(new Uint8Array(31),new Uint8Array(32))).rejects.toThrow('length');
    expect(f.convertKey).not.toHaveBeenCalled();
    f.generateSecret.mockResolvedValueOnce({data:new Uint8Array(32)});
    await expect(f.service.deriveSharedSecret(bytes(vector.keys.clientPrivate),bytes(vector.invitation.ownerEphemeral))).rejects.toThrow('shared secret');
    expect(f.clear).toHaveBeenCalledOnce();
  });
  it('clears imported private material when agreement rejects a low-order peer',async()=>{
    const f=fixture();
    await expect(f.service.deriveSharedSecret(bytes(vector.keys.clientPrivate),new Uint8Array(32))).rejects.toThrow();
    expect(f.clear).toHaveBeenCalledOnce();
    expect(f.privateBuffers.every(b=>b.every(v=>v===0))).toBe(true);
  });
});
