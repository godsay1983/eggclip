# S3 安全加入协议 v1（S3-04 开发中）

结构见 [bootstrap.schema.json](bootstrap.schema.json)，Rust/ArkTS 共用 [合成测试向量](../test-vectors/s3/bootstrap.json)。本协议独立于已发布的局域网 WebSocket v1，不改变局域网配对。

当前已实现密码协议、邀请端审批门禁和 SQLite/RDB 仓储。尚未装配扫码 UI、引导网络收发、成员/凭据原子导入及完整生命周期，因此不能据此认为 S3 扫码加入已可用，固定 Roadmap 的 S3-04 保持未完成。

## 信任与数据边界

- 二维码包含 256 位邀请秘密、邀请端 Ed25519 身份公钥、X25519 临时公钥和两个 HTTPS 预签名能力。用户已接受其中可见的 Access Key ID；不包含 Secret Key 或明文空间密钥。
- 能力分别限定为 `PUT <prefix>bootstrap/<invitationId>/request` 和 `GET .../response`。邀请端用已有凭据读申请、写响应。扫码端在批准前不需要 AK/SK。
- 预签名链接本身并非一次性。一次授权由应用的持久化审批记录保障，不能依赖删除 S3 对象实现防重放。泄漏二维码仍可能导致申请覆盖或拒绝服务；只有核对双方确认码并批准后才交付凭据。
- 必须拒绝未知版本、额外字段、非规范 base64url、不一致目标、过期和超限输入。网络对象上限 8192 字节；单个 URL 上限 2048 ASCII 字符；解密后的 grant 上限 4096 字节。
- `createdAt` 为整秒 UTC 毫秒，`expiresAt = createdAt + 300000`，仅接受 `createdAt <= now < expiresAt`。设备时钟不准应报错，不能延长邀请有效期。
- URL 必须为规范 HTTPS 地址，无用户信息、片段或重定向。路径不能穿越；只接受六个 SigV4 查询字段：Algorithm、Credential、Date、Expires、SignedHeaders、Signature。算法固定 AWS4-HMAC-SHA256，Expires=300，SignedHeaders=host；两条 URL 的目标前缀及凭据 scope 相同。生产生成时须共用同一个签名时间。
- 邀请、完整 URL、转录、请求绑定和 grant 不得进入日志、错误详情、剪贴板历史或自动同步。grant 仅存在领域服务中，不能作为 Tauri 返回值进入 WebView。

## 规范密码字节

所有 ID 为小写规范 UUID；密钥/秘密编码为无填充 base64url。下列字段各占一行，包含最后一个 LF，得到 ASCII 转录 `T`：

```text
EggClip S3 join v1
invitationId
spaceId
ownerId
ownerIdentity
ownerEphemeral
createdAt
expiresAt
requestUrl
responseUrl
clientId
clientIdentity
clientEphemeral
request.nonce
```

时间为十进制整数，无指数或前导零；URL 使用邀请里的完整原字符串，不重排查询参数。

| 用途 | 字节与算法 |
| --- | --- |
| 请求签名 | Ed25519(client identity, `T + "request-signature\n"`) |
| 邀请持有证明 | HMAC-SHA256(secret, `T + "request-proof\n"`) |
| 双端确认码 | HMAC-SHA256(secret, `T + "confirmation\n"`) 前四字节大端无符号整数 mod 1000000，补齐六位 |
| 持久化绑定 | base64url(HMAC-SHA256(secret, `T + "consume\n"`)) |
| 共享材料 | X25519 临时私钥与对方临时公钥，拒绝全零结果 |
| HKDF salt | HMAC-SHA256(secret, T) |
| 交付密钥 | HKDF-SHA256(shared, salt, ASCII `EggClip S3 join delivery v1`)，32 字节 |
| 响应 AAD | `T + "response\n" + response.nonce + "\n"` |
| 响应正文 | AES-256-GCM(key, 随机 12 字节 nonce, AAD, grant JSON UTF-8)，独立 16 字节 tag |
| 响应签名 | Ed25519(owner identity, `AAD + body + "\n" + tag + "\n"`) |

请求签名证明新设备持有身份私钥，HMAC 证明持有邀请秘密；六位码不是唯一配对秘密。响应验证以二维码固定的邀请端身份为准，先验证签名再解密。grant 的 endpoint/bucket/prefix/pathStyle、region 和 AK ID 必须与邀请目标匹配，不能悄悄导入另一个桶或空间。

测试中的固定 seed、nonce 仅供合成向量使用。生产端必须用系统安全随机源生成邀请秘密、X25519 临时材料、请求随机数和响应 nonce；重试必须复用已持久化的原始响应，不能再次加密。

## 持久化审批门禁

沿用 `app_metadata`，不增加表或列；键为 `s3_bootstrap_owner_v1:<invitationId>`。公开记录包含 version、expiresAt、generation、state、binding 和 response（已签名密文），不保存邀请秘密、私钥或明文 grant。

```text
pending ──核对确认码 + 原子提交──> approved
   └──────取消 + 原子提交──────> cancelled
```

- 注册用唯一键插入，不能覆盖旧邀请。状态替换用旧 JSON 值作为 CAS 条件；并发审批和取消最多一个提交成功。
- 批准必须携带用户核对时捕获的 request binding，重新验证当前申请，防止确认码展示后申请被替换。
- 先生成密文，再检查有效期并提交 approved，提交成功前禁止返回或上传响应。存储失败不发放凭据；取消先提交时，晚到的审批不得覆盖取消状态。
- approved 对同一 binding 只返回原始 nonce/密文/签名；其他申请均拒绝。已授权邀请不能再用“取消”撤回，需要后续成员撤销流程。
- 配置 generation 不符拒绝审批。装配层必须将设置变更与审批提交串行化，不能只传入一个过期的 generation 值。
- 邀请端重启后不得自动恢复 pending 审批：本机临时私钥不在普通数据库中，需重新生成邀请。approved 重试必须仍有原始邀请与请求上下文且未过期。
- 取消/过期先禁止授权，再尽力清理云对象。防重放记录不能在邀请仍有效时删除；完整清理和接收端原子导入尚待装配。

## 验证与未完成边界

Rust 和实际 ArkTS 源码消费同一向量，比较请求签名、HMAC 证明、确认码、审批绑定、响应密文/tag/签名及解密结果；覆盖错钥、篡改、URL 注入、过期、目标替换、取消竞争、存储失败、配置变更与重复审批。Rust 还覆盖真实 SQLite 关闭后重新打开；ArkTS 主机审批测试使用 CAS 存储替身，不冒充真机 RDB。

`S3RelayNative.test.ets` 增加原生 X25519/AES 适配器用例。测试包编译不能代替 HUKS/AssetStore/RDB 真机运行，也不能代替真实桶的跨网络扫码验收。

2026-09-13 自动验证：桌面 `pnpm check` 0 错误/警告、`pnpm test` 124 通过、`pnpm build` 通过；Rust fmt/check 通过、215 测试通过、1 项系统凭据库测试按原有规则忽略；Harmony Local Test 132 通过，应用及 ohosTest 包构建通过。新增原生 X25519/AES 与 RDB CAS 用例仅完成编译，尚未在真机执行。
