# Handoff: EggClip 1.1.1 — expired S3 queues and RDP clipboard echoes

## Session Metadata

- Created: 2026-10-20 21:31:34 +08:00
- Project: D:\Develop\eggclip
- Branch: main
- Scope: fix two reported synchronization defects, bump both versions, create a validated handoff and commit locally.
- Acceptance: automated checks are distinct from physical HarmonyOS and two-PC RDP acceptance.

## Handoff Chain

- **Continues from**: [1.1.0 S3 modes and search](2026-09-13-230506-eggclip-1-1-0-s3-modes-search.md).
- **Supersedes**: that document's current-version and next-action snapshot, not its remaining acceptance gaps.
- Previous HEAD: `f26c152`; implementation commit: `3f2764c fix(sync): recover expired queues and suppress RDP echoes` (26 files). Handoff is a separate local documentation commit; neither is pushed.

## Current State Summary

Both platforms are now **1.1.1**; HarmonyOS versionCode is **10101**, buildVersion unchanged. The preceding implementation fixes an expired S3 outgoing event/ACK blocking later synchronization and repeated Windows clipboard notifications caused by RDP plus EggClip. User requested local commits, not push, publication, tags or another feature phase. Runtime acceptance of these fixes is pending; version promotion and compilation are not user confirmation.

## Codebase Understanding

## Architecture Overview

Desktop uses Svelte/Tauri with Rust clipboard and S3 services. HarmonyOS uses ArkTS stores/services, encrypted local journals, foreground polling and genuine PasteButton authorization. LAN and S3 remain separate selectable modes. S3 is an encrypted immutable-event relay with independent sequence/checkpoint and ACK state, not a shared overwriteable clipboard JSON file.

## Critical Files

| File | Purpose |
|------|---------|
| `desktop/src-tauri/src/clipboard/mod.rs` | Content baseline, sequence suppression, avoiding redundant clipboard writes |
| `desktop/src-tauri/src/sync/relay_journal.rs` | Optional local terminal-expiry IDs and retention |
| `desktop/src-tauri/src/sync/relay_transfer.rs` | Expired-outbox retirement and expired-ACK regeneration |
| `desktop/src-tauri/src/relay/manual.rs` | Upload/download phase isolation and record presentation |
| `harmony/entry/src/main/ets/services/sync/S3Journal.ets` | ArkTS journal compatibility and bounded expiry metadata |
| `harmony/entry/src/main/ets/services/sync/S3TransferService.ets` | Retirement, ACK rebuilding and immutable input snapshot |
| `harmony/entry/src/main/ets/services/sync/S3ManualService.ets` | Receive despite recoverable upload failures |
| `desktop/src/lib/s3-phase-isolation.test.ts` | Host regressions exercising actual ArkTS orchestration |
| `docs/MANUAL_REGRESSION.md` | Pending physical-device and RDP acceptance |
| `protocol/s3/TRANSFER.md` | Local journal migration/downgrade boundary; wire format unchanged |

### Key Patterns Discovered

- Expired outbox[0] formerly aborted the whole pass before download and remained queued for every subsequent poll.
- Expired staged ACKs need regeneration from valid received ranges, not replay with an edited expiry time.
- RDP changes clipboard sequence numbers and can echo after a suppression token is consumed or timed out. A short-lived token alone is insufficient.

## Work Completed

### Tasks Finished

- [x] Both-platform expired-outbox retirement and ACK rebuilding.
- [x] Receive after recoverable upload/network/conflict failures; retain fail-closed identity, revoked, stale and storage errors.
- [x] Distinguish expired terminal records from uploaded/pending records.
- [x] Suppress unchanged consecutive automatic clipboard captures and redundant remote writes.
- [x] Rust and host ArkTS regression coverage.
- [x] README, existing TODO progress paragraphs, S3 design/protocol notes and manual regression checklist updated without adding fixed-Roadmap tasks.
- [x] Desktop package/Tauri/Cargo/lockfile and HarmonyOS metadata bumped to 1.1.1.
- [x] Cross-platform version metadata verified; 1.1.1 signed debug HAP built.

## Files Modified

Beyond the critical files, changes include `desktop/src-tauri/src/sync/relay_transfer_tests.rs`, `desktop/src/lib/s3-objects.test.ts`, `desktop/src/lib/s3-records.test.ts`, `desktop/src/lib/s3-polling.test.ts`, desktop relay translations and HarmonyOS base/zh_CN strings. Version changes are confined to `desktop/package.json`, `desktop/src-tauri/Cargo.toml`, `desktop/src-tauri/Cargo.lock` (own package only), `desktop/src-tauri/tauri.conf.json`, `harmony/AppScope/app.json5` and README.

## Decisions Made

| Decision | Rationale |
|----------|-----------|
| Authenticate expired local entries at original expiresAt minus one before retirement | Preserve integrity without uploading expired content, extending TTL or changing network validation |
| Optional expiredEvents IDs, pruned with retained history | Upgrade journals without reset; no extra plaintext retention |
| Do not advance published sequence/checkpoints on retirement | Never claim unsent content was published |
| One in-memory content baseline | Suppress delayed RDP echoes without persistent plaintext/digest logging |
| Preserve A → B → A and explicit sends | Do not globally blacklist content or prevent intentional resend |
| No global exactly-once claim | Two PCs may initially capture the same RDP copy before relay arrival; this stops ongoing feedback, not all initial races |

## Important Context

- Never silently read HarmonyOS clipboard. Receive remains foreground-only; copying received text requires user action.
- Offline catch-up must not overwrite desktop clipboard. Upload success is not remote ACK.
- `expiredEvents` is local-only. Old journals missing it load normally and migrate on next CAS. Older strict Rust readers may reject upgraded journals. Downgrade is not promised; never reset journals or application data automatically.
- History-disabled mode does not preserve expired bodies. Terminal IDs are bounded and pruned with ordinary history.
- Never log clipboard bodies, invitation secrets, keys or content digests.
- Never stage signing configuration, generated HAPs, caches or credentials.
- User has not verified these two fixes on hardware. Fixed TODO checkboxes were not expanded to claim acceptance.

## Verification

Completed in the preceding implementation turn at 1.1.0:

- Svelte check: 0 errors, 0 warnings; frontend build passed.
- Vitest: 16 files, 247 tests passed, including host-transpiled ArkTS with mocked native adapters.
- Rust fmt/check passed; cargo test: 274 passed, 2 ignored.
- i18n resource checks and 10 i18n tests passed.
- HarmonyOS hvigor test and assembleHap succeeded; compiler warnings remain.

Re-run after version promotion:

- `scripts/verify-release-metadata.ps1`: both 1.1.1 passed.
- `pnpm check`: 0 errors, 0 warnings; `pnpm test`: 247 passed.
- HarmonyOS assembleHap: BUILD SUCCESSFUL. Signed debug HAP: `harmony/entry/build/default/outputs/default/entry-default-signed.hap`; not a published release artifact.
- `pnpm build`: passed; `cargo fmt -- --check` and `cargo check --locked -q`: passed.
- `cargo test --locked -q`: 274 passed, 2 ignored; staged `git diff --check`: passed.

No actual RDP session or HarmonyOS physical-device acceptance was run. No Windows installer or Linux 1.1.1 package was requested/generated.

## Immediate Next Steps

1. User validates HarmonyOS with an expired outgoing event: startup retires it, new PasteButton sends work and desktop messages arrive without clearing data.
2. Test two Windows PCs with RDP clipboard redirection and EggClip: one copy does not cause ongoing resends; verify A → B → A and explicit resend.
3. Diagnose any remaining failure using sanitized status/stage information. Mark manual cases accepted only after user confirmation.

## Pending Work

### Blockers/Open Questions

- Physical-device and RDP acceptance remain outstanding; host tests do not reproduce native clipboard redirection.
- Existing HarmonyOS exception/deprecation/tablet compiler warnings are outside this fix.
- Earlier release-safety checks have known fixture/signing false positives; do not weaken checks or claim the full release gate passed.

### Deferred Items

- Installation, release packaging, submission, publishing and push require separate authorization.
- Earlier S3 bilingual/theme phone/tablet visual acceptance remains tracked in the existing Roadmap.

## Environment State

### Tools/Services Used

- Windows PowerShell, Rust cargo, installed Node 24.22.0 and pnpm 12.11.2.
- Project Node shim requests unavailable 24.21.0. Validation prepended installed 24.22.0 to process-local PATH; no engine/global configuration changed.
- DevEco bundled Node, hvigor and JBR. Initial `devecocli build` failed with `spawn java ENOENT` from daemon environment; direct bundled hvigor `--no-daemon` with JAVA_HOME/DEVECO_SDK_HOME succeeded.
- Skills: session-handoff scaffold/validation; commit-work explicit staging/local logical commits. Earlier deveco-cli guided ArkTS checks before the documented build fallback.

### Active Processes

No application, RDP session or service was intentionally left running for acceptance. All build/test subprocesses launched for this version promotion finished successfully.

### Environment Variables

Process-local names: `PATH`, `JAVA_HOME`, `DEVECO_SDK_HOME`, `PYTHONUTF8`. No secrets recorded.

## Assumptions Made

- A patch increment from 1.1.0 to 1.1.1 matches the user's version-bump request; no SDK, feature scope or publication change is implied.
- Existing configured devices and encrypted journals must survive upgrade without re-pairing or deleting stored data.
- Local unit/build evidence cannot establish native RDP or HarmonyOS device behavior; user acceptance is still required.

## Potential Gotchas

- `harmony/.cache/` generated by checks is deliberately excluded from commits. Removal was blocked; do not retry via another mechanism or claim a clean tree while it exists.
- Local signing profile is untouched and excluded; never print its material section.
- Scaffold ignored the continuation argument; this document supplies the link explicitly.

## Related Resources

- `AGENTS.md`
- `DESKTOP_DEVELOPMENT_TODO.md`
- `HARMONY_DEVELOPMENT_TODO.md`
- `docs/S3中转同步实现方案.md`
- `docs/S3中转同步ROADMAP.md`
- `docs/MANUAL_REGRESSION.md`
- `protocol/s3/TRANSFER.md`
