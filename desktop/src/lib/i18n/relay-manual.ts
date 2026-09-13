import type { SupportedLocale } from './types';
const labels={
  title:['S3 文本收发','S3 text transfer'],
  notice:['普通复制自动上传，托盘中继续收发。Windows 在线新消息按“自动写入”设置更新剪贴板；启动或断网补回的旧消息只显示在记录中。鸿蒙接收后仍需点击复制。','Local copies upload automatically, including in the tray. On Windows, live messages follow the Auto-write setting; startup and recovery history never replaces the clipboard. Harmony still requires tapping Copy.'],
  send:['发送本机剪贴板到 S3','Send local clipboard to S3'],sync:['同步 / 重试','Sync / Retry'],refresh:['刷新配置与记录','Refresh settings and records'],copy:['复制','Copy'],
  pending:['待上传','Pending uploads'],received:['收发记录','Transfer records'],empty:['暂无 S3 收发记录','No S3 transfer records'],busy:['处理中…','Working…'],
  localSent:['本机发送','Sent from this device'],remoteReceived:['远端接收','Received from another device'],
  record_pending:['待上传','Pending upload'],record_uploaded:['已上传','Uploaded'],record_received:['已接收','Received'],record_expired:['已过期，未上传','Expired, not uploaded'],
  ready:['已就绪','Ready'],notJoined:['请先在设置中启用 S3，并生成邀请或加入空间。','Enable S3 in settings and create an invitation or join a space first.'],
  queued:['已保存待发送记录，正在同步…','Queued locally. Syncing…'],synced:['本轮同步完成；上传不等于对端已接收。','Sync pass complete. Upload does not mean another device has received it.'],
  uploading:['上传已确认，继续发送剩余内容…','Upload confirmed; sending remaining items…'],
  uploaded:['已上传到 S3，正在检查接收内容；不代表对端已接收。','Uploaded to S3. Checking received items; this is not a peer delivery receipt.'],
  copied:['已复制','Copied'],network:['网络操作未完成，已入队内容保留，可点击重试。','Network operation incomplete. Queued items are retained; retry when ready.'],
  expired:['有待发送记录已过期，未上传。','An outgoing item has expired and was not uploaded.'],capacity:['队列或读取已达上限。已有待发记录保留；新复制若未入队，请稍后手动发送。','Queue or scan limit reached. Existing pending items are retained; retry sending any new copy that was not queued.'],
  stale:['设置已更改，请刷新后重试。','Settings changed. Refresh and retry.'],paused:['同步已暂停','Sync is paused'],clipboard:['无法读取或复制有效文本；邀请请在专用入口使用。','Cannot read or copy valid text. Use the enrollment control for invitations.'],
  storage:['本机存储不可用，未重置数据。','Local storage is unavailable. Data was not reset.'],identity:['设备身份校验失败，请检查 S3 配对。','Device identity verification failed. Check S3 enrollment.'],
  spaceKey:['空间密钥不可用','Space key unavailable'],credentials:['S3 凭据不可用','S3 credentials unavailable'],
  signature:['远端身份校验失败，未接收内容。','Remote identity verification failed. Content was not received.'],
  rollback:['远端版本校验失败，未覆盖本机记录。','Remote version check failed. Local records were not overwritten.'],
} as const;
export function relayManualText(locale:SupportedLocale,key:string):string{return (labels[key as keyof typeof labels]??labels.network)[locale==='zh-CN'?0:1];}
