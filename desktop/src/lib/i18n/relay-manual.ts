import type { SupportedLocale } from './types';
const labels={
  title:['S3 文本收发','S3 text transfer'],
  notice:['启用后自动检查接收内容并重试待上传记录，隐藏到托盘后继续运行。发送和复制仍需点击；原局域网同步保持不变。','When enabled, checks received content and retries queued uploads, including in the tray. Sending and copying remain manual; LAN sync is unchanged.'],
  send:['发送本机剪贴板到 S3','Send local clipboard to S3'],sync:['同步 / 重试','Sync / Retry'],refresh:['刷新配置与记录','Refresh settings and records'],copy:['复制','Copy'],
  pending:['待上传','Pending uploads'],received:['S3 接收记录','Received via S3'],empty:['暂无 S3 接收内容','No S3 content received'],busy:['处理中…','Working…'],
  ready:['已就绪','Ready'],notJoined:['请先在设置中启用 S3，并生成邀请或加入空间。','Enable S3 in settings and create an invitation or join a space first.'],
  queued:['已保存待发送记录，正在同步…','Queued locally. Syncing…'],synced:['本轮同步完成；上传不等于对端已接收。','Sync pass complete. Upload does not mean another device has received it.'],
  uploading:['上传已确认，继续发送剩余内容…','Upload confirmed; sending remaining items…'],
  uploaded:['已上传到 S3，正在检查接收内容；不代表对端已接收。','Uploaded to S3. Checking received items; this is not a peer delivery receipt.'],
  copied:['已复制','Copied'],network:['网络操作未完成，已入队内容保留，可点击重试。','Network operation incomplete. Queued items are retained; retry when ready.'],
  expired:['有待发送记录已过期，未上传。','An outgoing item has expired and was not uploaded.'],capacity:['队列或本轮读取达到上限，未丢弃待发内容。','Queue or scan limit reached. Pending content was retained.'],
  stale:['设置已更改，请刷新后重试。','Settings changed. Refresh and retry.'],paused:['同步已暂停','Sync is paused'],clipboard:['无法读取或复制有效文本；邀请请在专用入口使用。','Cannot read or copy valid text. Use the enrollment control for invitations.'],
  storage:['本机存储不可用，未重置数据。','Local storage is unavailable. Data was not reset.'],identity:['设备身份校验失败，请检查 S3 配对。','Device identity verification failed. Check S3 enrollment.'],
  spaceKey:['空间密钥不可用','Space key unavailable'],credentials:['S3 凭据不可用','S3 credentials unavailable'],
  signature:['远端身份校验失败，未接收内容。','Remote identity verification failed. Content was not received.'],
  rollback:['远端版本校验失败，未覆盖本机记录。','Remote version check failed. Local records were not overwritten.'],
} as const;
export function relayManualText(locale:SupportedLocale,key:string):string{return (labels[key as keyof typeof labels]??labels.network)[locale==='zh-CN'?0:1];}
