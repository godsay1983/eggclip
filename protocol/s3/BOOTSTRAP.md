# S3 安全加入协议 v1（S3-04 开发中）

结构见 [bootstrap.schema.json](bootstrap.schema.json)，Rust/ArkTS 共用 [合成测试向量](../test-vectors/s3/bootstrap.json)。本协议独立于已发布的局域网 WebSocket v1，不改变局域网配对。

当前已实现密码协议、邀请端审批门禁、引导网络收发和接收端安全导入服务。邀请字符串使用 `eggclip-s3://join/<base64url(JSON)>`，扫码 UI 后置；应用命令/Store/邀请确认入口和完整生命周期尚未装配，因此不能据此认为用户已可在界面完成 S3 加入，固定 Roadmap 的 S3-04 保持未完成。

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
- 取消/过期先禁止授权，再尽力清理云对象。取消服务先提交 cancelled，再删除该邀请的两个对象；清理失败不恢复授权。防重放记录不能在邀请仍有效时删除，过期定时清理尚待生命周期装配。

## 引导网络与接收端提交

加入端只通过邀请内的 PUT/GET 能力提交申请和轮询交付，不需要预先拥有 AK/SK。申请 PUT 使用 `If-None-Match: *`，重复写入返回冲突，不能覆盖已有申请。邀请端以自己的 SigV4 凭据读取申请并上传已持久化的响应；响应上传超时后重试相同密文字节。双端引导请求均限制 HTTPS、禁止重定向、15 秒超时和 8192 字节对象；404 表示尚未收到，不等于授权成功。

接收端通过 `from_string_for_import` / `S3JoiningEnrollment.forImport` 在发申请前捕获本机 S3 设置快照。`poll_and_import` / `pollAndImport` 验签、解密、校验目标后，调用本机导入服务，不能把明文 grant 返回给 UI。

- 先写入新的随机凭据引用和空间密钥引用，校验成功后才用原始设置 JSON 做 CAS。单行提交同时保存配置、启用意向、空间/双方身份公钥、密钥版本/引用和本次邀请消费凭证，不修改 LAN 设备或当前空间。
- Windows 在系统凭据库分别保存 AK/SK 和 32 字节空间密钥并读回比较；Harmony 使用 AssetStore 保存 AK/SK，HUKS 保存 AES/HMAC 密钥，通过随机 nonce/challenge 的加解密与 HMAC 对照验证收到的密钥。HUKS 的随机存储 UUID 与逻辑空间 ID 分离，存储引用用 `/v1`，不限制协议中的逻辑 keyVersion。
- 设置记录兼容新增可选 `joinedSpace`，旧四字段记录仍可读。消费凭证含 invitationId、requestBinding、importGeneration，不含邀请秘密、URL 或密钥。整个加入会话固定最初快照，设置被更改后不能重新捕获快照来覆盖新配置。
- 同一邀请、同一请求绑定的重复交付只返回 alreadyImported，不增加代数、不新建密钥、不重新启用已关闭的同步；不同绑定拒绝。同一会话在用户替换目标后重试因快照过期而拒绝。重启后临时握手私钥丢弃，只恢复持久化加入结果，不重放旧邀请。
- CAS 失败仅删除本次暂存引用，保留旧配置/凭据/密钥。提交后旧引用清理失败不回滚成功结果。进程在两步之间退出可能留下无引用密钥；不会被使用，孤儿回收尚未实现。
- 恢复服务校验记录、凭据和空间密钥可用性，缺失或不可用时返回错误，不写入默认配置。Harmony 恢复还执行 HUKS 随机挑战。启动调度与 UI 对该恢复服务的调用仍待装配。

只保存启用意向，不启动云剪贴板收发。S3-05/06/07 完成前，不能把导入成功解释为文本已同步。

## 验证与未完成边界

Rust 和实际 ArkTS 源码消费同一向量，比较请求签名、HMAC 证明、确认码、审批绑定、响应密文/tag/签名及解密结果；覆盖错钥、篡改、URL 注入、过期、目标替换、取消竞争、存储失败、配置变更与重复审批。Rust 还有完整 TLS 引导流程和真实 SQLite 关闭后重新打开；实际 ArkTS 引导流程测试接到导入/恢复服务。主机存储与 HUKS 替身不冒充真机。

`S3RelayNative.test.ets` 包含原生 X25519/AES、RDB CAS、AssetStore 及独立随机引用的 HUKS 导入/恢复/错钥拒绝用例。测试包编译不能代替 HUKS/AssetStore/RDB 真机运行，也不能代替真实桶的跨网络验收。

2026-09-13 自动验证：`pnpm check` 0 错误/警告，`pnpm test` 135 通过，`pnpm build` 通过；Rust fmt/check 与默认测试通过（222 通过；两项系统凭据库用例默认忽略）。本轮另显式执行新增 Windows 凭据库导入/恢复 smoke，1 项通过，并删除其随机合成凭据/密钥，未触碰应用配置。Harmony Local Test 132 通过，应用及 ohosTest 包构建通过；新增原生 HUKS 用例仅编译，尚未在真机执行。固定 Roadmap 不因服务层测试通过而提前完成 UI 装配或 S3-10 真机验收。
