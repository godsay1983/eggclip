# S3 加密对象 v1（S3-05）

本契约独立于 LAN WebSocket v1。`relayVersion=1`，使用 [schema](objects.schema.json)、[同组向量](../test-vectors/s3/objects.json)。只实现编码、认证、加密和校验；网络 outbox/数据库事务归 S3-06，自动收发策略归 S3-07，成员签名管理归 S3-08。当前不会上传剪贴板正文。

## 编码和大小

所有 JSON 为 UTF-8、无 BOM、无空白的紧凑编码，字段顺序固定为下面列出的顺序（嵌套对象同样固定）。只接受十进制整数，不接受 `2.0`、指数、重复/多余字段、非规范转义及未知版本。接收端解析后按契约重新序列化并逐字节比较；签名并不依赖 JSON 通用排序库。

- 外层字段：`header, nonce, body, tag, signature`。
- header：`relayVersion, kind, spaceId, keyVersion, deviceId, objectId, revision, createdAt, expiresAt`。
- UUID 为小写带连字符格式；keyVersion 为 1..2^32−1；revision/序号为 1..2^53−1，避免 ArkTS 数字精度损失。
- 时间为 UTC 毫秒，`1 ≤ createdAt ≤ 253402214399000`，`expiresAt = createdAt + 86400000`。接收时已过期拒绝；比本机时间快超过五分钟拒绝。不能据此把历史判为实时。
- Base64url 无填充，须解码后重编码一致。nonce 12 字节、tag 16 字节、签名 64 字节、HMAC 32 字节。
- 整个对象最多 512 KiB，解密后 payload 最多 360000 字节；text/plain 解码后 1..262144 字节，必须是有效 UTF-8（不做 Unicode、换行或空白归一化）。正文放在加密 payload 的 `textBase64`，避免 JSON 控制字符转义使合法 256 KiB 文本超出传输上限。
- schema 检查结构；生命周期等式、UTF-8、Base64url 规范、索引排序/分页、认证、回滚等由双端运行时额外检查。

## 对象位置与身份

路径相对于已验证的配置 prefix，不接受对象内传入的任意路径：

| kind | objectId | revision | 相对路径（省略 `spaces/<spaceId>/v<keyVersion>/devices/<deviceId>/`） |
| --- | --- | --- | --- |
| event | 原不可变事件 UUID | originSeq | `events/<revision>-<objectId>.json` |
| index | 无前导零的页号 | 该页单调递增版本 | `indexes/<objectId>.json` |
| ack | 已接收事件的来源设备 UUID | 该接收者 ACK 单调版本 | `acks/<objectId>.json` |

每个对象只由 header.deviceId 的设备签名。调用者必须从本机可信成员快照提供 `kind/spaceId/keyVersion/deviceId/objectId/identity`；下载对象不能自带一个公钥并让接收者信任。必须精确匹配当前授权 keyVersion，已撤销成员不能作为上下文。事件路径的序号还必须与索引条目一致（S3-06 提交门禁）；不同 eventId 使用相同 originDeviceId + originSeq 是冲突，不应当作两个正常事件。索引只是对象位置来源，不是信任根。

## 密钥派生、AAD 与签名

HUKS 不导出空间根密钥 K，使用其 HMAC 能力计算：

```text
context = "EggClip S3 root v1\n" + spaceId + "\n" + keyVersion + "\n"
seed = HMAC-SHA256(K, UTF8(context))
key = HKDF-SHA256(ikm=seed, salt=UTF8("EggClip S3 HKDF v1"), info=UTF8(purpose), L=32)
purpose(cipher) = "cipher/" + kind + "/" + deviceId
purpose(content) = "content"
contentMac = HMAC-SHA256(contentKey, UTF8("EggClip S3 content v1\n") || rawTextBytes)
```

如此事件、索引、ACK、不同发送者的 AEAD 密钥域分离；内容 HMAC 在同空间/密钥版本的不同设备间一致。只有短期派生密钥进入加解密服务，HUKS 根密钥保持不可导出。派生缓冲区用后清零；托管语言中的字符串不能保证物理内存擦除，不得缓存或记录正文。

AAD 是以下逐行 ASCII（每行末尾均有 LF，包括最后一行），不包含 Base64url 外的非 ASCII 字符：

```text
EggClip S3 object v1
1
kind
spaceId
keyVersion
deviceId
objectId
revision
createdAt
expiresAt
```

AES-256-GCM 加密紧凑 payload JSON。每个**新对象版本**使用系统 CSPRNG 的新 12 字节 nonce；失败重传必须使用 outbox 已保存的原始对象字节，不能重新加密后沿用相同 revision。只在测试向量中使用固定 nonce。

Ed25519 签名输入：`AAD || nonceBase64url || LF || bodyBase64url || LF || tagBase64url || LF`。先用本机可信身份验证签名，再解密与验证 payload；不能把共享空间密钥持有者等同于任意设备签名者。签名/AAD 同时绑定整个作用域、事件序号及 nonce/密文/tag。普通日志只允许错误分类，不输出对象、正文、摘要或密钥。SigV4 的 SHA-256 仅计算加密对象字节。

## 事件、索引和 ACK 内容

eventData 固定字段：`contentType, textBase64, contentMac, hlcWall, hlcCounter`。contentType 只能 text/plain；header.objectId 是 itemId，deviceId 是 originDeviceId，revision 是 originSeq；事件 createdAt 使用 HLC wall，hlcWall 必须与之相同，hlcCounter 是 0..2^32−1。这些时间仅用于稳定排序/保留，不能自行决定覆盖剪贴板。

indexData 固定字段 `entries`；每项固定字段 `seq, eventId, createdAt, expiresAt`。第 `floor((seq−1)/128)` 页负责这些序号，最多 128 项，seq 严格递增，eventId 页内唯一。条目时间满足相同 24 小时规则且不得晚于索引生成时间。允许空页以及清理过期条目后的缺口，但缺口不代表内容已接收。

- 先持久化 outbox，PUT 不可变事件（条件 `If-None-Match: *`），再更新所属页（首次 `If-None-Match: *`，之后 `If-Match: ETag`）。禁止无条件覆盖；冲突时重读认证后合并自己的页，不把 ETag 作为安全摘要。
- LIST 分页只发现页号；每页有独立版本检查。每轮请求量/页数必须有界，续扫位置在 S3-06 实现。新设备无已知页时不能证明服务端没有隐瞒历史。
- 读不到索引中的事件、验证失败或提交失败，不能推进该条接收进度。

ackData 固定字段 `fromSeq, throughSeq`，两者为安全整数且 `1 ≤ fromSeq ≤ throughSeq`；header.deviceId 是接收者，objectId 是来源设备，二者不同。

- ACK 只声明闭区间内每个事件已经验证并**持久化提交**，不表示系统剪贴板已写入，也不表示 fromSeq 之前的事件已接收。过期窗口前的缺口不得伪造为 ACK；接收者可从本次可用窗口的新区间开始。
- 来源端只接受 `throughSeq ≤ 本机已发布序号`，并拒绝 throughSeq 比上一次已接受值更小的回执。当前区间以外的条目不能因这个 ACK 显示“已接收”。之前已确认的收据保留在本地（S3-06）。
- ACK 也要经过下面的版本检查；上传成功只是“已上传中转”，不能替代接收设备的 ACK。

## 回滚与提交契约

对认证并解密成功的对象使用 `next_checkpoint / nextCheckpoint` 检查本机 checkpoint `{path, revision, signature}`：路径不同/版本更低拒绝；同版本不同签名拒绝；同版本同签名是幂等重传；更高版本允许。空间/epoch 不匹配在此前就被拒绝。

检查函数无持久化副作用。S3-06 必须把数据、去重身份、游标、checkpoint 放在同一提交事务中，事务成功后才生成 ACK；失败不能先写 checkpoint。对 event 还须有 `(spaceId, originDeviceId, originSeq)` 唯一索引与 itemId 内容绑定，不能只依赖对象路径。

回滚防护仅对本机已知进度有效，不能阻止对象被删除、阻止服务端隐藏更新或证明首次启动的数据完整性。客户端重新安装丢失 checkpoint 后需要重新建立基线，不能声称服务器可信。

## 兼容与验证

当前尚未发布 S3 正文对象，v1 的新对象格式不改变旧 LAN 帧或 S3 设置/加入格式。未来不兼容修改必须提升 relayVersion；不得静默猜测。测试使用 `scripts/generate-s3-object-vectors.mjs` 的公开合成根密钥与独立 Node 密码实现，Rust 和实际 ArkTS 同时消费生成 JSON，分别精确生成/验证三种对象。

自动化覆盖正常加密/解密、Unicode/控制字符、错钥、身份/目标/epoch 替换、nonce/密文/tag/签名篡改、未知版本、重复字段、超限、过期/未来时间、页号/排序/重复条目、索引回滚/等版本分叉和 ACK 回退/超额声明。HUKS 原生派生/解密用例须另在真实设备运行，主机替身不代替真机。S3-10 真机、真实桶和稳定性验收仍待完成。

2026-09-13 开发验证：Rust 格式/编译检查通过，230 项测试通过、2 项原生用例默认忽略；桌面 Svelte 检查无错误/警告，153 项测试通过，生产构建通过；Harmony LocalTest 135 项通过，HAP 与 ohosTest 测试包构建通过，仍有平台能力与异常处理警告。新 HUKS 对象向量用例尚未在真实设备执行；不宣称真实桶收发已通过。
