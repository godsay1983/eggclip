import { util } from '@kit.ArkTS';
import { S3RelayClient } from './S3RelayClient';
import { S3Error } from './S3Protocol';
import { JoinError } from './S3BootstrapProtocol';
import { ObjectTransport, ObjectDownload } from '../sync/S3TransferService';
export class S3ObjectTransport implements ObjectTransport {
  private client:S3RelayClient;private prefix:string;
  constructor(client:S3RelayClient,prefix:string) {this.client=client;this.prefix=prefix;}
  async get(path:string):Promise<ObjectDownload|null> {
    try {
      const r=await this.client.get(this.prefix+path);
      if (r.status!==200 || r.etag===null) throw new JoinError('etag');
      return {wire:util.TextDecoder.create('utf-8',{fatal:true}).decodeToString(r.body),etag:r.etag};
    } catch (e) {if (e instanceof S3Error && e.code==='notFound') return null;throw new JoinError(e instanceof S3Error ? e.code : 'network');}
  }
  async put(path:string,wire:string,etag:string|null):Promise<void> {
    try {await this.client.put(this.prefix+path,new util.TextEncoder().encodeInto(wire),etag===null ? {kind:'notMatch',value:'*'} : {kind:'match',value:etag});}
    catch (e) {throw new JoinError(e instanceof S3Error ? e.code : 'network');}
  }
}
