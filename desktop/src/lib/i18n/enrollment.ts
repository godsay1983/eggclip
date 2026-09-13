import type { SupportedLocale } from './types';
const labels = {
  title: ['添加 S3 同步设备', 'Add an S3 device'],
  notice: ['先在一台电脑保存 S3 配置，再生成邀请；其他设备粘贴邀请即可加入，并替换其当前 S3 配置。邀请五分钟有效，请私下传递。加入后到首页手动收发。', 'Save S3 settings on one computer, then create an invitation. Other devices can paste it to join, replacing their current S3 settings. Share privately; expires in five minutes. Use the manual homepage controls after joining.'],
  create: ['生成邀请', 'Create invitation'], copy: ['安全复制邀请', 'Copy invitation safely'],
  copied: ['已安全复制', 'Copied safely'],
  join: ['校验邀请', 'Validate invitation'], input: ['粘贴 S3 邀请字符串', 'Paste S3 invitation'],
  cancel: ['结束本次操作', 'End this attempt'], confirm: ['确认码一致，批准加入', 'Codes match — approve'],
  request: ['发送加入申请', 'Request to join'], waiting: ['等待另一台设备发送申请', 'Waiting for a join request'],
  review: ['发送申请后，请在邀请端核对下面的确认码。', 'Send the request, then compare this code on the inviting computer.'],
  approve: ['请与申请设备核对确认码；不一致请结束操作。', 'Compare with the requesting device. End this attempt if the codes differ.'],
  receiving: ['申请已发送，请在邀请端核对并批准。', 'Request sent. Compare and approve on the inviting computer.'],
  delivered: ['加密配置已交付，请等待另一台设备显示加入成功。', 'Encrypted configuration delivered. Wait for the other device to confirm import.'],
  joined: ['加入成功，配置与密钥已安全保存。', 'Joined. Settings and keys are saved securely.'],
  expires: ['剩余有效时间', 'Expires in'], refresh: ['刷新状态', 'Refresh status'],
  expired: ['邀请已过期，请结束本次操作并生成新邀请。', 'Invitation expired. End this attempt and create a new invitation.'],
  stale: ['设置已更改，请结束本次操作后重试。', 'Settings changed. End this attempt and retry.'],
  coordinatorOnly: ['请在最初配置 S3 的电脑生成邀请。', 'Create invitations on the original S3 coordinator computer.'],
  capacity: ['此空间已达到 5 台设备上限，未批准新设备。', 'This space has reached its 5-device limit. The new device was not approved.'],
  network: ['操作未完成，请检查网络或 S3 权限后重试。', 'Operation incomplete. Check your network and S3 permissions, then retry.'],
  credentials: ['请先保存有效的 S3 凭据。', 'Save valid S3 credentials first.'],
  spaceKey: ['空间密钥不可用；原配置未被替换。', 'Space key unavailable. Previous settings were not replaced.'],
  identity: ['设备安全身份不可用，或与已保存记录不一致。', 'Device identity is unavailable or differs from the saved record.'],
  invalid: ['邀请格式无效或无法认证。', 'Invalid or unauthenticated invitation.'],
  invalidInput: ['请先保存完整的 S3 配置。', 'Save complete S3 settings first.'],
  storage: ['无法安全保存，请重试；不要清除原配置。', 'Secure storage failed. Retry without clearing existing settings.'],
  busy: ['另一操作正在进行，请稍后重试。', 'Another operation is in progress. Retry shortly.'],
} as const;
export type EnrollmentLabel = keyof typeof labels;
export function enrollmentText(locale: SupportedLocale, key: string): string {
  const pair = labels[key as EnrollmentLabel] ?? labels.network;
  return pair[locale === 'zh-CN' ? 0 : 1];
}
