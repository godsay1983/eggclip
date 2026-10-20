# EggClip（蛋定 Clip）

当前开发版本：桌面端 1.1.1、HarmonyOS 1.1.1（versionCode 10101）。版本号更新不代表 S3 真机与上架验收已全部完成。

2026-10-20 修复：双端 S3 的过期待发消息退出活动队列，不再堵住新消息和接收；开启历史时保留“已过期”终态，按原历史策略清理，不将旧内容改时间重发。桌面自动监听合并连续相同文本通知，接收内容与当前剪贴板相同则不重复写入，减少 RDP 双路径回环；复制 A→B→A 和手动发送保留。覆盖升级即可，无需清数据或重新加入；真机/RDP 验收见手动回归清单。

EggClip 支持自配 S3 加密中转和局域网两种互斥方式。默认选择 S3，未配置/加入前不会上传；已有局域网用户可在“设置 → 同步方式”切回局域网。选择会持久保存，关闭 S3 开关只暂停 S3，不自动回退局域网。切换保留各自配置、记录和待发队列，停止另一方式的后台收发。

首页只保留剪贴板收发与记录；设备页集中空间成员和邀请/加入；设置页放共用偏好及当前方式的配置。S3 和局域网记录都支持本地文本搜索（完整已加载正文、大小写不敏感）。搜索词不保存、不上传；清空输入恢复列表，不搜索已清除或未下载记录。

S3 使用系统安全存储保存 AK/SK。桌面普通复制自动加密上传，托盘中继续运行；Windows 在线新消息按设置自动写剪贴板，启动/故障补齐只进记录。鸿蒙仅前台接收，通过真实 PasteButton 发送、用户点击复制接收；Linux S3 暂不自动写入。已上传不代表对端收到；关闭历史不清除必要的待发队列。范围及进度见 [S3 实现方案](docs/S3中转同步实现方案.md) 和 [固定 Roadmap](docs/S3中转同步ROADMAP.md)。

添加设备：配置电脑在“设置 → 设备”生成邀请，另一台电脑粘贴，鸿蒙在设备页扫描或使用系统粘贴。二维码较长时逐页扫描；仍需核对确认码并批准，不能以扫码替代身份确认。加入端自动安全保存配置与密钥，无需逐台手填 S3。邀请码/二维码请勿公开。详情见 [安全加入契约](protocol/s3/BOOTSTRAP.md)。

空间最多五个有效成员，名单不代表在线。管理电脑在设备页移除成员、轮换密钥并释放名额；保留设备自动补领后恢复收发。完整桶访问撤销仍须轮换存储凭据。云清理只对本机签名、已过期的精确对象执行条件删除，失败自动重试；24 小时有效期不承诺即时物理删除，离线/撤销设备残留需生命周期策略。见 [轮换](protocol/s3/ROTATION.md) 和 [模式、扫码与清理契约](protocol/s3/REFINEMENT.md)。

自动调度：活跃约 2.5 秒，连续空闲约 30 秒，失败 5–60 秒退避。真实设备、云存储、长时间稳定性和布局验收见 [手动回归](docs/MANUAL_REGRESSION.md)。Linux Docker 构建不代替 Linux 桌面运行验收。

已发布的 v1 局域网基线保留，以下 v1 范围不否定新增自配 S3 扩展。

Windows 桌面端和 HarmonyOS 手机/平板均支持简体中文、English 和跟随系统。语言偏好只保存在本机，不进入同步协议，也不会改变剪贴板正文、设备身份、确认码或密钥。

当前已完成局域网邀请配对、应用层认证加密、可信自动重连、纯文本实时同步、历史加密存储和断线补同步。桌面端托盘显示在线设备数并支持暂停/恢复同步；HarmonyOS 使用 PasteButton 发送，网络失败时记录进入待同步状态，连接恢复后自动补发并等待桌面端 `ITEM_ACK`。未认证 POC 仅保留为诊断入口。

最后核对：2026-07-18。

## v1 范围

- Windows 桌面端：开机启动、托盘常驻、自动发现、自动连接和文本自动同步。
- HarmonyOS 手机/平板：前台发现和连接、接收历史、用户点击复制、使用系统 `PasteButton` 发送。
- HarmonyOS 设置页提供可选的 AppGallery 应用内评价入口，并仅在核心剪贴板操作成功后的低频里程碑检查自动请求。
- 仅支持 `text/plain`，单条最大 256 KiB。
- 默认保存最近 50 条且最长 7 天。
- 不使用账号、中心服务器、S3 或公网中继。

## 仓库结构

```text
eggclip/
├─ desktop/                         # Tauri 2 + Svelte 5 + Rust
├─ harmony/                         # HarmonyOS 6 ArkTS/ArkUI
├─ protocol/                        # v1 协议 schema、说明和测试向量
├─ docs/
│  ├─ EggClip最佳实现方案.md
│  └─ icon.png
├─ AGENTS.md
├─ DESKTOP_DEVELOPMENT_TODO.md
└─ HARMONY_DEVELOPMENT_TODO.md
```

## 开发环境

桌面端：

- Node.js 20 或更高版本
- pnpm 10 或更高版本
- Rust stable 1.85 或更高版本
- Windows WebView2 和 Tauri Windows 构建依赖

HarmonyOS 端：

- DevEco Studio
- HarmonyOS SDK `6.1.1(24)`
- JBR、Hvigor
- phone/tablet 模拟器；mDNS、PasteButton 和网络互通最终需要真机

## 桌面端

```powershell
cd D:\Develop\eggclip\desktop
pnpm install
pnpm tauri dev
```

应用启动后默认隐藏，通过系统托盘打开“蛋定 Clip”。

完整检查：

```powershell
pnpm release:check
```

生成 Windows NSIS 内部验收包：

```powershell
pnpm release:bundle
```

发布包生成后，额外指定实际包路径检查归档内是否混入调试产物：

```powershell
.\scripts\release-safety-check.ps1 -PackagePaths <发布包路径>
```

## HarmonyOS 端

使用 DevEco Studio 打开：

```text
D:\Develop\eggclip\harmony
```

命令行检查：

```powershell
cd D:\Develop\eggclip\harmony
$env:JAVA_HOME = 'C:\Program Files\Huawei\DevEco Studio\jbr'
$env:DEVECO_SDK_HOME = 'C:\Program Files\Huawei\DevEco Studio\sdk'
$env:Path = "$env:JAVA_HOME\bin;$env:Path"
& 'C:\Program Files\Huawei\DevEco Studio\tools\hvigor\bin\hvigorw.bat' test --no-daemon
& 'C:\Program Files\Huawei\DevEco Studio\tools\hvigor\bin\hvigorw.bat' assembleHap --no-daemon
```

共享的 `build-profile.json5` 不包含签名材料，因此命令行默认生成未签名 HAP。正式真机或发布构建应在本机/CI 注入签名配置，证书和密码不得提交。

## 语言设置

- Windows：打开“设置 → 常规 → 语言”，选择“跟随系统”“简体中文”或“English”。界面和托盘会立即更新，重启后保持选择。
- HarmonyOS：打开“设置 → 外观 → 语言”选择语言。保存并确认后选择“立即重启”，使应用名称、页面和权限说明统一使用所选语言；选择稍后或系统拒绝重启时，请从系统设置强行停止后重新打开。
- “跟随系统”遇到非简体中文系统语言时回退为 English。
- 程序生成的空间和设备名称会按本机语言显示；用户重命名的内容保持原文。

## 当前验证结果

- 桌面：Svelte 类型检查 0 错误/0 警告、21 个 Vitest 测试、前端构建、Rust fmt/check 和 186 个 Rust 测试通过。
- 国际化：10 个资源门禁测试通过，中英文 key、占位参数、程序生成名称、硬编码界面文案和安全参数扫描通过。
- 桌面：托盘菜单已接入在线数、暂停/恢复、设备管理入口和动态 tooltip，完整交互仍需 Windows 人工回归。
- HarmonyOS：同步、连接管理、stores、首页状态策略和跨端协议向量自动化测试已通过 `hvigorw test`，release 模式未签名 HAP 构建和包安全扫描通过。
- 候选版本：Windows 和 HarmonyOS 元数据已统一提升至 `1.0.6`；现有 `1.0.5` 内部验收包不代表本次候选版本，需要重新打包。Windows 包没有 Authenticode 签名，只能用于内部验收。
- 桌面 POC server 启动时会发布 `_eggclip._tcp.local.` 临时服务；mDNS 只提供候选地址，不代表设备可信。
- 当前手动回归清单包含 Windows 剪贴板隐私标记样本工具和 POC WebSocket 帧探针脚本，D1/H1 手动验收已通过。
- `protocol/README.md`、`protocol/v1.schema.json` 及握手、密码学、同步和错误测试向量已由桌面 Rust 与 HarmonyOS ArkTS 共同消费。
- 发布安全检查在净化的共享 HarmonyOS 构建配置下通过；本机签名配置由忽略提交的本地文件保留，检查过程不展示其内容。

## 发布前收尾

1. 重新生成版本 `1.0.6` 的 Windows 安装器和 HarmonyOS 候选包。
2. 使用正式证书签名并验证 Windows 安装器和 HarmonyOS HAP，再提交对应商店资料。

## 相关文档

- [开发约定](AGENTS.md)
- [最佳实现方案](docs/EggClip最佳实现方案.md)
- [隐私政策](docs/PRIVACY.md)
- [隐私数据清单](docs/PRIVACY_DATA_INVENTORY.md)
- [AppGallery 隐私标签填写清单](docs/APPGALLERY_PRIVACY_LABEL_CHECKLIST.md)
- [AppGallery 隐私政策发布页](docs/privacy/index.html)
- [局域网连接排障](docs/LAN_TROUBLESHOOTING.md)
- [发布、升级与回滚清单](docs/RELEASE.md)
- [双端国际化实现方案](docs/双端国际化实现方案.md)
- [双端国际化 Roadmap](docs/双端国际化ROADMAP.md)
- [应用商店中英文资料](docs/store-assets/APP_STORE_COPY_ZH_EN.md)
- [双端 UI 精简改造 Roadmap](docs/UI_REFINEMENT_ROADMAP.md)
- [桌面端开发计划](DESKTOP_DEVELOPMENT_TODO.md)
- [HarmonyOS 开发计划](HARMONY_DEVELOPMENT_TODO.md)

## 安全提示

- 不要提交 `build-profile.json5` 中的签名 `material`、证书、私钥或密码。
- 不要把真实剪贴板内容、邀请秘密、密钥或摘要写入日志和测试快照。
- 历史提交 `74d9bb1` 曾包含本机签名配置，使用相关材料前应完成轮换，并评估是否重写远端 Git 历史。
