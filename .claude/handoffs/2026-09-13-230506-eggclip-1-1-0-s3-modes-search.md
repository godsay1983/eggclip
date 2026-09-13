# Handoff: EggClip 1.1.0 双模式、S3 清理、扫码与文本搜索

## Session Metadata

- Created: 2026-09-13 23:05:06 Asia/Shanghai
- Project: D:\Develop\eggclip
- Branch: main
- Base: e1869ef — feat(relay): manage S3 members with secure key rotation
- Scope: 用户批准 S3-08/S3-09、布局调整和本地检索；最后要求双端升为 1.1.0、生成交接并本地提交。没有推送、发布或继续下一阶段的授权。

## Current State Summary

两端版本由 1.0.8 更新为 1.1.0，HarmonyOS versionCode 10100、buildVersion 保持 1。双模式切换、三页分流、分页二维码、本地搜索、主题控件和条件清理一并纳入本次提交。S3-08 已勾选；S3-09 实现与自动验证已推进，手机/平板中英主题视觉复核未完成，保持未勾选；S3-10/11 未完成。用户截图中的桌面设备页“本机存储不可用”根因尚未确定，不能声称已修复。

## Important Context

- 默认选择 S3；缺少配置/加入时不上传。只有选择局域网才启动 LAN；关闭 S3 开关不是自动回退 LAN。
- 模式保存于既有 metadata 的 sync_mode_v1，合法值 s3/lan。缺失默认 S3，损坏失败关闭，不覆盖旧设置。切换停止另一模式网络，保留配对、配置、记录和队列。epoch 拒绝在途旧任务和 off/on 后的结果。
- 首页只有当前方式剪贴板与记录，设备页集中成员/邀请，设置提供共用偏好及所选方式配置。桌面设备仍在设置分类，鸿蒙为设备页签。
- S3 最多五个成员，名单不表示在线。鸿蒙只读名单；管理电脑负责移除/密钥轮换，保留设备自动补领。完整桶权限撤销仍需存储侧轮换凭据。
- 鸿蒙仅前台运行，真实 PasteButton 读取、用户点击复制接收。Windows 在线新消息按策略写剪贴板，catch-up 不覆盖。搜索词不上传、不保存、不进日志。
- 不读取/展示/提交本机签名内容，不清除用户数据库；普通日志不得包含凭据、邀请、密钥或正文。
- 固定 Roadmap 不新增任务；用户要求的模式和检索并入 S3-09，验收不足不提前勾选。

## Codebase Understanding

## Architecture Overview

桌面为 Tauri 2 + Svelte 5；Rust 持有 SQLite、凭据、网络和剪贴板，API/store 负责编排界面。鸿蒙为 ArkTS/ArkUI，EntryAbility 装配生命周期，store 管理状态，service 处理网络和加密。两端独立实现，消费共享向量。

## Critical Files

| 文件 | 用途 |
| --- | --- |
| desktop/src-tauri/src/sync/mode.rs | 模式持久化、epoch、启停 LAN |
| desktop/src-tauri/src/relay/cleanup.rs | 条件删除、持久化游标、退避 |
| desktop/src-tauri/src/relay/qr.rs | 邀请分页与 QR 渲染 |
| desktop/src/lib/components/clipboard/RelayManualCard.svelte | S3 首页/设备显示与搜索 |
| desktop/src/lib/components/settings/RelayEnrollment.svelte | 邀请、分页 QR、主题输入框 |
| desktop/src/lib/s3-refinement.test.ts | 实际 ArkTS 宿主测试、共享 QR 和签名向量 |
| harmony/entry/src/main/ets/store/SyncModeStore.ets | 模式 CAS 与 AppStorage 通知 |
| harmony/entry/src/main/ets/services/relay/S3Cleanup.ets | 鸿蒙条件清理与重试 |
| harmony/entry/src/main/ets/services/relay/S3QrCollector.ets | 有界拼接、混扫/冲突/过期拒绝 |
| harmony/entry/src/main/ets/components/S3EnrollmentCard.ets | 扫描和真实粘贴同行、页面销毁保护 |
| harmony/entry/src/main/ets/utils/ClipboardSearch.ets | 本地字面搜索与命中片段 |
| protocol/s3/REFINEMENT.md | 模式、二维码、清理和兼容说明 |
| docs/MANUAL_REGRESSION.md | 本轮手工验收及未定位错误 |

### Key Patterns Discovered

传输上下文同时检查配置和模式 epoch；只隐藏 UI 不足以隔离网络。ArkUI 页面文字按现有 resourceText 运行时解析，避免语言切换失效。桌面使用真实的 --card/--control/--line/--text/--primary 变量，不引用不存在的主题变量。

## Work Completed

- 双端默认 S3、持久化互斥切换与三页职责分流；保留原配置和数据。
- 本机签名过期对象的 ETag 条件清理、分页游标、失败恢复和独立提示。当前活动索引/ACK、成员头及恢复资料不删除。
- 大尺寸分页邀请二维码、鸿蒙系统扫码、原字符串粘贴兼容；schema 和共享夹具已补齐，身份确认/审批没有削弱。
- 两端 S3/LAN 已加载记录的完整正文搜索，大小写不敏感。长 S3 文本显示命中附近片段，复制仍取原文。
- 桌面按钮/状态留白、分段模式选择、参数与邀请文本框统一暖色圆角。鸿蒙扫描与真实 PasteButton 同行；异步扫码返回不访问已销毁页面。
- 桌面 400px 组件预览已检查，临时预览路由和浏览器标签已删除。
- 五个版本文件与 README 更新：package.json、Cargo.toml、Cargo.lock、tauri.conf.json、AppScope/app.json5。历史评分测试中的旧版本样例保留，不破坏跨版本测试语义。

## Decisions Made

1. 清理只验证签名及精确对象定位，不授权接收过期消息。DELETE 必须匹配 GET 的 ETag；404/412 安全跳过，不降级无条件删除。
2. 每轮最多检查 8 键，LIST 最多 100；失败退避 60 秒，完整扫描间隔 15 分钟。24 小时是有效期，不是准点物理擦除承诺。离线/撤销设备残留需生命周期策略，不能给整个空间设置 24 小时删除。
3. QR 每页最多 900 ASCII 字节，最多 14 页，总邀请最多 12000 字节，部分进度五分钟过期。页组不是认证；拼齐后仍核对确认码并审批。桌面间继续粘贴加入。
4. 搜索仅使用已解密内存视图，不新增明文索引，不查询远端、已清除或未加载的历史，不修改正文与保留策略。

## Validation Results

本轮 1.1.0：版本元数据校验通过；pnpm check 为 0 error/0 warning，pnpm test 为 235/235，pnpm build 通过；devecocli build 成功。cargo fmt -- --check、cargo check --locked -q、cargo test --locked -q 通过，Rust 为 270 passed、2 ignored。

前一轮 hvigor test 与 i18n 门禁通过；Ubuntu 22.04 linux/amd64 Docker 编译并生成 DEB/AppImage。镜像 eggclip-s3-check:local 的产物仍是当时 1.0.8，**不是本次 1.1.0 发布包**。本轮不发布安装包。

release-safety-check.ps1 -SkipI18nCheck 未通过：未修改的 harmony-x25519.test.ts、s3-bootstrap.test.ts 含被门禁匹配的敏感字段名；脚本还扫描到 Git 已忽略的本机签名配置键。未输出签名内容，暂存区无签名配置或生成物。不改弱门禁以伪造通过，正式发布前需处理测试/本机配置扫描范围。

DevEco 编辑器静态检查曾报告依赖声明不匹配（新字段/方法未识别），完整构建通过；不宣称编辑器诊断全清。扫码、PasteButton、HUKS、云物理删除和跨设备验收不能用宿主测试替代。

## Immediate Next Steps

1. 完整重启桌面并覆盖安装鸿蒙，核对新 UI、模式恢复和搜索。按 docs/MANUAL_REGRESSION.md 复测手机/平板、中英/主题、字体放大、分页 QR；满足后勾选 S3-09。
2. 如设备页仍显示“本机存储不可用”，不删配置，定位首次失败阶段：metadata、身份/凭据、journal 或成员读取。新增重新读取入口不是根因修复。先问首页是否也报错、完整重启是否恢复，只收集安全阶段码。
3. 经用户授权后推进 S3-10 真实存储、跨网络、撤销补领、两小时稳定性及请求量验收，再处理 S3-11 生命周期、隐私商店文案和发布门禁。版本提升不等于已可上架。

## Pending Work

- S3-09 手机/平板中英主题真实视觉确认。
- 桌面设备页存储错误待复现与定位，不改库绕过。
- S3-10 / S3-11；Linux 桌面仍需实测，S3 接收手动复制，Windows 私密邀请剪贴板能力不冒称 Linux 支持。
- 未推送、打标签、发布；本次提交不授权继续开发。

## Files Modified

实现提交共 77 个文件，主要为 desktop 与 harmony 的模式/清理/扫码服务、首页/设备/设置组件、双语资源、共享向量和文档。版本改动只涉及应用本身的五个清单/锁记录及 README，不改依赖版本或签名。准确清单使用 git show --stat 查看实现提交。

## Assumptions Made

用户本次“提交”涵盖上一轮已明确开发的未提交变更与 1.1.0 版本更新，不授权推送或发布。默认 S3 也适用于尚无模式记录的旧安装；保留原 LAN 配置可手动切回。

## Potential Gotchas

只刷新前端不会替换旧 Rust 后台，验收须完整重启；不要把浏览器中缺少 Tauri 接口导致的错误当成真机失败。存储不可用截图尚无根因证据。新 QR 有分页格式，旧端须粘贴原邀请；Linux 容器里旧版本号的产物不能当作 1.1.0 包发送给用户。

## Environment State

- Windows PowerShell；Node 24.21.0 / pnpm 12.4.1；本机 Python 3.12.6。
- 鸿蒙使用 devecocli build；签名保持本机忽略，不复制进文档。
- 环境变量名称：JAVA_HOME、DEVECO_SDK_HOME、PYTHONUTF8。不得记录凭据或签名值。
- 用户的 Tauri dev/Vite（127.0.0.1:1420）及模拟器可能仍运行，不停止用户进程。Docker 检查已结束，临时浏览器已关闭；不创建自动化。
- 使用 git diff --cached 与 git diff --cached --check 审查；暂存不含签名、数据库、日志或构建目录。不要因 CRLF 转换提示批量改全仓行尾。

## Related Resources

- docs/S3中转同步ROADMAP.md
- docs/S3中转同步实现方案.md
- DESKTOP_DEVELOPMENT_TODO.md
- HARMONY_DEVELOPMENT_TODO.md
- protocol/s3/qr.schema.json
- protocol/test-vectors/s3/qr.json
- scripts/verify-release-metadata.ps1
- scripts/release-safety-check.ps1

## Commit Record

- 实现与版本：e970361 — feat(relay): prepare 1.1.0 with isolated sync modes and local search。
- 本文件随后独立文档提交；最终文档哈希见 git log。未推送、未创建 tag、未发布安装包。
