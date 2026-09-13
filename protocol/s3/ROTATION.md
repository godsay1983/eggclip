# S3 成员移除与密钥补领 v1

本协议扩展 S3-08，不修改 LAN 协议或 event/index/ack 格式。实现仍限定每空间最多五台设备（含管理电脑）。管理电脑可移除其他成员；成员端不能移除管理电脑或替空间管理成员。

## 移除的提交边界

Windows 创建随机 256 位新根密钥，写安全凭据库并逐字节读回验证。SQLite 同一事务递增 owner.keyVersion 和设置 generation，写 revoked 墓碑，将保留成员复制到新版本命名空间并替换根引用。失败回滚且不释放名额；旧 generation 的邀请批准和在途传输失效。owner 元数据缺少 keyVersion 时按 1 兼容。

命令绑定用户确认时的 spaceId、keyVersion、deviceId，拒绝陈旧确认及移除本机。成功表示本机已提交；云端发布可能尚未完成，下一次同步自动重试。新版本最多仍为五台，移除后可以生成新邀请加入新设备。

旧根引用、旧命名空间的加密记录暂时保留，但不再参与传输；不会把旧待发事件重新加密自动发送。当前收发面板只展示新版本记录。物理清理及保留期限验收仍属于未完成的 S3-08；不能据此宣称已彻底删除旧数据。

## 签名版本入口

`spaces/{spaceId}/head.json` 使用 [成员表](MEMBERSHIP.md) 完整格式及所有者签名，指向当前 keyVersion。所有者先条件发布新版本 members.json，再条件发布 head；重试使用同一成员 revision。公开字段只有空间、成员标识、公钥和版本。

加入端固定初次加入的所有者 Ed25519 公钥验证 head。持久化最高 keyVersion/revision；低版本、同版本分叉和同 keyVersion 删成员均拒绝。head 检查在每轮上传和接收之前执行。更高版本未包含本机即 revoked；仍包含本机则先补领根密钥，不使用旧版本收发。

head 的本机 checkpoint 以公开配置、空间、本机身份及规范化 keyVersion=1 的 namespace 隔离，跨密钥版本仍保留防回滚记录。首次没有 head 可兼容旧端；一旦观察到签名 head，后续缺失不会退回旧模式。

Harmony 的成员展示独立读取并验签已缓存的最新 head，不必等待对应根补领完成；此名单只用于显示，不注入旧 epoch 的收发/解密上下文。已知被移除或需要补领时，本地状态刷新不能覆盖撤销/等待状态，发送暂停但允许同步重试。后台刷新标识包含成员名单，纯成员变化也必须通知已挂载页面。

## 离线保留设备补领

1. 保留设备看到更高 head 后，从本机安全存储恢复/创建随机 X25519 私钥。Windows 使用系统凭据库，Harmony 使用 DEVICE_UNLOCKED、NEVER 同步的 AssetStore SECRET。私钥不写 RDB/SQLite，不使用旧共享根派生。
2. 设备用长期 Ed25519 身份签署目标 epoch 绑定的 recovery registration，条件写入 `spaces/{spaceId}/v{keyVersion}/recovery/{deviceId}.json`。
3. 管理电脑只为当前名单中的设备验签并交付。使用随机临时 X25519 密钥及随机 96 位 nonce 将新根 AEAD 加密到该设备的恢复公钥；密文再用管理电脑身份签名。密文先本机持久化，再不可变创建至 `spaces/{spaceId}/v{keyVersion}/keys/{deviceId}/{recipientKey}.json`，歧义失败重试复用相同字节。
4. 加入端验证固定所有者、空间、epoch、本机 ID 和恢复公钥后解密，写新安全引用并进行完整读回验证，最后 CAS 提交设置。失败不选择新引用，清理未提交引用。Harmony 使用 HUKS AES/HMAC 读回；随后新一轮再次验证成员表才收发。

离线设备可以直接领取最新 epoch，不必依次领取所有中间根。尚无交付包时显示“等待新空间密钥”；须让升级后的管理电脑在线且启用 S3 同步。包已发布后无需管理电脑常驻。所有保留设备须升级至支持本协议的版本；旧客户端不会自动补领。

## 编码及密码约定

JSON 字段由 [rotation.schema.json](rotation.schema.json) 固定，拒绝未知字段，单个 head/registration/packet 上限 4096 字节。base64url 无填充、规范编码；ID 为小写规范 UUID，keyVersion 为正 u32。

- registration 签名明文：JSON 数组 `["eggclip-relay-recovery-v1",spaceId,keyVersion,deviceId,recipientKey]`。
- packet AAD：JSON 数组 `["eggclip-relay-key-v1",spaceId,keyVersion,ownerId,deviceId,recipientKey,ephemeralKey,nonce]`。
- X25519 共享秘密拒绝全零；HKDF-SHA-256 的 salt 为 SHA256(AAD UTF-8)，info 为 ASCII `EggClip S3 rotation delivery v1`，输出 32 字节。
- AES-256-GCM 明文为 32 字节根的 43 字符 base64url 编码；body 解码后 43 字节，tag 为 16 字节。
- packet 签名明文：JSON 数组 `["eggclip-relay-key-signature-v1",AAD字符串,body,tag]`。

共享测试向量 `protocol/test-vectors/s3/rotation.json` 由独立 Node 生成器提供，仅含合成测试密钥；Rust 和实际 ArkTS 实现均消费。覆盖逐字节签名/密文互通、撤销、错钥/篡改/回滚、离线登记、缺包等待及持久化失败重试。

## 不承诺的撤销能力

新根从不由旧共享根加密交付，被移除设备不能解密后续新 epoch 内容。但共用 AK/SK 的设备仍可能访问、隐藏、删除或回放桶对象，S3 ETag 不是身份认证。应用无中心服务，不能保证最新 head 的可见性或阻止恶意持凭据者造成拒绝服务；完整存储访问撤销还须在服务商处轮换共享凭据或撤销独立凭据。
