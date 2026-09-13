import { asset } from '@kit.AssetStoreKit';
import { util } from '@kit.ArkTS';
import { cryptoFramework } from '@kit.CryptoArchitectureKit';
import { BusinessError } from '@kit.BasicServicesKit';
import { JoinError } from './S3BootstrapProtocol';
import { encodeBase64Url } from '../crypto/CryptoVectorService';

// Recovery scalar is local-only sensitive asset data, never public metadata or an old shared root.
export class S3RecoveryAssetStore {
  private query(id:string):asset.AssetMap{
    const values:asset.AssetMap=new Map();values.set(asset.Tag.ALIAS,new util.TextEncoder().encodeInto(`eggclip.s3.recovery.${id}`));return values;
  }
  private async read(id:string):Promise<Uint8Array|null>{
    const q=this.query(id);q.set(asset.Tag.RETURN_TYPE,asset.ReturnType.ALL);q.set(asset.Tag.RETURN_LIMIT,1);
    try{
      const rows=await asset.query(q);if(rows.length===0)return null;
      const value=rows[0].get(asset.Tag.SECRET);if(!(value instanceof Uint8Array)||value.length!==32)throw new JoinError('recoveryKey');return value;
    }catch(e){if((e as BusinessError).code===24000002)return null;throw new JoinError('recoveryKey');}
  }
  async load(id:string):Promise<string>{
    let bytes=await this.read(id);
    if(bytes===null){
      let random=new Uint8Array(0);
      try{
        random=(await cryptoFramework.createRandom().generateRandom(32)).data;
        if(random.length!==32)throw new JoinError('recoveryKey');
        const q=this.query(id);q.set(asset.Tag.SECRET,random);q.set(asset.Tag.ACCESSIBILITY,asset.Accessibility.DEVICE_UNLOCKED);q.set(asset.Tag.SYNC_TYPE,asset.SyncType.NEVER);
        await asset.add(q);bytes=await this.read(id);
        if(bytes===null||bytes.some((v:number,i:number)=>v!==random[i]))throw new JoinError('recoveryKey');
      }catch(_){throw new JoinError('recoveryKey');}finally{random.fill(0);}
    }
    try{return encodeBase64Url(bytes);}finally{bytes.fill(0);}
  }
}
