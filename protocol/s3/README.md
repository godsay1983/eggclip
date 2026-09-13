# S3 relay configuration contract

Configuration, transport and invitation enrollment are implemented here; see [BOOTSTRAP.md](BOOTSTRAP.md). [OBJECTS.md](OBJECTS.md) defines encrypted events, indexes and ACKs. [TRANSFER.md](TRANSFER.md) describes the integrated transfer/scheduling engine. [MEMBERSHIP.md](MEMBERSHIP.md) defines owner-signed five-device membership distribution; [ROTATION.md](ROTATION.md) defines owner removal and recipient-bound key recovery. [REFINEMENT.md](REFINEMENT.md) specifies mutually exclusive modes, paged QR and authenticated conditional cleanup. Do not upload WebSocket frames or plaintext clipboard content using this module.

S3-02 transport/signing APIs and isolated-test boundaries are described in [TRANSPORT.md](TRANSPORT.md); they do not enable application cloud sync yet.

`config.schema.json` validates structure; both native implementations also enforce semantic rules. Inputs are canonical: do not silently trim whitespace or normalize a path before signing. A settings form can explicitly sanitize user edits before validation.

- `schemaVersion`: exactly 1. Unknown fields, including credential fields, are not part of the DTO.
- `endpoint`: HTTPS root URL, at most 300 ASCII characters, DNS host (labels 1–63 chars, total at most 253) or strict dotted IPv4. Optional numeric port 1–65535, optional single root slash. No userinfo, query, fragment, endpoint path, IPv6, percent encoding or whitespace.
- `region`: 1–64 ASCII alphanumeric/hyphen characters.
- `bucket`: 3–63 lowercase ASCII alphanumeric/dot/hyphen characters, starts and ends alphanumeric. Reject consecutive dots, dot-hyphen boundaries and entirely numeric/dot names. This is a portable supported subset, not every vendor's full bucket-name grammar.
- `prefix`: at most 128 ASCII chars, starts with `eggclip/`, ends with `/`; each additional nonempty segment contains only ASCII alphanumeric, underscore or hyphen. No traversal, empty segments, percent encoding or Unicode.
- `pathStyle`: explicit boolean. Endpoint TLS and vendor capability validation belong to S3-02, not this pure validator.

Error priority: version → endpoint → region → bucket → prefix. Error values contain only these stable codes, never the submitted URL or secrets.

Shared vectors: `../test-vectors/s3/config.json`. Rust tests load the JSON directly; desktop host tests transpile the actual pure ArkTS source and load the same JSON. Host tests do not replace DevEco compilation, HUKS/AssetStore tests or device acceptance.
