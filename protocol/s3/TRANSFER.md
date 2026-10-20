# S3-06 transfer engine — implementation status

## 2026-10-20 local recovery correction

No network schema or cryptographic changes. Local journal v1 gains an optional `expiredEvents` list of terminal event IDs (Rust defaults missing lists to empty; ArkTS accepts missing lists). It is bounded by retained history (100 max), pruned with history, and never sent to S3. Old journals migrate on the next CAS without resetting identity, counters, checkpoints or ciphertext. Downgrading to a Rust version that denies this new local field is not supported; do not reset a journal to work around downgrade errors.

Before enqueue/upload, authenticate expired local outbox entries using their original validity boundary solely for local retirement, then remove them atomically. Never republish or refresh expired event lifetimes. They remain `expired`, not `uploaded`, only while history policy retains them; `publishedSeq` must not advance on retirement. Expired ACK publications are authenticated, retired, and regenerated from valid received ranges with a new revision/nonce and normal ETag checks. Reserved revisions and checkpoints are preserved.

Recoverable upload and ACK errors allow receiving to proceed; final status still reports the failure. Storage, stale epoch, identity, signature and revocation failures abort. Desktop automatic clipboard application still requires a fully successful, complete pass; recovery history never overwrites the clipboard. Read-only status does not start network work.

S3-08 now adds [owner-signed membership distribution](MEMBERSHIP.md) before each transfer pass. Upgraded enrolled peers can authenticate one another without routing through the owner. This does not complete rotation, revocation, key recovery or cloud cleanup.

Updated: 2026-09-13. **S3-06/07 transfer and automatic policy implementation is complete.** Desktop copies enqueue automatically in S3 mode; Windows live reception can apply automatically only after catch-up. Harmony stays foreground-only with PasteButton sending and explicit copy. Saving settings/enrolling alone never publishes existing clipboard content. Real device/service acceptance remains S3-10. Wire schema and encryption are unchanged.

## Implemented service boundary

Rust: `sync/relay_transfer.rs`, `sync/relay_journal.rs`, `storage/relay_journal.rs`. HarmonyOS: `services/sync/S3TransferService.ets`, `S3Journal.ets`, `data/repositories/S3JournalRdbRepository.ets`, `services/relay/S3ObjectTransport.ets`.

Both engines use the existing [encrypted object protocol](OBJECTS.md), native S3 conditional-request clients and injectable storage/transport interfaces. They expose explicit bounded operations, not a background scheduler:

| Operation | Durable result |
| --- | --- |
| `enqueue` | Authenticate an already sealed local event; atomically retain its exact ciphertext and origin identity in the outbox. No network request. |
| `uploadOne` / `upload_one` | PUT immutable event, authenticate and merge its index page, persist the signed index bytes and expected ETag, conditionally publish, then remove the outbox entry. |
| `receivePage` / `receive_page` | Authenticate the trusted sender's index and up to eight new events; commit encrypted content and deduplication identity together. Commit the page checkpoint only after all nonexpired entries have been accounted for. |
| `flushAck` / `flush_ack` | Publish a previously persisted encrypted receipt; retain pending bytes on ambiguous network failure. |
| `receiveAck` / `receive_ack` | Verify signature, target, key epoch, known revision and acknowledged range before recording an encrypted receipt. |

An upload response is not a delivery receipt. ACK means durable receipt, not that a user pasted or read the text. ACK ranges do not claim earlier gaps were filled.

## Failure and concurrency rules

- Compare-and-set journal updates retry only stale snapshots, up to eight times. Storage errors do not become an empty journal.
- Retries reuse persisted event/index/ACK bytes. A conditional conflict is accepted only if GET returns identical bytes; otherwise it is not overwritten unconditionally.
- Index conflicts retain the event, discard only the conflicting staged index and reserve a newer revision on the next authenticated merge. A late failed worker must not clear another worker's replacement publication.
- ACK conflicts authenticate the remote revision before dropping the stale queued publication. The next receive pass can prepare a newer ACK. Unchanged acknowledged ranges do not generate new ACK objects while the existing one is valid.
- Receiving the same origin event is idempotent. The same origin sequence or event ID with conflicting identity/signature is rejected.
- A missing event, invalid signature or failed local write cannot advance the page checkpoint or generate an ACK for uncommitted content. Successfully committed earlier events remain available for retry.
- A history limit of zero keeps only the latest encrypted received content and protocol bookkeeping, not an optional history list. There are no clipboard writes in this engine, including during recovery.
- Only a writer may authenticate its own expired index/ACK to renew that same metadata object. Expired received events are not delivered.

## Storage and recovery contract

The current adapters store one versioned, bounded JSON journal under `app_metadata`, using a canonical UUID namespace. Sensitive content is stored as encrypted object wire data. Limits are 16 MiB per journal, 64 queued outgoing events, 2,048 deduplication identities, 100 history items, 256 checkpoints/reserved paths, 64 pending ACKs and 100 receipts. Capacity failure preserves prior state; these are engine safety caps, not tested native storage capacity guarantees.

`relay/transfer_context.rs` and HarmonyOS `S3TransferContext.ets` now derive a stable local namespace from a canonical JSON string array: domain `eggclip-relay-local-scope-v1`, endpoint, region, bucket, prefix, path-style (`"1"`/`"0"`), space ID, decimal key version, device ID and public identity. SHA-256 of those public fields is truncated to 16 bytes with UUID version-8/variant bits. This is a local storage identifier, not an event digest, wire identifier or authorization mechanism. The shared `transfer-scope.json` vector is consumed by Rust and actual-ArkTS host tests. Credentials, vault references and settings generation are excluded; resaving credentials does not reset deduplication, while a different target/space/epoch/identity has a different namespace.

Windows application approval now calls `prepare_delivery_with_member`: the consumed invitation/ciphertext and a local trusted peer record commit in one SQLite transaction before response upload. A failed member write rolls back approval. Retries preserve exact response bytes and do not add another peer. An identity collision or a fifth peer (sixth device including the owner) is refused; the UI distinguishes capacity from network failure. This is the local approved-identity roster, not the signed shared membership/rotation protocol planned for S3-08.

Recovery reads existing owner/joined space state and vault material without creating a replacement space or resetting failed reads. Windows verifies the private seed against the persisted public identity; HarmonyOS `S3TransferNativeFactory` verifies HUKS key availability and signs/verifies a local challenge before constructing native transport, scoped RDB journal and transfer service. Manual homepage services invoke these native APIs. Settings and foreground guards run around network operations and before journal writes. The journal commit checks captured S3/app settings in a short database transaction; stale work cannot commit after a settings change. Already dispatched requests cannot be unsent, but their results cannot switch into a new target namespace.

Older development builds did not persist the owner's approved peer identities. Their approval ledger contains only a binding and encrypted grant, so the application cannot safely infer missing peer keys. Such S3 members need a new invitation once to populate the new owner roster. Do not clear application data or alter existing LAN pairings as a workaround. Normal approvals on this version retain peer identities for recovery.

## S3-06 manual application integration

Both homepages expose a collapsed manual S3 panel. Windows explicitly reads system text; HarmonyOS reads immediately after a successful real PasteButton grant. The service reuses the durable global origin sequence, assigns an immutable event ID and encrypts before enqueue. Local enqueue and network work are separate operations, so an offline upload never blocks the ordinary local clipboard operation. There is no implicit LAN/S3 dual broadcast.

Send queues locally, publishes pending status, then requests one bounded sync pass. Sync uploads up to eight pending events, lists only each pinned peer's index directory (at most 100 keys; truncated lists fail explicitly), reads pages newest first and at most eight unseen events per page, persists verified contents/ACK state and exchanges ACKs. Passes have a 45-second deadline; retry continues idempotently. Upload completion is not a delivery receipt. Received text is decrypted for this dedicated panel and copied only by explicit user action. It does not enter the LAN broadcaster or overwrite the clipboard on catch-up. Owner↔joined-device transfer is supported; arbitrary joined-device↔joined-device trust still needs S3-08 signed membership distribution.

The encrypted received history uses stable event timestamp/device/origin sequence ordering rather than download order. Disabling history retains only the current received event plus encrypted outbox/security checkpoints; limits and retention are applied on manual refresh/send/sync. Seen entries and checkpoints remain independent of display retention. No-history mode can still exchange and acknowledge new text.

HarmonyOS stores the journal in immutable 64 KiB ASCII chunks with a small CAS manifest, avoiding a single 16 MiB cursor row. Staging failure preserves the previous manifest; successful publication with a lost response keeps referenced chunks. Legacy whole-value journals migrate on the next successful write. Host tests cover the 16 MiB boundary, competing writers, failures, reopen, legacy migration and malformed manifests. Real RDB performance/memory acceptance remains S3-10; orphan cleanup after process death belongs to S3-08. No automatic production capture is enabled.

S3-07 schedules bounded receive/encrypted-outbox-retry passes on the desktop native runtime and Harmony ability foreground lifecycle. Pausing or changing configuration invalidates guards; Harmony background/resume uses per-pass epochs and never overlaps two network passes. Local enqueue/status operations do not wait for the network mutex. Shared timing vectors in `../test-vectors/s3/polling.json` cover idle slowdown, capped exponential backoff and bounded jitter. Desktop capture selects S3 instead of automatic LAN broadcast; received writes suppress echoes.

Windows live application is a separate sync policy, not a transport effect. `receive_page_events` returns only newly authenticated, durably committed envelopes and an explicit completeness flag; eight-item partial pages cannot establish catch-up completion. The ephemeral policy resets on startup, errors, configuration/membership changes, clock rollback or gaps exceeding 60 seconds. A candidate must exceed the pre-pass per-origin cursor, fall within the local freshness window and not precede the previous successful pass start or a detected local clipboard change. Only the newest stable-order candidate is retained in memory, and only a complete successful pass can apply it. A final SQLite write transaction checks the settings revision and membership; the Windows OS clipboard lock then protects the sequence comparison and write as one operation. Busy/unknown sequence, stale policy and competing local copies leave records available without replaying an automatic write. Auto-write remains optional; Harmony and Linux S3 reception remain explicit-copy. This does not change event/index/ACK wire contracts.

Membership/epoch rotation and expired-object/journal cleanup belong to S3-08. An expired item at the queue head currently returns `expired` and remains queued; automatic cleanup is not implemented. Deadlines and target generation are rechecked across asynchronous work. An already submitted HTTP request cannot be recalled when the app backgrounds; its late response must not cause another request or local commit from the invalidated pass.

## Verification boundary

Rust tests exercise actual SQLite close/reopen and compare-and-set writes, encrypted A→B transfer, ambiguous PUT retry, offline queuing, duplicate origins, wrong identity and missing events. Host tests transpile and exercise the actual ArkTS engine with synthetic crypto identities and an in-memory conditional object store; they cover concurrent enqueue, caller input mutation, persistence failure and competing index updates. This is not a real S3 service or cross-device result.

HarmonyOS LocalTest verifies journal CAS and fail-closed loading. `S3RelayNative` includes `relay_journal_rdb_reopens_and_rejects_stale_commit`, `relay_journal_rdb_full_capacity_uses_small_rows` and `transfer_namespace_matches_shared_scope_vector_with_native_hash`. Tests use random namespaces and remove only their own synthetic rows/chunks. The device suite must be run on hardware; compilation alone does not prove RDB/HUKS behavior. True cross-platform/native S3 acceptance remains S3-10.
