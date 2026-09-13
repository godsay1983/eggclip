# S3-06 transfer engine — implementation status

Updated: 2026-09-13. **S3-06 remains in progress.** The engine described here is not yet called by the application clipboard flow. Saving S3 settings or enrolling a device still does not upload clipboard content.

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

## Storage contract and remaining integration

The current adapters store one versioned, bounded JSON journal under `app_metadata`, using a canonical UUID namespace. Sensitive content is stored as encrypted object wire data. Limits are 16 MiB per journal, 64 queued outgoing events, 2,048 deduplication identities, 100 history items, 256 checkpoints/reserved paths, 64 pending ACKs and 100 receipts. Capacity failure preserves prior state; these are engine safety caps, not tested native storage capacity guarantees.

Before connecting the engine to the application, finish the following within S3-06 (these are integration notes, not additions to the fixed Roadmap):

1. Persist and restore a namespace bound to the S3 target, space, key epoch and local identity. Reuse the existing global item ID/origin sequence allocation; never reset it on a settings change.
2. Persist the identities approved by the owner and supply them from trusted local membership records, never from downloaded object fields. Joined clients already receive the owner's identity, but the owner-side transfer roster still needs wiring.
3. Connect the local clipboard/paste event and received-content repository through an explicit application service; restore credentials/root references safely, report operation results and prevent stale configuration work from committing to a replacement target. Do not introduce LAN/S3 duplicate broadcast implicitly.
4. Validate native RDB journal size and memory cost before enabling production capture. Partition storage if required. The current adapter has not proved a 16 MiB RDB read on a real device.

Automatic polling, lifecycle/foreground cancellation, backoff and live-versus-catch-up clipboard policy belong to S3-07. Membership/epoch rotation and expired-object/journal cleanup belong to S3-08. An expired item at the queue head currently returns `expired` and remains queued; automatic cleanup is not implemented. The caller supplies an operation-start clock; production scheduling must recheck deadlines and target generation across asynchronous work.

## Verification boundary

Rust tests exercise actual SQLite close/reopen and compare-and-set writes, encrypted A→B transfer, ambiguous PUT retry, offline queuing, duplicate origins, wrong identity and missing events. Host tests transpile and exercise the actual ArkTS engine with synthetic crypto identities and an in-memory conditional object store; they cover concurrent enqueue, caller input mutation, persistence failure and competing index updates. This is not a real S3 service or cross-device result.

HarmonyOS LocalTest verifies journal CAS and fail-closed loading. `S3RelayNative` adds `relay_journal_rdb_reopens_and_rejects_stale_commit`, using a random namespace and deleting only its own synthetic row. The device suite must be run on hardware; compilation alone does not prove RDB/HUKS behavior. True cross-platform/native S3 acceptance remains S3-10.
