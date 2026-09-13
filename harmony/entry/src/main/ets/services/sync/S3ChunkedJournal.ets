import { JournalStore } from './S3Journal';
import { JoinError } from '../relay/S3BootstrapProtocol';
export interface JournalRows {
  read(key:string):Promise<string|null>;
  compareAndSet(key:string,old:string|null,next:string):Promise<void>;
  remove(key:string):Promise<void>;
}
interface Manifest { journalChunks:number; token:string; count:number; length:number; }
interface Snapshot { head:string|null; body:string|null; manifest:Manifest|null; }
const BLOCK=65536;
// Immutable 64 KiB rows avoid RDB's single-row cursor limit. The small head CAS is the commit point.
export class S3ChunkedJournal implements JournalStore {
  private rows:JournalRows; private key:string; private random:()=>string;
  constructor(rows:JournalRows,key:string,random:()=>string){this.rows=rows;this.key=key;this.random=random;}
  private block(m:Manifest,n:number):string{return `${this.key}:chunk:${m.token}:${n}`;}
  private async snapshot():Promise<Snapshot>{
    const head=await this.rows.read(this.key);if(head===null)return {head:null,body:null,manifest:null};
    let m:Manifest;
    try{m=JSON.parse(head) as Manifest;}catch(_){throw new JoinError('storage');}
    if(m===null || typeof m!=='object' || Array.isArray(m))throw new JoinError('storage');
    if(m.journalChunks===undefined)return {head,body:head,manifest:null}; // Development journal migration on next write.
    if(m.journalChunks!==1 || !/^[a-f0-9]{8}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{12}$/.test(m.token) || !Number.isInteger(m.length) || m.length<1 || m.length>16777216 || m.count!==Math.ceil(m.length/BLOCK))throw new JoinError('storage');
    let body='';
    for(let n=0;n<m.count;n++){
      const part=await this.rows.read(this.block(m,n));if(part===null)throw new JoinError('stale');
      if(part.length!==Math.min(BLOCK,m.length-n*BLOCK))throw new JoinError('storage');body+=part;
    }
    if(await this.rows.read(this.key)!==head)throw new JoinError('stale');
    return {head,body,manifest:m};
  }
  async read():Promise<string|null>{return (await this.snapshot()).body;}
  async compareAndSet(old:string|null,next:string):Promise<void>{
    if(next.length<1 || next.length>16777216 || /[^\x00-\x7f]/.test(next))throw new JoinError('capacity');
    const snapshot=await this.snapshot();if(snapshot.body!==old)throw new JoinError('stale');
    const token=this.random();if(!/^[a-f0-9-]{36}$/.test(token))throw new JoinError('storage');
    const m:Manifest={journalChunks:1,token,count:Math.ceil(next.length/BLOCK),length:next.length};
    let committed=false;let written=0;
    try{
      for(let n=0;n<m.count;n++){await this.rows.compareAndSet(this.block(m,n),null,next.slice(n*BLOCK,(n+1)*BLOCK));written++;}
      const head=JSON.stringify(m);
      try{await this.rows.compareAndSet(this.key,snapshot.head,head);committed=true;}
      catch(e){
        // The write may have succeeded before its result was lost. Never delete a published manifest's blocks.
        try{committed=await this.rows.read(this.key)===head;}catch(_){written=0;throw new JoinError('storage');}
        if(!committed){if(e instanceof JoinError)throw e;throw new JoinError('storage');}
      }
    }finally{
      const obsolete=committed?snapshot.manifest:m;
      if(obsolete!==null){
        const count=committed?obsolete.count:written;
        for(let n=0;n<count;n++){try{await this.rows.remove(this.block(obsolete,n));}catch(_){/* Unreferenced chunks can be collected later. */}}
      }
    }
  }
}
