// Timing policy only; a poll never authorizes a clipboard read or write.
export class S3Polling {
  private failures:number=0;
  private idle:number=0;
  delay(status:string,changed:boolean,jitter:number):number {
    let base=2500;
    if(status==='synced') {
      this.failures=0;this.idle=changed?0:this.idle+1;
      base=this.idle>=3?30000:2500;
    } else if(status==='disabled'||status==='notJoined'||status==='paused') {
      this.failures=0;this.idle=0;base=30000;
    } else if(status==='keyPending') {base=5000;
    } else if(status!=='busy' && status!=='stale' && status!=='membershipPending' && status!=='keyUpdated') {
      this.idle=0;this.failures=Math.min(this.failures+1,5);
      base=Math.min(5000*Math.pow(2,this.failures-1),60000);
    }
    return base+Math.min(Math.max(0,jitter),500);
  }
}

export interface S3PollResult {status:string; fingerprint:string;}
export interface PollMember {deviceId:string;local:boolean;owner:boolean;}
export function memberFingerprint(members:PollMember[]):string {
  return members.map((p:PollMember)=>`${p.deviceId}:${p.local?1:0}:${p.owner?1:0}`).sort().join(',');
}

// One in-flight pass across pause/resume. Each pass gets its own epoch guard.
export class S3PollingRunner {
  private foreground:boolean=false;
  private disposed:boolean=false;
  private running:boolean=false;
  private epoch:number=0;
  private timer:number=-1;
  private policy:S3Polling=new S3Polling();
  private previous:string='';
  private pass:(active:()=>boolean)=>Promise<S3PollResult>;
  private changed:(status:string)=>void;
  constructor(pass:(active:()=>boolean)=>Promise<S3PollResult>,changed:(status:string)=>void) {
    this.pass=pass;this.changed=changed;
  }
  setForeground(value:boolean):void {
    if(this.disposed || value===this.foreground)return;
    this.foreground=value;this.wake();
  }
  wake():void {
    if(this.disposed)return;
    this.epoch++;this.previous='';this.policy=new S3Polling();
    if(this.timer!==-1){clearTimeout(this.timer);this.timer=-1;}
    if(this.foreground && !this.running)this.schedule(0);
  }
  private schedule(delay:number):void {
    if(!this.foreground || this.disposed)return;
    this.timer=setTimeout(()=>{this.timer=-1;this.tick();},delay);
  }
  private async tick():Promise<void> {
    if(this.disposed || !this.foreground || this.running)return;
    this.running=true;const epoch=this.epoch;
    const active=():boolean=>!this.disposed && this.foreground && epoch===this.epoch;
    let delay=5000;
    try {
      let result:S3PollResult;
      try {result=await this.pass(active);} catch(_) {result={status:'network',fingerprint:'network'};}
      if(!active())return;
      const changed=result.fingerprint!==this.previous;
      this.previous=result.fingerprint;
      // Scheduling jitter is not used as cryptographic randomness.
      delay=this.policy.delay(result.status,changed,Math.floor(Math.random()*501));
      if(changed && result.status!=='busy' && result.status!=='stale')this.changed(result.status);
    } finally {
      this.running=false;
      this.schedule(epoch===this.epoch?delay:0);
    }
  }
  dispose():void {
    this.foreground=false;this.wake();this.disposed=true;
  }
}
