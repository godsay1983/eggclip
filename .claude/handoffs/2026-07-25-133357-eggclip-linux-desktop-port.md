# Handoff: EggClip 桌面端 Linux 移植完成，deb/AppImage 已产出

## Session Metadata
- Created: 2026-07-25 13:33:57
- Project: /persistent/home/caozp/Develop/eggclip
- Branch: main
- Session duration: about 2 hours
- Current versions: desktop `1.0.7`; HarmonyOS `1.0.8` / `10008`（**双端版本已确认独立演进，不再要求对齐**）

### Recent Commits (for context)
  - 4fe67f6 chore(release): 升级桌面应用版本至 1.0.7
  - 5550319 fix(linux): 使用 ksni 替代 libappindicator 修复托盘左键点击
  - d4aa98e feat(desktop): 增加 Linux 剪贴板轮询监听与 Secret Service 密钥存储
  - 2e05f5e chore: 添加应用内评价交接文档并更新版本号
  - 99ba105 feat: 添加HarmonyOS应用内评价功能

## Handoff Chain

- **Continues from**: [2026-07-20-183258-eggclip-appgallery-in-app-review.md](./2026-07-20-183258-eggclip-appgallery-in-app-review.md)
  - Previous title: EggClip HarmonyOS 应用内评价功能完成，待真机验收
- **Supersedes**: None

## Current State Summary

桌面端（Tauri 2 + Rust）已完整移植到 Linux：代码跨平台改造（Windows 专属依赖条件化、Linux Secret Service 私钥存储、Linux 轮询剪贴板监听、Linux 系统语言检测）、ksni 托盘修复左键点击与面板定位，全部已提交（`d4aa98e`、`5550319`、`4fe67f6`）。本机 Deepin 25 上已产出 `EggClip_1.0.7_amd64.deb` 和 `EggClip_1.0.7_amd64.AppImage`，用户实机确认托盘左键开合面板和图标旁定位均正常。工作区干净。**剩余**：Deepin ↔ 鸿蒙真机双向同步联调未做；README/AGENTS.md 的 Linux 文档同步未做；Windows 侧改动未在 Windows 机器上回归验证。

## Codebase Understanding

### Architecture Overview

桌面端原本按"Windows 是 v1 唯一承诺平台"设计，但分层良好，Linux 移植只需四处手术：

1. `Cargo.toml`：`clipboard-win`/`windows-sys` 移入 `[target.'cfg(windows)'.dependencies]`；Linux 下新增 `keyring`（Secret Service）和 `ksni`（托盘）。
2. `secret_store.rs`：新增 `LinuxSecretServiceStore`（keyring crate 走 D-Bus Secret Service），并提供 `platform_secret_store()` 工厂函数，约 20 处原 cfg 二选一调用点统一替换。这是关键修复——原 `UnavailableSecretStore` 会让设备私钥无法持久化，应用直接不可用。
3. `desktop/src-tauri/src/clipboard/mod.rs`：Linux 无系统剪贴板事件，新增 500ms 轮询监听（单个长生命周期 arboard 实例防 X11 线程泄漏、内容摘要去重、沿用远端写入回环抑制）。
4. `desktop/src-tauri/src/tray.rs`：Tauri 的 libappindicator 后端协议层不支持左键事件（tauri-apps/tray-icon#104），Linux 下改用 `ksni` 直连 StatusNotifierItem；面板定位优先取点击瞬间鼠标位置（Deepin 的 SNI 宿主把 Activate 的 x,y 传成 0,0）。

### Critical Files

| File | Purpose | Relevance |
|------|---------|-----------|
| `desktop/src-tauri/src/tray.rs` | 托盘平台拆分：Windows 走 Tauri tray，Linux 走 ksni | 左键 activate、activate_anchor 定位兜底链 |
| `desktop/src-tauri/src/secret_store.rs` | 平台密钥存储 | `platform_secret_store()` 是所有调用点入口 |
| `desktop/src-tauri/src/clipboard/mod.rs` | 剪贴板读写与监听 | Linux 轮询监听 `LINUX_POLL_INTERVAL` |
| `desktop/src-tauri/src/i18n.rs` | 系统语言检测 | Linux 读 `LC_ALL`/`LC_MESSAGES`/`LANG` |
| `desktop/src-tauri/Cargo.toml` | 平台条件依赖 | windows/linux target deps 分离 |
| `desktop/src-tauri/tauri.conf.json` | 打包配置 | `targets: ["nsis"]` 不动，Linux 用 CLI `--bundles` 覆盖 |
| `desktop/package.json` | 新增 `release:bundle:linux` 脚本 | 不依赖 PowerShell 门禁 |
| `scripts/verify-release-metadata.ps1` | 发布门禁 | 已解除双端版本相等硬校验，各端只查内部一致 |
| `desktop/src-tauri/examples/clipboard_marker_sample.rs` | Windows 剪贴板标记诊断工具 | 从 src/bin 移来，避免被 Tauri 打进 Linux 包 |

### Key Patterns Discovered

- Tauri 打包器会把 Cargo 的所有 `[[bin]]` 目标复制进 Linux 安装包（`required-features` 也拦不住，只有移出 `src/bin/` 才有效）。
- linuxdeploy（AppImage 打包）会偶发失败，直接重跑同一命令即可恢复，本 session 遇到两次均是重试成功。
- ksni `StandardItem.activate` 回调要求轻量；本项目菜单动作（show_panel/toggle_sync/emit/exit）都满足。
- ksni `assume_sni_available(true)` + `watcher_offline` 返回 true：自启早于 DE 托盘宿主、宿主重启恢复两个场景都覆盖了。

## Work Completed

### Tasks Finished

- [x] Linux 编译打通：Windows 专属依赖条件化，cargo check/fmt/test（186）全绿。
- [x] Linux Secret Service 私钥存储（keyring crate，纯 Rust crypto 后端，无新 C 依赖）。
- [x] Linux 轮询剪贴板监听（500ms、摘要去重、回环抑制复用）。
- [x] Linux 系统语言检测（POSIX locale 环境变量）。
- [x] deb 打包（8.1 MB，依赖自动声明 webkit2gtk-4.1/gtk-3/ayatana-appindicator3）。
- [x] AppImage 打包（101 MB，内嵌 WebKitGTK）。
- [x] 诊断工具移到 examples/，`docs/MANUAL_REGRESSION.md` 命令同步为 `cargo run --example`。
- [x] ksni 托盘：左键开合面板、右键菜单全项、tooltip、每秒状态刷新、面板图标旁定位（用户实机确认）。
- [x] 桌面端版本提升至 1.0.7（曾短暂升到 1.0.8 试图对齐鸿蒙，用户澄清双端版本独立后改回）。
- [x] 发布门禁脚本改为双端版本独立校验。

### Files Modified

已分散提交到 `d4aa98e`、`5550319`、`4fe67f6`，无未提交改动。

### Decisions Made

| Decision | Options Considered | Rationale |
|----------|-------------------|-----------|
| Linux 私钥存 Secret Service（keyring crate） | 0600 本地文件 | 符合 AGENTS.md「桌面私钥保存到系统凭据库」约定；用户确认 |
| Linux 剪贴板轮询监听 | 保持占位 stub | Linux 无剪贴板事件，轮询是惯例做法；用户要求完整可用 |
| Linux 托盘用 ksni 直连 SNI | 等 Tauri 上游迁移；show_menu_on_left_click 妥协 | 上游 PR 停滞；妥协方案左键仍只是开菜单；clash-verge 已验证此路线 |
| 面板定位用鼠标位置优先 | 信任 SNI Activate x,y | Deepin SNI 宿主传 0,0；点击时指针必在图标上最可靠；Wayland 读不到则退 SNI 坐标，(0,0) 再退主屏右下角 |
| 桌面端独立版本 1.0.7 | 对齐鸿蒙 1.0.8 | **用户明确澄清双端版本独立**；门禁脚本同步改 |
| 打包 deb + AppImage | 只 deb | 用户先要 deb，后追加 AppImage |

## Pending Work

## Immediate Next Steps

1. Deepin ↔ 鸿蒙真机联调：装 1.0.7 deb（或跑 AppImage），与鸿蒙端配对，验证双向同步、回环抑制、断线重连、Secret Service 私钥持久化（重启应用后身份不变）。
2. 文档同步：README.md 第 113 行附近仍是「双端统一 1.0.6」过时描述；AGENTS.md「Windows 是 v1 唯一承诺平台」需补 Linux 支持说明；`docs/MANUAL_REGRESSION.md` 可补 Linux 验收项。
3. Windows 回归：下次在 Windows 机器上跑 `pnpm release:check` 确认 cfg 拆分无回归（本次无法在本机验证 Windows 目标，交叉编译因 rusqlite bundled 需要 MSVC `lib.exe` 而中止）。

### Blockers/Open Questions

- [ ] Wayland 会话下 `cursor_position()` 可能读不到全局指针，面板定位会退到主屏右下角兜底——Deepin 25 若为 Treeland/Wayland 需实机确认（用户当前 X11 下已验证正常）。
- [ ] Secret Service 依赖系统 keyring 守护进程；无守护进程的环境（极简 WM）保存私钥会报 unavailable。
- [ ] H7 发布验收仍未勾选：正式签名、AppGallery 评价真机验证、发布包秘密检查、升级回滚清单。

### Deferred Items

- Windows 交叉编译验证（需 `sudo apt install gcc-mingw-w64-x86-64` 后用 x86_64-pc-windows-gnu 目标，或直接在 Windows 机器回归）。
- `release:check` 中两个 ps1 门禁（check-i18n、release-safety-check）在 Linux 无 pwsh 跑不了；Linux 常态化出包需移植为 Node/pwsh。
- AGENTS.md / README 的 Linux 文档更新（等真机联调通过后一起改更稳妥）。

## Context for Resuming Agent

## Important Context

- **双端版本独立是用户的明确决策**。不要再为了"对齐"去改任何一端的版本号；`verify-release-metadata.ps1` 已按此改好。
- 用户工作流：Windows 机器是主力开发机，本机（Deepin 25）是 Linux 移植/验证环境，仓库路径 `/persistent/home/caozp/Develop/eggclip`（Windows 侧为 `D:\Develop\eggclip`）。
- 本机系统构建依赖已装好：libwebkit2gtk-4.1-dev、libsoup-3.0-dev、libayatana-appindicator3-dev、librsvg2-dev。工具链：cargo 1.93.1、node 24、pnpm 11.9（corepack pin 11.3.0）。无 pwsh、无 mingw。
- Linux 出包命令：`cd desktop && pnpm tauri build --bundles deb,appimage`（或 `pnpm release:bundle:linux` 跑全套检查但不含 ps1 门禁）。
- 产物路径：`desktop/src-tauri/target/release/bundle/{deb,appimage}/`。
- ksni 左键的 press/blur 抑制机制沿用 Windows 设计（PanelState.mark_tray_press / consume_matching_blur），SNI 下两种失焦场景都已覆盖，用户实机确认无异常。

### Assumptions Made

- Deepin DDE 托盘完整支持 StatusNotifierItem（已实机验证成立）。
- 轮询监听下"同一内容再次复制"不会重复触发同步（摘要去重），视为可接受的轮询权衡。
- SNI Activate 的 (0,0) 坐标一律视为无效而非真实左上角点击。

### Potential Gotchas

- 不要给 Linux 构建改 `tauri.conf.json` 的 `targets`——门禁脚本断言它必须恰好是 `["nsis"]`；Linux 目标一律走 CLI `--bundles`。
- 新增 Rust bin 目标会被 Tauri 打进所有平台安装包；诊断工具放 `examples/`。
- `cargo test` 必须在 `desktop/src-tauri/` 下跑，`desktop/` 下没有 Cargo.toml（本 session 两次踩坑）。
- `cargo check --target x86_64-pc-windows-msvc` 在本机不可行（rusqlite bundled 需要 lib.exe）；不要据此判读代码有 Windows 回归。
- ksni 0.3.6 会带入 `pastey` 依赖，属正常。
- AppImage 体积 101 MB 是内嵌 WebKitGTK 的正常结果，不是打包错误。

## Environment State

### Tools/Services Used

- bash on Deepin 25（Debian crimson 系），rustup stable 工具链 + 已加装 `x86_64-pc-windows-msvc` std（交叉 check 未成功但 target 已装）。
- Tauri CLI 经 pnpm dlx（`pnpm tauri`）。
- ksni 0.3.6（blocking feature）、keyring 3.6.3（sync-secret-service + crypto-rust）。

### Active Processes

- None.

### Environment Variables

- 无特别设置（rustup/nvm 默认 PATH）。

## Related Resources

- `AGENTS.md`（桌面端架构边界、安全约定）
- `DESKTOP_DEVELOPMENT_TODO.md`
- `docs/MANUAL_REGRESSION.md`
- 上游依据：tauri-apps/tray-icon#104（Linux 左键不触发）、tauri-apps/tauri#11293（ksni 迁移请求，停滞）
- Previous handoff: [2026-07-20-183258-eggclip-appgallery-in-app-review.md](./2026-07-20-183258-eggclip-appgallery-in-app-review.md)

---

**Security Reminder**: 本 handoff 有意省略签名材料、凭据、剪贴板内容与邀请秘密。`harmony/AppScope/app.json5` 含本机签名配置，只读安全元数据。
