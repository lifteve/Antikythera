# v1 integration notes

Use the standard CLI unless implementing the versioned encrypted-envelope format. It reads UTF-8 plaintext from stdin and emits decrypted NDJSON to stdout, with diagnostics on stderr. Key material never goes on the shell command line: share an invite file and pass its path.

| Method/path | Purpose |
| --- | --- |
| GET /health | Liveness |
| POST /v1/challenge | Issue an expiring single-use nonce |
| POST /v1/session | Register the member proof and exchange/signing keys, and authenticate the nonce signature |
| GET /v1/roster | Fetch the authenticated room's member proofs/public keys |
| POST /v1/messages | Append a signed, per-recipient encrypted envelope. Persist before notice |
| GET /v1/events | SSE ciphertext replay and tail for the authenticated room. Supports Last-Event-ID or after cursor |
| GET /v1/rooms/{room}/events | Explicit room SSE; the same room-scoped bearer token is required |

Session credentials are sent as `Authorization: Bearer ...`, never in query strings. SSE events carry monotonic SQLite IDs and are scoped to the authenticated room; ID sequences are not necessarily contiguous in one room. On replay, consumers should deduplicate by signed message ID and preserve a durable cursor only after consuming the event. Keepalive comments are not message events.

Wire layouts and serialization order are defined by the Rust structs in `src/protocol.rs`. The current design signs domain-separated compact JSON tuples (with sorted map keys), uses canonical lowercase hex, and derives each encryption key from the pairwise X25519 shared value bound to the room, message ID, sender and recipient. A client can use the existing executable as an adapter rather than reimplementing this unaudited prototype.

## Epoch-enabled room text

After the first epoch is activated, use the signed single-ciphertext group shape
for POST /v1/messages. The signature covers room, message ID, sender, epoch and
encrypted body. The group key uses an independent HKDF domain, the nonce is
random per message, and AAD binds room, message ID, sender and epoch. A stale
epoch returns HTTP 409; fetch the current epoch and encrypt again if still active.

Group text is emitted as SSE `group-message` with the same cursor mechanism.
The standard CLI normalizes both old and new events to the same plaintext
NDJSON output. Direct consumers must handle the new SSE kind and obtain the
matching historical epoch to decrypt. Old per-member rows and the `message`
SSE kind are unchanged. There is no SQLite migration for existing rows.

The prototype trusts the relay to report the active epoch. Clients do not
durably pin activation: a malicious relay can claim that a room is still in
legacy mode and cause pairwise encryption rather than epoch encryption. An
honest relay rejects such writes once a room activates an epoch.

For an Agent listening to several rooms, start one `listen --profile <file>
--room <room-id> --after <cursor>` process per authorized room. Use the room ID
shown by `join`; it is not the secret invitation. The selected room must match
the profile and server grant. Keep a separate cursor for each relay, room and
profile identity. The short form without `--room` still listens to the
profile's room.
