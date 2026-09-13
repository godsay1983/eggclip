# S3 settings and secure persistence

S3-03 added the bilingual setup panel. S3-07 now uses its persisted enable preference for automatic receive and encrypted-outbox retries: desktop process lifetime, Harmony foreground only, also gated by the global sync preference. Disabled/unconfigured clients do not start transfer requests. Storage probes never access the clipboard. Automatic clipboard capture and live-versus-catch-up clipboard writes remain pending; LAN behavior is unchanged.

## Local record and commit boundary

`app_metadata.s3_relay_settings_v1` stores `{ generation, enabled, config, credentialRef }` with optional `joinedSpace` added by the secure enrollment importer. Old four-field records remain valid. `joinedSpace` contains public space/device identities, logical key version, a local secure key reference and an import receipt; never credentials, invitation secrets or grant plaintext. Missing metadata means disabled; malformed data or read errors fail closed and are not replaced with defaults. No table migration is required: both existing metadata tables already support versioned records. Upgrade/reopen behavior is covered with the desktop database and ArkTS service tests.

The input-only AK/SK pair is stored as one immutable JSON secret under a random `eggclip.s3.<uuid>` reference. Windows uses Credential Manager; Harmony uses AssetStore `SECRET`, `DEVICE_UNLOCKED`, `SYNC_TYPE.NEVER`. The alias contains no endpoint or account data. The UI receives only `credentialsConfigured`, never the reference or credentials. Missing/locked credentials are shown as unavailable; old public configuration remains readable and can still be disabled.

Save validates the target and pair, writes a fresh vault revision, reads it back, then commits one metadata row containing the new pointer and incremented generation. Both platforms use metadata compare-and-set; desktop also serializes UI read/save/disable with a process lock. A failed metadata commit removes the new revision and retains the old pointer. An interrupted process or failed vault cleanup can leave an unreferenced local secret; it is never selected or uploaded. Removing the old secret is best-effort after successful metadata commit. This is crash-safe pointer replacement, not a distributed vault/DB transaction or an orphan garbage collector.

Leaving both inputs empty keeps the existing pair only for an identical target. Any endpoint, region, bucket, prefix or addressing change requires the pair again. Unknown fields/corrupt records must not be silently used. Generation protects stale saves and late probe results. In-flight probes keep their original immutable target and credentials; they cannot write to a newly selected target. No ACK or transfer scheduling exists yet.

Disabling increments generation and persists `enabled=false` without requiring readable secrets. It retains configuration, credentials and joined-space receipt; it does not delete cloud objects or change LAN settings. Saving an identical target retains joined-space state; changing the target drops that association, never transfers its space key to another bucket/prefix. The obsolete unreferenced key may remain locally until future orphan cleanup. Enrollment import/restore and duplicate delivery rules are documented in [BOOTSTRAP.md](BOOTSTRAP.md).

## Explicit permission test

Users save first, then test. Unsaved form edits disable the test action. A probe creates only a random `prefix/probes/<uuid>` object using `If-None-Match: *`, checks HEAD/GET (fixed synthetic payload) and one LIST page, then DELETEs that same object. Each request retains the transport's TLS, redirect, 1 MiB and 15-second limits. There are at most five requests, no retries and no clipboard data. A definite rejected PUT is not followed by DELETE; a timeout may have committed remotely, so cleanup is attempted. Failure to clean up has a dedicated safe message. Requests and retained versions can incur storage charges. DELETE does not promise physical deletion of older versions in a versioned bucket.

Success means tested storage permissions, not device receipt or universal S3-provider compatibility. Normal errors never include SDK bodies, signed URLs or credentials. Config changes discard obsolete test results. The UI states that setup is not yet cloud clipboard transfer, and that explicit save is required for this panel.

## Verification

2026-09-13 automated checkpoint: desktop `pnpm check` (0 errors/warnings), `pnpm test` (110), `pnpm build`; Rust fmt/check and 207 default tests (1 explicit vault test ignored by default), plus that Windows vault smoke explicitly run and passed; Hypium 132 Local Test cases; Harmony application and ohosTest HAP builds. `pnpm tauri dev --no-watch` encountered an occupied 1420 port and an existing desktop instance, which were preserved. A temporary Vite server on 1421 returned HTTP 200 and was stopped; this is not native UI acceptance.

- Rust: persistence/reopen, secret-free metadata/DTO, vault-write/readback failure, metadata rollback, target credential separation, stale generation, disable while vault locked, corrupt/read-failing settings, addressing validation, and TLS-fixture probe success/failure/cleanup.
- Actual ArkTS service executed by host Vitest: equivalent save/rollback/restart/CAS and stale in-flight probe cases. The native probe orchestrator also runs against the isolated socket fixture with SDK adapters substituted.
- Desktop UI store: initial read failure must not save defaults, safe error mapping, serialization of operations and current-generation forwarding.
- Hypium Local Test: 3 additional settings-service tests with explicit repository/vault fakes; SDK mocks are not AssetStore evidence.
- Windows synthetic vault smoke explicitly writes, reads and deletes a unique temporary reference. Harmony's `S3RelayNative` device suite contains an equivalent AssetStore case; compiling that suite is not running it.

Real S3 buckets, Harmony AssetStore on phone/tablet, settings layout, process restart with native storage and LAN regression remain S3-10/manual acceptance. Do not provide production credentials or clipboard samples in logs, screenshots, fixtures or reports.
