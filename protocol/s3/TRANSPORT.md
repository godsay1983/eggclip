# S3 transport boundary (S3-02)

These are infrastructure APIs, not a clipboard upload entry point. Configuration UI, credential storage, invitation consumption and encrypted object validation remain later roadmap tasks. Callers must only pass ciphertext for clipboard objects.

## Implementations

- Rust: `relay/client.rs`, `relay/signing.rs`; reqwest/rustls supplies asynchronous HTTP and certificate verification, sha2/hmac supply SigV4, quick-xml parses LIST responses. No runtime dependency on EggDone.
- Harmony: `S3RelayClient.ets` orchestrates operations; `S3Protocol.ets` implements the independent signing contract; `S3NativeAdapters.ets` supplies NetworkKit, CryptoFramework and XmlPullParser. `HMAC` key import (without `|SHA256`) accepts the variable-length AWS4 seed. No hand-written hash implementation.
- GET, HEAD, PUT, DELETE and bounded ListObjectsV2 page fetch. A caller explicitly passes the next token; the transport does not recursively fetch an unbounded bucket.
- GET supports If-None-Match/304; PUT supports If-Match and If-None-Match. 409/412 return conflict without unconditional fallback or hidden retries. Callers re-read and decide whether a retry remains safe.
- Pre-sign GET/PUT invitation object URLs for 1–300 seconds. These URLs are reusable bearer capabilities until expiry, **not** one-time pairing by themselves. Their consumer validation, approval and persistent one-time consumption belong to S3-04.

## Limits and errors

HTTPS only, standard certificate verification, no automatic redirects, no response caching on Harmony. Connect timeout 5 s; total request deadline 15 s, including body download. Native request resources are released on success, failure and deadline. Rust limits streamed body chunks; Harmony additionally sets NetworkKit `maxLimit`.

Single upload/download limit: 1 MiB of encrypted wire data (not a change to the 256 KiB plaintext product limit). LIST maximum 100 keys per page, token 2,048 printable ASCII characters, key 512 characters. Keys stay inside the configured `eggclip/` prefix; path traversal, empty segments and percent-encoded paths are refused before signing. LIST rejects malformed XML, declarations, duplicate keys, wrong prefixes, missing/repeated continuation tokens and excessive nesting. Unknown metadata fields may be ignored within the bounded response.

Host names and numeric ports are canonicalized consistently; default TLS port is omitted from Host. Virtual-hosted style refuses IP endpoints and dotted bucket names to avoid unsupported TLS host combinations; use path style for those configurations. Other service-specific restrictions are checked during real vendor acceptance.

Stable error categories: invalidInput, crypto, network (including TLS failure), timeout, tooLarge, unauthorized, notFound, conflict, throttled, unavailable, redirect, invalidResponse. No errors include the SDK message, URL, Authorization header, response body or credentials. A 200 response is only transport success; content authentication and recipient ACK are separate later steps.

## Reproducible evidence and remaining acceptance

- `cd desktop; pnpm test`: executes actual ArkTS modules with Node cryptography, strict SAX XML and an isolated loopback HTTP fixture substituting SDK primitives. It checks request signatures at the receiving socket, CRUD/conditions/pagination, deadlines, destruction and error redaction. This is **not** HarmonyOS native networking or cryptography execution.
- `cd desktop/src-tauri; cargo test relay::`: same AWS signing and LIST vectors, plus real reqwest requests to an ephemeral local TLS fixture. The test certificate/key exist only in test memory; the application never disables TLS verification. Covers bad certificates, redirects, oversized declared/chunked bodies and deadline failures.
- `harmony/scripts/test.ps1`: pure ArkTS local tests, with explicit Hypium assertion-result checking. OS-dependent CryptoFramework assertions belong in `src/ohosTest`, not the local SDK mock environment.
- `devecocli build`: Harmony application compilation; the SDK-dependent test case must also be built/run as an instrument test on the device for S3-10.
- No real bucket or user credentials were used. Real provider compatibility, API 23/24 devices, S3 billing, invitation QR readability and foreground recovery remain S3-10 acceptance; this milestone does not mark those as passed.

Shared fixtures: `../test-vectors/s3/signing.json` and `listing.json`. AWS EXAMPLE credentials are public documentation test data, not deployable credentials. Official operations bypass the application prefix restriction only at the internal signer unit-test layer.

2026-09-13 automated checkpoint: Rust 198 tests passed; desktop/ArkTS host 98 tests passed; Hypium local 129 assertions passed. Desktop check/build and Harmony application/ohosTest HAP compilation passed. The `S3RelayNative` device tests were **compiled, not run on a device**. SDK capability warnings remain. No Linux package or real S3 acceptance was claimed.

Sources: [SigV4 header examples](https://docs.aws.amazon.com/AmazonS3/latest/developerguide/sig-v4-header-based-auth.html), [query signing](https://docs.aws.amazon.com/AmazonS3/latest/developerguide/sigv4-query-string-auth.html), [ListObjectsV2](https://docs.aws.amazon.com/AmazonS3/latest/API/API_ListObjectsV2.html). Harmony interface names and compatibility were checked against the installed API 24 SDK declarations and DevEco local CryptoFramework documentation; real API 23 device results are not implied.
