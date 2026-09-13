export type S3TransferListener=(status:string)=>void;
export interface S3UploadProgress {pending:number;settingsRevision:number;id?:string;retain?:boolean;}
export type S3UploadListener=(progress:S3UploadProgress)=>void;
class S3TransferChangeStore {
  private listeners:S3TransferListener[]=[];
  private uploadListeners:S3UploadListener[]=[];
  subscribeUploads(listener:S3UploadListener):void {if(!this.uploadListeners.includes(listener))this.uploadListeners.push(listener);}
  unsubscribeUploads(listener:S3UploadListener):void {const index=this.uploadListeners.indexOf(listener);if(index>=0)this.uploadListeners.splice(index,1);}
  uploaded(progress:S3UploadProgress):void {
    for(const listener of this.uploadListeners.slice()){
      try{listener(progress);}catch(_){/* Progress delivery is best effort. */}
    }
  }
  subscribe(listener:S3TransferListener):void {
    if(!this.listeners.includes(listener))this.listeners.push(listener);
  }
  unsubscribe(listener:S3TransferListener):void {
    const index=this.listeners.indexOf(listener);if(index>=0)this.listeners.splice(index,1);
  }
  publish(status:string):void {
    for(const listener of this.listeners.slice()){
      try{listener(status);}catch(_){/* A detached view cannot fail a durable transfer. */}
    }
  }
}
export const s3TransferChangeStore=new S3TransferChangeStore();
