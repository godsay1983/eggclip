import { S3ObjectProtocol, objectPath } from './S3ObjectProtocol';
import { S3RelayClient } from './S3RelayClient';
import { S3Error } from './S3Protocol';
import { JoinError } from './S3BootstrapProtocol';
import { JournalStore } from '../sync/S3Journal';
import { TransferScope } from './S3TransferContext';
import { util } from '@kit.ArkTS';
interface CleanupCursor { keys:string[];token:string|null;due:number;pending?:boolean; }
export async function cleanupEligible(protocol:S3ObjectProtocol,wire:string,path:string,scope:TransferScope,published:number,now:number):Promise<boolean>{
  const v=await protocol.verifyCleanup(wire,scope.identity);const h=v.header;
  if(h.spaceId!==scope.spaceId || h.deviceId!==scope.deviceId || h.keyVersion>scope.keyVersion || objectPath(h)!==path)throw new JoinError('target');
  if(now<h.expiresAt)return false;
  if(h.keyVersion<scope.keyVersion)return true;
  return h.kind==='event' || (h.kind==='index' && Number(h.objectId)<Math.floor(Math.max(0,published-1)/128));
}
export async function cleanupStep(client:S3RelayClient,protocol:S3ObjectProtocol,store:JournalStore,scope:TransferScope,published:number,now:number,check:()=>Promise<void>):Promise<void>{
  let raw=await store.read();
  const cursor:CleanupCursor=raw===null?{keys:[],token:null,due:0}:JSON.parse(raw) as CleanupCursor;
  if(!Array.isArray(cursor.keys) || cursor.keys.length>100 || !Number.isSafeInteger(cursor.due))throw new JoinError('storage');
  if(now<cursor.due)return;
  cursor.pending=true;cursor.due=now+60000;await check();const starting=JSON.stringify(cursor);await store.compareAndSet(raw,starting);raw=starting;
  const prefix=`${scope.config.prefix}spaces/${scope.spaceId}/`;
  if(cursor.keys.length===0){await check();const page=await client.listPrefix(prefix,cursor.token);await check();cursor.keys=page.keys;cursor.token=page.nextToken;}
  for(let i=0;i<8 && cursor.keys.length>0;i++){
    const key=cursor.keys[0];if(!key.startsWith(prefix))throw new JoinError('target');await check();
    if(key.includes(`/devices/${scope.deviceId}/`)){
      try {
        const object=await client.get(key);await check();
        const wire=util.TextDecoder.create('utf-8',{fatal:true}).decodeToString(object.body);
        if(await cleanupEligible(protocol,wire,key.slice(scope.config.prefix.length),scope,published,now)){
          if(object.etag===null)throw new JoinError('etag');await check();
          try{await client.deleteMatching(key,object.etag);}catch(e){if(!(e instanceof S3Error) || !['notFound','conflict'].includes(e.code))throw new JoinError(e instanceof S3Error?e.code:'network');}
        }
      }catch(e){if(!(e instanceof S3Error) || e.code!=='notFound')throw new JoinError(e instanceof JoinError || e instanceof S3Error?e.code:'network');}
    }
    await check();cursor.keys.shift();const next=JSON.stringify(cursor);await store.compareAndSet(raw,next);raw=next;
  }
  cursor.pending=false;cursor.due=now;
  if(cursor.keys.length===0 && cursor.token===null)cursor.due=now+900000;
  await check();await store.compareAndSet(raw,JSON.stringify(cursor));
}
export async function cleanupPending(store:JournalStore):Promise<boolean>{const raw=await store.read();return raw===null?false:(JSON.parse(raw) as CleanupCursor).pending===true;}
