import { JoinError } from './S3BootstrapProtocol';
export class S3QrCollector {
  private id:string='';private count:number=0;private parts:string[]=[];private started:number=0;
  progress():string{return `${this.parts.filter((v:string)=>v.length>0).length}/${this.count}`;}
  reset():void{this.id='';this.count=0;this.parts=[];this.started=0;}
  accept(value:string,now:number):string|null{
    if(value.startsWith('eggclip-s3://join/')){this.reset();if(value.length>12000)throw new JoinError('invalid');return value;}
    if(this.started>0 && (now-this.started>300000 || now<this.started)){this.reset();throw new JoinError('expired');}
    const match=value.match(/^eggclip-s3-qr:1:([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}):(\d{1,2}):(\d{1,2}):([\x20-\x7e]{1,900})$/);
    if(match===null)throw new JoinError('invalid');
    const id=match[1],index=Number(match[2]),count=Number(match[3]),part=match[4];
    if(count<1 || count>14 || index>=count || String(index)!==match[2] || String(count)!==match[3])throw new JoinError('invalid');
    if(this.id===''){this.id=id;this.count=count;this.parts=Array<string>(count).fill('');this.started=now;}
    if(this.id!==id || this.count!==count || (this.parts[index]!=='' && this.parts[index]!==part))throw new JoinError('invalid');
    this.parts[index]=part;
    if(this.parts.some((v:string)=>v===''))return null;
    const result=this.parts.join('');this.reset();
    if(result.length>12000 || !result.startsWith('eggclip-s3://join/'))throw new JoinError('invalid');
    return result;
  }
}
