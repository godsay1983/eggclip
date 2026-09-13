export type S3TransferListener=(status:string)=>void;
class S3TransferChangeStore {
  private listeners:S3TransferListener[]=[];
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
