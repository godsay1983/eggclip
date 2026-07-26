# Handoff: EggClip 桌面端 1.0.8 配对设备页与双向出站路由修复

## Session Metadata
- Created: 2026-07-26 11:48:22
- Project: D:\Develop\eggclip
- Branch: main
- Session duration: 本轮约 1 小时

## Recent Commits (for context)
  - 5beb554 chore: 升级版本至1.0.8
  - 5beabf3 feat: 实现同步空间双向出站路由与自动目标切换
  - a2cacb3 feat: 可信设备管理支持跨空间复合标识
  - 58a138c feat(desktop): 完成 EggClip 桌面端 Linux 移植，产出 deb 与 AppImage
  - 4fe67f6 chore(release): 升级桌面应用版本至 1.0.7

## Handoff Chain

- **Continues from**: [2026-07-25-133357-eggclip-linux-desktop-port.md](./2026-07-25-133357-eggclip-linux-desktop-port.md)
  - Previous title: EggClip 桌面端 Linux 移植完成，deb/AppImage 已产出
- **Supersedes**: None

> 上一份交接记录 Linux 桌面端移植和产物；本交接补充随后完成的 Windows/HarmonyOS 配对设备页、双向同步路由修复及桌面端 1.0.8。

## Current State Summary

桌面端已提升到 1.0.8，本轮两个阻断问题均已修复并提交。第一，配对失败或历史数据使同一物理设备同时存在于多个同步空间时，设备页不再因 Svelte 重复 key 崩溃，重命名、移除和连接关闭也按 `spaceId + deviceId` 精确作用。第二，旧的 `activeSyncSpaceId` 与新配对在线设备所属空间不一致时，桌面端出站不再出现“鸿蒙到桌面正常、桌面到鸿蒙失败”：新配对会持久化当前空间，旧数据在只有一个认证空间在线时会使用该唯一在线空间，多空间在线时仍拒绝猜测。工作区在创建本交接前无代码修改，只有本交接文件未跟踪。

## Codebase Understanding

## Architecture Overview

- Svelte 页面通过 `desktop/src/lib/stores/shell.ts` 编排状态，再经 `desktop/src/lib/api/shell.ts` 调用 Tauri commands。
- Rust `transport` 保存认证 WebSocket 会话，并以 `(space_id, device_id)` 区分同一物理设备在不同同步空间中的实例。
- SQLite 的 `space_members` 主键语义是 `(space_id, device_id)`；不能把 `device_id` 当成全局唯一的成员记录键。
- 本地剪贴板出站先在目标空间中持久化不可变事件，再通过同空间认证会话广播 `ITEM_LIVE`。
- `activeSyncSpaceId` 是用户选择的同步目标；新配对成功后写入该设置。旧数据目标失效时，只允许唯一在线认证空间作为实时兜底，避免跨空间误发。

## Critical Files

| File | Purpose | Relevance |
|------|---------|-----------|
| `desktop/src/lib/components/devices/DeviceChips.svelte` | 桌面可信设备列表和设备操作 | 使用跨空间复合实例键，操作携带 `spaceId` |
| `desktop/src/lib/stores/shell-state.ts` | 桌面 Shell 状态辅助函数 | 提供 `deviceInstanceKey()` |
| `desktop/src/lib/stores/shell.ts` | 桌面 UI 状态与用户操作编排 | 认证上线后刷新当前空间，设备操作按空间传参 |
| `desktop/src/lib/api/shell.ts` | Tauri command/event 类型化封装 | 重命名和移除接口传递 `spaceId` |
| `desktop/src-tauri/src/pairing/mod.rs` | 同步空间、配对和可信设备领域逻辑 | 设备管理使用 `get_in_space`，覆盖跨空间同 ID 测试 |
| `desktop/src-tauri/src/transport/mod.rs` | 认证会话、实时收发和出站目标选择 | 唯一在线空间兜底、新配对当前空间持久化、按空间断连 |
| `desktop/src-tauri/src/commands.rs` | Tauri command 参数边界 | 可信设备管理 command 接收 `space_id` |
| `docs/MANUAL_REGRESSION.md` | 双端人工回归清单 | 已增加跨空间设备页与双向出站用例 |
| `desktop/package.json` | 前端包版本 | 当前为 1.0.8 |
| `desktop/src-tauri/tauri.conf.json` | Tauri 应用版本 | 当前为 1.0.8 |
| `desktop/src-tauri/Cargo.toml` | Rust crate 版本 | 当前为 1.0.8 |
| `desktop/src-tauri/Cargo.lock` | Rust 锁文件中的本地包版本 | 当前为 1.0.8 |

## Key Patterns Discovered

- 设备成员实例必须用 `spaceId + deviceId` 标识；只用 `deviceId` 会导致 UI keyed-each 冲突和后端操作歧义。
- 认证会话映射也以 `(space_id, device_id)` 为领域身份；移除一个空间中的设备不能断开它在另一空间中的会话。
- 实时出站优先使用已配置且在线的当前空间；配置空间不在线且只有一个认证空间在线时才兜底，多空间时不猜测。
- 新配对写设备、消费邀请和更新 `activeSyncSpaceId` 位于同一数据库事务中，避免部分成功。
- 修改 Rust 后端后必须完全重启 Tauri 进程，Svelte 热更新不能替换已运行的 Rust 二进制。

## Work Completed

## Tasks Finished

- [x] 复现“设置 → 设备”点击无反应，并在 WebView 控制台确认 `each_key_duplicate`。
- [x] 将设备列表和前后端管理接口改为跨空间复合标识。
- [x] 让重命名、移除、空间密钥轮换和会话关闭只作用于指定空间。
- [x] 用实际数据库确认旧当前空间与新配对在线空间错位导致单向同步。
- [x] 新配对成功后持久化对应空间为当前目标。
- [x] 为旧目标数据增加唯一在线认证空间的安全出站兜底。
- [x] 增加跨空间设备管理和出站目标选择的自动化测试。
- [x] 同步既有 TODO、桌面 README 和人工回归清单，没有新增 TODO 项。
- [x] 将桌面端版本统一提升到 1.0.8。

## Files Modified

| File | Changes | Rationale |
|------|---------|-----------|
| `DESKTOP_DEVELOPMENT_TODO.md` | 补充跨空间复合标识和双向出站路由完成说明 | 保持固定 TODO 与实际完成内容一致 |
| `desktop/README.md` | 说明跨空间设备管理和唯一在线空间兜底语义 | 记录用户可见行为 |
| `desktop/src/lib/components/devices/DeviceChips.svelte` | 复合 key、按空间重命名和移除 | 修复设备页渲染崩溃与操作歧义 |
| `desktop/src/lib/shell.test.ts` | 覆盖同设备跨空间 key | 防止重复 key 回归 |
| `desktop/src/lib/stores/shell-state.ts` | 新增 `deviceInstanceKey()` | 统一 UI 实例身份 |
| `desktop/src/lib/stores/shell.ts` | 设备操作传递空间 ID，认证上线刷新当前空间 | 保持 UI 与后端选择一致 |
| `desktop/src/lib/api/shell.ts` | command payload 增加 `spaceId` | 对齐后端接口 |
| `desktop/src/routes/+page.svelte` | 设备回调增加空间 ID | 对齐组件接口 |
| `desktop/src-tauri/src/commands.rs` | 可信设备 command 增加 `space_id` | 保证命令边界无歧义 |
| `desktop/src-tauri/src/pairing/mod.rs` | 按空间管理设备并增加回归测试 | 遵循数据库复合主键语义 |
| `desktop/src-tauri/src/transport/mod.rs` | 按空间断连、出站目标选择、新配对更新当前空间和测试 | 修复两项阻断问题 |
| `docs/MANUAL_REGRESSION.md` | 增加跨空间设备页和双向同步验收项 | 提供真机回归步骤 |
| `desktop/package.json` | 1.0.7 → 1.0.8 | 桌面版本统一 |
| `desktop/src-tauri/tauri.conf.json` | 1.0.7 → 1.0.8 | 桌面版本统一 |
| `desktop/src-tauri/Cargo.toml` | 1.0.7 → 1.0.8 | 桌面版本统一 |
| `desktop/src-tauri/Cargo.lock` | 本地 eggclip 包 1.0.7 → 1.0.8 | 锁文件一致性 |

## Decisions Made

| Decision | Options Considered | Rationale |
|----------|-------------------|-----------|
| 设备实例采用 `spaceId + deviceId` | 继续只用 `deviceId`；清理重复数据；使用复合标识 | 同一设备合法加入多个空间，清理数据会破坏有效成员关系 |
| 后端设备操作显式传入 `spaceId` | 按全局设备 ID 查询；自动选择第一条 | 数据库允许同 ID 跨空间，必须消除歧义 |
| 新配对成功后更新当前空间 | 保留旧目标；创建邀请时提前切换 | 成功事务提交时切换最符合用户预期，失败配对不会改变目标 |
| 旧目标仅在唯一认证空间在线时兜底 | 始终只用旧目标；向所有在线空间广播 | 前者无法恢复旧数据，后者可能跨空间泄露剪贴板 |
| 多个在线空间不自动猜测 | 按最近连接或最近更新空间选择 | 明确失败比误发到错误信任域更安全 |

## Pending Work

## Immediate Next Steps

1. 完全退出并重启桌面端 1.0.8，确保加载新的 Rust 后端，而不只是 Svelte 热更新。
2. 按 `docs/MANUAL_REGRESSION.md` 验证：同设备跨空间时设备页可打开，单张卡片的重命名或移除只影响对应空间。
3. 使用真实 HarmonyOS 设备验证：桌面复制自动到鸿蒙、“发送到 Harmony”成功、Harmony 经 PasteButton 发回桌面仍成功。

## Blockers/Open Questions

- [ ] 没有代码阻塞；两项修复仍需要用户完成 Windows + HarmonyOS 真机人工回归。
- [ ] 若准备发布 1.0.8，需要由用户决定是否构建安装包、创建 tag 或发布版本；当前未自动执行这些动作。

## Deferred Items

- 正式 Windows 安装包、Linux deb/AppImage 的 1.0.8 重打包未执行，因为用户只要求提升版本号和生成交接。
- HarmonyOS 版本未修改，本轮版本提升仅限桌面端。

## Context for Resuming Agent

## Important Context

- 当前分支为 `main`，最近三次提交依次完成跨空间设备管理、双向出站路由和桌面端 1.0.8。
- 创建本交接前 `git status` 为干净；创建后只有本交接文件为未跟踪文件。
- 实际故障不是 WebSocket 单向传输失败，而是桌面端旧 `activeSyncSpaceId` 指向离线旧空间，在线 Harmony 处于新空间。入站按认证会话空间成功，出站按旧目标找不到会话。
- 修复不会清空或迁移用户数据库；旧数据依靠唯一在线空间兜底，新配对则会持久化正确当前空间。
- 设备页旧故障由 Svelte keyed each 使用重复 `device.id` 引发。数据库的合法唯一键是 `(space_id, device_id)`。
- 不要为了消除重复设备卡而删除跨空间成员记录；同一物理设备在不同空间中应分别显示。
- 不要把本机数据库中的邀请、密钥引用、剪贴板正文或完整网络帧写入日志、交接或测试快照。

## Assumptions Made

- 同一物理设备可以合法属于多个同步空间。
- 当前空间表达默认同步目标，但唯一在线认证空间可以安全修复旧版本遗留的失效目标。
- 多个空间同时在线而当前目标不可用时，安全性优先于自动选择。
- 用户将自行执行涉及真实 HarmonyOS 设备和系统剪贴板的最终验收。

## Potential Gotchas

- 仅刷新前端不会加载 Rust 修复，必须结束现有 `eggclip.exe` 后重启。
- 数据库中的 `connection_state` 可能是持久化快照；运行时在线状态以 `authenticated_sessions` 为准。
- 前端设备在线集合目前按设备 ID 聚合用于展示，但设备卡实例和管理操作必须保留空间维度。
- Windows 和 Linux 共享 Rust/Tauri 代码，后续修改出站路由时要保留上一交接中的 Linux 构建兼容性。
- `harmony/build-profile.json5` 可能含本机签名材料；不要在交接、输出或提交中展示其内容。

## Environment State

## Tools/Services Used

- PowerShell、Git、ripgrep。
- pnpm 11.3.0、SvelteKit、Vitest。
- Rust stable MSVC toolchain、Cargo。
- WebView DevTools 用于确认 Svelte `each_key_duplicate`。
- Python `session-handoff` 脚本用于生成和验证本交接。

## Active Processes

- 审计时存在一个来自 `desktop/src-tauri/target/debug/eggclip.exe` 的桌面调试进程。
- 系统中还存在多个 Node/Cargo 进程，可能来自 DevEco Studio、IDE 或其他终端；不要无差别终止。
- 下一次真机验证前建议仅完整退出并重启 EggClip 桌面调试进程。

## Environment Variables

- `PYTHONUTF8`：运行交接脚本时临时设为 UTF-8。
- 本轮桌面构建未要求新增永久环境变量。

## Verification Results

- 设备页修复后：`pnpm check`、`pnpm test`、`pnpm build` 通过；`cargo fmt -- --check`、`cargo check`、`cargo test` 通过，当时 Rust 187 项测试通过。
- 双向出站修复后：`pnpm check`、`pnpm test`、`pnpm build` 通过；`cargo fmt -- --check`、`cargo check`、`cargo test` 通过，Rust 190 项测试通过。
- 版本提升到 1.0.8 后再次运行 `pnpm check` 和 `cargo check`，均通过。
- 各轮 `git diff --check` 均通过；仅有 Windows 工作区 LF/CRLF 转换提示，没有空白错误。

## Related Resources

- [桌面端开发计划](../../DESKTOP_DEVELOPMENT_TODO.md)
- [HarmonyOS 开发计划](../../HARMONY_DEVELOPMENT_TODO.md)
- [手动回归清单](../../docs/MANUAL_REGRESSION.md)
- [最佳实现方案](../../docs/EggClip最佳实现方案.md)
- [桌面端 README](../../desktop/README.md)
- [上一份 Linux 桌面端交接](./2026-07-25-133357-eggclip-linux-desktop-port.md)

---

**Security Reminder**: 本交接不包含剪贴板正文、邀请秘密、密钥、签名材料或完整网络帧。
