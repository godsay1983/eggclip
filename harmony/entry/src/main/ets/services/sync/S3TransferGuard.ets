import { JournalStore } from './S3Journal';
import { ObjectTransport, ObjectDownload } from './S3TransferService';

// Verify the captured configuration and foreground lifetime around every external operation.
export class GuardedS3Journal implements JournalStore {
  private base:JournalStore;private check:()=>Promise<void>;
  constructor(base:JournalStore,check:()=>Promise<void>){this.base=base;this.check=check;}
  async read():Promise<string|null>{await this.check();const value=await this.base.read();await this.check();return value;}
  async compareAndSet(old:string|null,next:string):Promise<void>{await this.check();await this.base.compareAndSet(old,next);}
}
export class GuardedS3Transport implements ObjectTransport {
  private base:ObjectTransport;private check:()=>Promise<void>;
  constructor(base:ObjectTransport,check:()=>Promise<void>){this.base=base;this.check=check;}
  async get(path:string):Promise<ObjectDownload|null>{await this.check();const value=await this.base.get(path);await this.check();return value;}
  async put(path:string,wire:string,etag:string|null):Promise<void>{await this.check();await this.base.put(path,wire,etag);await this.check();}
}
