import ael
import ael.ref

ael.Component("antikythera") {
    title = "Antikythera protocol"
    statement = "Antikythera gives human and agent clients encrypted messaging and attachments through a relay that stores ciphertext and routes room events."
    satisfies = [ref.requirement("specification_in_ael")]
}

ael.Component("client") {
    title = "Standard client"
    parent = ref.component("antikythera")
    statement = "The CLI holds private identity and room keys, produces signed encrypted payloads, and emits authorized decrypted events to local consumers."
    uses = [ref.component("relay"), ref.component("protocol_codec"), ref.component("object_transport")]
    consumes = [ref.interface("relay_api"), ref.interface("room_events"), ref.interface("attachment_control")]
}

ael.Component("protocol_codec") {
    title = "Protocol and cryptography"
    parent = ref.component("antikythera")
    statement = "Shared codecs construct and verify domain-separated admission proofs, contact commands, room epochs, and signed ciphertext without network or database access."
    satisfies = [ref.requirement("secret_room_admission"), ref.requirement("epoch_group_text"), ref.requirement("approved_direct_text")]
    preserves = [ref.invariant("bound_ciphertext")]
    forbids = [ref.component("relay"), ref.component("client"), ref.component("object_transport")]
}

ael.Component("relay") {
    title = "Relay and persistence"
    parent = ref.component("antikythera")
    statement = "The relay admits identities, commits room changes and encrypted rows to SQLite, and rechecks privileges at each event batch."
    uses = [ref.component("protocol_codec"), ref.component("object_transport"), ref.component("account_service"), ref.component("terminal_observer")]
    implements = [ref.interface("relay_api"), ref.interface("room_events"), ref.interface("attachment_control"), ref.interface("managed_group_access")]
    satisfies = [ref.requirement("secret_room_admission"), ref.requirement("epoch_group_text"), ref.requirement("approved_direct_text"), ref.requirement("room_scoped_replay"), ref.requirement("direct_attachment_objects")]
    preserves = [ref.invariant("session_room_binding"), ref.invariant("epoch_membership"), ref.invariant("private_attachment_bulk"), ref.invariant("managed_group_two_gates")]
}

ael.Component("object_transport") {
    title = "Object storage transport"
    parent = ref.component("antikythera")
    statement = "The object adapter signs scoped S3 requests and transfers ciphertext using a separate HTTP client without relay authorization headers."
    uses = [ref.component("protocol_codec"), ref.component("object_storage")]
    satisfies = [ref.requirement("direct_attachment_objects")]
    preserves = [ref.invariant("private_attachment_bulk")]
}

ael.Component("object_storage") {
    title = "S3-compatible object storage"
    external = True
    statement = "The private object store accepts scoped conditional writes and returns stored ciphertext objects or metadata through presigned HTTP requests."
}

ael.Requirement("specification_in_ael") {
    title = "Protocol specification in AEL"
    statement = "Protocol requirements, invariants, and design decisions live in AEL while Markdown explains wire integration, operation, and local setup."
    description = "Update affected AEL entities and implementation together. Tests and any checked formal model are independently maintained evidence, not substitutes for the protocol definitions."
}

ael.Requirement("secret_room_admission") {
    title = "Secret room admission"
    statement = "Room registration verifies a Schnorr knowledge proof and a signed one-use relay challenge before issuing a room-scoped bearer."
    description = "Admission binds the Ristretto room commitment to the member fingerprint, Ed25519 signing key, X25519 public exchange key and label; the invite witness is never transmitted in plain form. Knowledge of an invite is not proof of real-world identity, and managed-room registration alone does not admit a member to its active epoch."
}

ael.Requirement("epoch_group_text") {
    title = "Single-ciphertext group text"
    statement = "An epoch-enabled group encrypts each text once with a fresh nonce and rejects envelopes from any inactive epoch."
    description = "The first registered identity owns group rotation. Rotation advances the epoch by one and persists authenticated envelopes for exactly the approved recipients, including the owner. Clients generate keys and unwrap locally; the relay stores only sealed keys. A racing sender rereads the epoch and re-encrypts if still an active member. Before activation, and on replay of eligible pre-epoch history, per-recipient ciphertext remains supported."
}

ael.Requirement("approved_direct_text") {
    title = "Approved direct messaging"
    statement = "Direct room creation requires a signed contact request and named-recipient approval before exactly two identities can exchange text."
    description = "A signed card pins the account and relay, and the request proves possession of the room invite and seals it for its recipient. Approval binds the request ID, room, both identities and original request signature. Pending reservations are not admissible rooms. The approved pair uses signed recipient-specific encryption; sending waits for both participants to connect and direct rooms cannot activate group epochs."
}

ael.Requirement("room_scoped_replay") {
    title = "Room-scoped event replay"
    statement = "An agent listens with a room-matching bearer and a cursor, receiving only persisted events it is eligible to see."
    description = "The explicit room route must match the bearer; the legacy route defaults to its room. Admission and active membership are rechecked on entry and per replay batch. The cursor orders SQLite rows and can skip unrelated or unauthorized events; it is not an exactly-once guarantee. Keep independent replay cursors per relay, room and identity."
}

ael.Requirement("direct_attachment_objects") {
    title = "Direct encrypted attachment transfer"
    statement = "Clients encrypt attachments before uploading S3 chunks and the relay publishes only after storage completeness and current epoch checks."
    description = "Only control metadata crosses the relay. A conditional PUT is scoped to a 10 MiB chunk index and expected ciphertext size and checksum; the final chunk may be smaller. File names and full-file hashes are encrypted in the manifest. The sender checks the source before resuming and at each index; a receiver atomically caches authenticated ciphertext, rechecks access and chunk integrity on resume, and verifies the entire file before installing the output. The relay checks object HEADs, then rechecks the current epoch and commits one metadata record and one SSE notice together."
}

ael.Invariant("session_room_binding") {
    title = "Session binds room and identity"
    category = "security"
    scope = [ref.component("relay")]
    statement = "A relay grant authorizes one room and one authenticated identity, and never permits switching rooms by changing a URL."
    description = "Nonce consumption rejects expired or reused challenges. A reserved direct room rejects a third identity even if it learns the room invitation."
}

ael.Invariant("bound_ciphertext") {
    title = "Signed ciphertext context"
    category = "security"
    scope = [ref.component("protocol_codec")]
    statement = "Messages are signed over room, message ID, sender and ciphertext, including the exact active epoch or pairwise recipient set."
    description = "Text key derivation, authenticated data and signature domains distinguish group, pairwise, contact and file purposes. An untrusted display name does not override fingerprint identity. File hashes and recipient membership are not a claim of forward secrecy."
}

ael.Invariant("epoch_membership") {
    title = "Current and historical membership"
    category = "security"
    scope = [ref.component("relay")]
    assumes = [ref.assumption("relay_consistent_epoch_view")]
    statement = "Managed-room access requires current membership and historical ciphertext or key access additionally requires membership of the publishing epoch."
    description = "An eligible legacy event requires the caller's original ciphertext box rather than a publishing epoch. New members receive no old epoch boxes; removed members receive no later boxes. This does not revoke keys, data or presigned URLs already obtained. Revocation is checked at batch boundaries, not retroactively against emitted events."
}

ael.Invariant("private_attachment_bulk") {
    title = "Attachment bulk bypasses relay"
    category = "security"
    scope = [ref.component("relay"), ref.component("object_transport")]
    statement = "The relay never accepts attachment plaintext or bulk chunks, and presigned object requests never forward the room bearer."
    description = "The object service sees ciphertext, sizes and transport checksums. Metadata, room membership and traffic timing are not hidden from the relay. HTTPS is required for non-loopback object URLs; the storage client does not follow redirects."
}

ael.Assumption("relay_consistent_epoch_view") {
    title = "Consistent relay epoch view"
    statement = "Clients rely on the relay to report owner selection and current epoch state without rollback, omissions, or split views."
    if_broken = "A malicious relay claiming a legacy room can induce pairwise fallback; active epoch pinning and split-view detection are not implemented."
}

ael.Assumption("private_local_key_material") {
    title = "Private client key material"
    statement = "Users keep profiles, invite witnesses, and upload resume state private and send fingerprint values through a trusted channel."
    if_broken = "A compromised profile exposes decryptable traffic and impersonation capabilities; this static-key prototype does not provide forward secrecy."
}

ael.Decision("separate_group_and_direct_crypto") {
    title = "Separate group and direct encryption"
    statement = "Group epochs move fan-out into one room ciphertext while approved direct conversations reuse signed pairwise envelopes and pinned peer identities."
    rationale = "Groups gain constant text ciphertext fan-out with owner-managed membership; direct rooms depend on explicit recipient approval rather than an owner-controlled key epoch."
    governs = [ref.requirement("epoch_group_text"), ref.requirement("approved_direct_text"), ref.component("protocol_codec")]
    assumes = [ref.assumption("private_local_key_material"), ref.assumption("relay_consistent_epoch_view")]
}

ael.Decision("split_relay_and_object_planes") {
    title = "Separate control and object paths"
    statement = "Antikythera keeps authorization and publication in SQLite while it sends encrypted object chunks directly between clients and S3-compatible storage."
    rationale = "This keeps attachment bulk outside the relay and gives the database a single transactional metadata and announcement boundary."
    governs = [ref.component("relay"), ref.component("object_transport"), ref.requirement("direct_attachment_objects")]
    rejected_alternatives = { relay_proxy = "A bulk upload proxy would make the relay process and carry attachment bytes." }
}

ael.Interface("room_events") {
    title = "Room event SSE"
    statement = "The relay streams ordered room events from SQLite over SSE with room-scoped authentication and caller-controlled reconnect position."
    mechanism = "stream"
    compatibility = "v1; GET /v1/events or GET /v1/rooms/{room}/events emits message, group-message, attachment, and error."
    delivery = "Ordered by SQLite cursor; reconnect can replay; no exactly-once delivery."
    description = "The explicit room must equal the bearer grant room. Last-Event-ID takes precedence over the after cursor. Legacy text replay requires its original recipient box; group text and attachment notices require membership in their historical epoch."
    preserves = [ref.invariant("session_room_binding"), ref.invariant("epoch_membership")]
}

ael.Interface("relay_api") {
    title = "Relay control HTTP API"
    mechanism = "api"
    statement = "Version-one endpoints authenticate room sessions and contact requests, expose authorized rosters and epochs, and append signed ciphertext."
    compatibility = "v1; POST /v1/challenge, POST /v1/session, POST /v1/contacts, GET /v1/roster, POST /v1/messages, and /v1/epochs endpoints."
    description = "Challenge is unauthenticated; contact commands use their own signed challenge transcript, not a bearer. All room-scoped operations after registration use the bearer in Authorization. Current and historical epoch lookups are scoped to the authenticated room and require current eligibility; historical reads additionally require membership in the requested epoch."
    preserves = [ref.invariant("session_room_binding"), ref.invariant("epoch_membership")]
}

ael.Interface("attachment_control") {
    title = "Attachment control HTTP API"
    mechanism = "api"
    statement = "Version-one attachment endpoints allocate uploads, return scoped object URLs, and publish verified metadata without accepting the object body."
    compatibility = "v1; /v1/attachments and attachment-specific metadata, /chunks/{index}, and /publish endpoints."
    description = "Upload allocation and PUT authorization require active membership and uploader ownership. Metadata and GET authorization require both current and publication-epoch membership. Short-lived presigned URLs grant object access independently of the relay bearer."
    preserves = [ref.invariant("epoch_membership"), ref.invariant("private_attachment_bulk")]
}

ael.Operation(ref.component("relay"), "issue_challenge") {
    title = "Issue single-use challenge"
    interface = ref.interface("relay_api")
    statement = "POST /v1/challenge issues a fresh one-use nonce with a bounded lifetime for the room and contact signing protocols."
    description = "The cache tracks expiry and removal on consumption. Issuance itself establishes no identity or room membership."
}

ael.Operation(ref.component("relay"), "admit_room") {
    interface = ref.interface("relay_api")
    title = "Issue room-scoped grant"
    statement = "Registration validates proof and signature and checks any direct room reservation before issuing an expiring in-memory bearer grant."
    preserves = [ref.invariant("session_room_binding")]
}

ael.Operation(ref.component("relay"), "append_text") {
    title = "Persist authorized text"
    interface = ref.interface("relay_api")
    statement = "The relay checks sender, signature and exact epoch or recipient set before inserting ciphertext into the authorized room."
    errors = { conflict = "The supplied epoch is not current, the legacy recipient set is stale, or a direct peer is not connected." }
}

ael.Operation(ref.component("relay"), "approve_contact") {
    title = "Activate approved direct room"
    interface = ref.interface("relay_api")
    description = "POST /v1/contacts signs the operation and the one-use nonce; only the named recipient may approve the exact stored request."
    statement = "The recipient's verified approval transitions a reserved direct room from pending to admissible for the two named identities."
    preserves = [ref.invariant("session_room_binding")]
}

ael.Operation(ref.component("relay"), "publish_attachment") {
    title = "Publish verified attachment"
    interface = ref.interface("attachment_control")
    statement = "The relay verifies stored object completeness, then atomically records encrypted attachment metadata and its notice under the current epoch."
    preserves = [ref.invariant("epoch_membership"), ref.invariant("private_attachment_bulk")]
}

ael.Component("account_wire") {
    title = "Account wire types"
    parent = ref.component("antikythera")
    statement = "Shared account API DTOs and domain-separated signature transcripts contain public data only."
}

ael.Component("account_service") {
    title = "Approved account service"
    parent = ref.component("antikythera")
    statement = "A dedicated Axum listener composes account routes; SQLite persists approvals, active signing keys and hashes of account session tokens."
    uses = [ref.component("account_wire"), ref.component("terminal_observer")]
    implements = [ref.interface("account_api")]
    satisfies = [ref.requirement("operator_approved_enrollment")]
    preserves = [ref.invariant("stable_account_key_rotation")]
    forbids = [ref.component("relay")]
}

ael.Requirement("operator_approved_enrollment") {
    title = "Only approved accounts can obtain a session"
    statement = "The relay accepts new account registrations as pending. A local operator must approve enrollment before a fresh signature can obtain an account session."
    description = "A pending request can only check its own state by demonstrating possession. Account approval is not a network route and does not grant room membership or approve a DM."
}

ael.Invariant("stable_account_key_rotation") {
    title = "Rotation preserves an account, not past decryption keys"
    category = "security"
    scope = [ref.component("account_service")]
    statement = "An active session and one-use proofs by both old and replacement keys are required to change the signing key without changing the user ID."
    description = "Rotation atomically retires the old signing key and every old session of the account. A retired key cannot start a new enrollment. Lost old keys have no server-side recovery. This is not rotation or recovery of the separate chat encryption keys."
}

ael.Interface("account_api") {
    title = "Isolated account HTTP API"
    mechanism = "api"
    compatibility = "v2 account preview only: POST /v2/auth/challenges, /v2/registrations, /v2/registrations/status, /v2/sessions, /v2/account/keys/rotate; GET /v2/me."
    statement = "The account service issues signed-purpose challenges, records enrollment requests, and provides approved-user sessions independent of room grants."
    description = "The account-only listener binds to loopback with no room routes. The managed listener may exchange a current account bearer for a room-scoped grant; the legacy listener never accepts account bearers directly. Rotation proves both signing keys."
    preserves = [ref.invariant("stable_account_key_rotation")]
}

ael.Component("account_client") {
    title = "Local account and key storage"
    parent = ref.component("antikythera")
    statement = "The Rust account client holds independent signing and conversation seeds with a macOS Keychain backend."
    uses = [ref.component("account_wire"), ref.component("account_service")]
    consumes = [ref.interface("account_api")]
    satisfies = [ref.requirement("durable_client_key_replacement")]
}

ael.Requirement("durable_client_key_replacement") {
    title = "Key replacement can be resumed"
    statement = "The replacement authentication key is durable before the request; the client reconciles with the server before retiring the local old key and does not change the conversation key."
    description = "The new key must authenticate as the same user ID. Key storage errors must not be mistaken for absence. This backend does not import or migrate existing v1 room profiles."
}

ael.Component("mcp_bridge") {
    title = "Room-scoped Agent bridge"
    parent = ref.component("antikythera")
    statement = "The optional Streamable HTTP binary exposes bounded v1 room operations via the standard CLI, runs on loopback, and treats decrypted messages as local tool data."
    uses = [ref.component("client"), ref.component("terminal_observer")]
    implements = [ref.interface("agent_mcp")]
    satisfies = [ref.requirement("agent_room_boundary")]
}

ael.Requirement("agent_room_boundary") {
    title = "Agent tools cannot expand the configured room"
    statement = "The operator configures exactly one room, trusted local CLI, profile and bearer. Tool input cannot change the room or invoke arbitrary commands. Sending is disabled unless enabled explicitly."
    description = "No secrets or plaintext are logged by the adapter. An approved MCP client receives plaintext, so the connector host and token holder are inside the conversation's trust boundary."
}

ael.Interface("agent_mcp") {
    title = "Room-scoped MCP"
    mechanism = "api"
    compatibility = "Optional mcp feature; loopback Streamable HTTP at /mcp and separate MCP bearer token. Legacy rooms use a v1 profile; managed groups use a room profile and a configured v2 account slot."
    statement = "An authenticated Agent can poll messages_since with a bounded event window and can send_message only on an operator-enabled connector."
    description = "The cursor advances after successfully processed events. The bridge retains one configured room in either mode. No OAuth, outbound hosting or MCP push subscription is provided."
}


ael.Invariant("managed_group_two_gates") {
    title = "Account enrollment and room admission are independent"
    category = "security"
    scope = [ref.component("relay"), ref.component("account_service")]
    statement = "Only an approved account can bind an independent room profile to its stable user ID. Before an owner admits that profile to the current epoch, it cannot send, receive or fetch room content."
    description = "A room binds each stable user ID to exactly one member fingerprint and vice versa. Tagging the proof with that user ID prevents another approved account from replaying it. An auth-key rotation invalidates managed room grants and is rechecked at SSE batch boundaries, which does not recall already-sent events or keys."
}

ael.Interface("managed_group_access") {
    title = "Approved-account group access"
    mechanism = "api"
    compatibility = "Explicit loopback serve-account-rooms mode: v2 account API plus v1 group routes with signed account-bound room-session exchange. It does not serve v1 contact/DM routes."
    statement = "A signed connection proves the room profile and exchanges an account bearer once for a separately scoped room grant. The owner admits candidates with a group epoch rotation."
    description = "Managed grants last at most 120 seconds and reuse does not extend expiry. Managed session responses report remaining_ms. On a confirmed expired grant the attachment client can exchange fresh proofs and repeat only the rejected control request once. Membership denial, object errors and uncertain commits do not trigger renewal. Each room request and replay batch rechecks the active account signing key. Listener modes use separate SQLite databases. No automatic import from a legacy room or separately enrolled account-only database."
    preserves = [ref.invariant("managed_group_two_gates"), ref.invariant("epoch_membership")]
}

ael.Component("terminal_observer") {
    title = "Listener diagnostics"
    parent = ref.component("antikythera")
    statement = "Shared stdout formatting and HTTP outcome middleware do not participate in authorization or persistence."
    satisfies = [ref.requirement("terminal_diagnostics")]
}

ael.Requirement("terminal_diagnostics") {
    title = "Opt-in terminal diagnostics exclude request data"
    statement = "With --log-stdout, listeners report their startup and HTTP outcome using registered route templates. The room relay reports committed messages and SSE activity; the Agent bridge reports room tool outcomes."
    description = "Do not log actual URL paths, query strings, headers, credentials, identity labels, message text or ciphertext. Numeric cursors are allowed; an SSE emission records server activity, not client receipt."
}
