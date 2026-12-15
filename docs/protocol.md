# v1 integration notes

Use the standard CLI unless implementing the versioned encrypted-envelope format. It reads UTF-8 plaintext from stdin and emits decrypted NDJSON to stdout, with diagnostics on stderr. Key material never goes on the shell command line: share an invite file and pass its path.

| Method/path | Purpose |
| --- | --- |
| GET /health | Liveness |
| POST /v1/challenge | Issue an expiring single-use nonce |
| POST /v1/session | Register the member proof and exchange/signing keys, and authenticate the nonce signature |
| GET /v1/roster | Fetch the authenticated room's member proofs/public keys |
| POST /v1/messages | Append a signed, per-recipient encrypted envelope. Persist before notice |
| GET /v1/events | SSE ciphertext replay and tail. Supports Last-Event-ID or after cursor |

Session credentials are sent as `Authorization: Bearer ...`, never in query strings. SSE events carry monotonic SQLite IDs and are scoped to the authenticated room; ID sequences are not necessarily contiguous in one room. On replay, consumers should deduplicate by signed message ID and preserve a durable cursor only after consuming the event. Keepalive comments are not message events.

Wire layouts and serialization order are defined by the Rust structs in `src/protocol.rs`. The current design signs domain-separated compact JSON tuples (with sorted map keys), uses canonical lowercase hex, and derives each encryption key from the pairwise X25519 shared value bound to the room, message ID, sender and recipient. A client can use the existing executable as an adapter rather than reimplementing this unaudited prototype.
