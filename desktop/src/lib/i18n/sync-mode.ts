import type { SupportedLocale } from './types';
const labels={
  tagline:['加密剪贴板同步','Encrypted clipboard sync'],retry:['重新读取','Reload'],
  search:['搜索本机记录中的文本','Search text in local records'],matches:['匹配记录','Matches'],noMatches:['没有匹配的记录','No matching records'],
  cleanup:['云端清理待重试，不影响正常收发。','Cloud cleanup is pending. Sync is unaffected; cleanup will retry.'],
  title:['同步方式','Sync method'],s3:['S3 中转','S3 relay'],lan:['局域网','Local network'],
  hint:['仅当前方式参与同步，另一方式的配置和记录会保留。','Only the selected method syncs. Your other configuration and records are kept.'],
  failed:['切换未完成，请重试。','Could not switch. Please retry.'],clipboard:['剪贴板','Clipboard'],details:['说明','Details'],
  diagnostics:['S3 同步状态与重试位于首页，空间成员和邀请位于设备页。','S3 status and retries are available on Home. Members and invitations are in Devices.'],
  qr:['显示二维码','Show QR code'],qrAlt:['私密限时邀请二维码','Private, expiring invitation QR'],hide:['收起','Hide'],
  qrHint:['请在设备上逐张扫描；不要公开截图。','Scan every page on your device. Do not share screenshots.'],
  qrError:['二维码生成失败，请复制邀请或重试。','Could not create QR codes. Copy the invitation or try again.']
} as const;
export function modeText(locale:SupportedLocale,key:keyof typeof labels):string{return labels[key][locale==='en-US'?1:0];}
