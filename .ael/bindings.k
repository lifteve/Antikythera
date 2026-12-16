import ael.impl
import ael.ref

impl.Bind(ref.component("client")) {
    owns = [impl.glob("src/main.rs"), impl.glob("src/contact_cli.rs"), impl.glob("src/file_cli.rs")]
}
impl.Bind(ref.component("protocol_codec")) {
    owns = [impl.glob("src/protocol.rs"), impl.glob("src/group_text.rs"), impl.glob("src/contact.rs"), impl.glob("src/attachment.rs")]
}
impl.Bind(ref.component("relay")) {
    owns = [impl.glob("src/server.rs"), impl.glob("src/contact_api.rs"), impl.glob("src/file_api.rs"), impl.glob("src/managed_rooms.rs")]
}
impl.Bind(ref.component("object_transport")) {
    owns = [impl.glob("src/objects.rs")]
}

impl.Bind(ref.interface("room_events")) {
    code = [
        impl.symbol("feed_for", "src/server.rs", "Binds the URL room to the authenticated grant before subscription."),
        impl.symbol("read_batch", "src/server.rs", "Filters committed events by current and historical eligibility."),
    ]
    verified_by = [
        impl.file("tests/contact_e2e.py", "Approved direct clients send and subscribe through the explicitly selected room."),
        impl.file("tests/group_text_e2e.py", "New and removed members receive only eligible group events; old eligible ciphertext still replays."),
    ]
}
impl.Bind(ref.requirement("secret_room_admission")) {
    verified_by = [
        impl.symbol("tests::protocol_round_trip_and_tamper", "src/protocol.rs", "rejects bound-key, member-label, room and authentication-challenge changes."),
        impl.file("tests/cli_e2e.py", "Checks authenticated CLI enrollment and authenticated in-room replay against the running relay."),
    ]
}
impl.Bind(ref.requirement("epoch_group_text")) {
    verified_by = [impl.file("tests/group_text_e2e.py", "Inspects single stored ciphertext and checks HTTP 409 followed by re-encryption after rotation.")]
}
impl.Bind(ref.requirement("approved_direct_text")) {
    verified_by = [impl.file("tests/contact_e2e.py", "Exercises pending rejection, both-party approval, two-client sending and third-party denial.")]
}
impl.Bind(ref.requirement("direct_attachment_objects")) {
    verified_by = [impl.file("tests/attachments_e2e.py", "Checks S3 SigV4, interrupted resume, epoch race, corruption, and no plaintext filenames or bytes in SQLite.")]
}
impl.Bind(ref.invariant("session_room_binding")) {
    verified_by = [
        impl.symbol("feed_tests::explicit_room_is_narrower_than_a_room_grant", "src/server.rs", "Checks room matching and mismatch rejection."),
        impl.file("tests/contact_e2e.py", "Exercises stolen invite denial without one of the two approved identities."),
    ]
}
impl.Bind(ref.invariant("bound_ciphertext")) {
    verified_by = [
        impl.symbol("tests::protocol_round_trip_and_tamper", "src/protocol.rs", "checks signatures, recipients and modified encrypted content."),
        impl.symbol("tests::group_ciphertext_epoch_and_tamper", "src/group_text.rs", "checks fresh nonces and rejects changed epoch, sender and ciphertext."),
        impl.symbol("tests::contact_signatures_pin_peer_request_and_room", "src/contact.rs", "checks contact commands and approvals."),
    ]
}
impl.Bind(ref.invariant("epoch_membership")) {
    verified_by = [
        impl.file("tests/group_text_e2e.py", "Checks active text access, denial after removal and newcomer history isolation."),
        impl.file("tests/attachments_e2e.py", "Checks both current and publication-epoch access, including rotation during finalization."),
    ]
}
impl.Bind(ref.invariant("private_attachment_bulk")) {
    verified_by = [impl.file("tests/attachments_e2e.py", "Independent S3 fixture asserts relay bearer absence on object requests and ciphertext-only persistence.")]
}

impl.Bind(ref.component("relay").operation("admit_room")) {
    code = [
        impl.symbol("register", "src/server.rs", "Validates membership proof, challenge signature and direct-room restrictions before issuing a grant."),
        impl.symbol("consume_nonce", "src/server.rs", "Consumes the one-use challenge and rejects expiry or replay."),
    ]
}
impl.Bind(ref.component("relay").operation("append_text")) {
    code = [impl.symbol("send_message", "src/server.rs", "Validates the envelope against current room state under the insertion mutex.")]
}
impl.Bind(ref.component("relay").operation("approve_contact")) {
    code = [
        impl.symbol("accept", "src/contact_api.rs", "Verifies the authorized recipient approves the exact request."),
        impl.symbol("require_room_join", "src/contact_api.rs", "Denies unapproved and third-party direct room registration."),
    ]
}
impl.Bind(ref.component("relay").operation("publish_attachment")) {
    code = [impl.symbol("publish", "src/file_api.rs", "Checks stored chunks and revalidates the epoch inside the transaction.")]
}

impl.Bind(ref.interface("relay_api")) {
    code = [
        impl.symbol("run", "src/server.rs", "Registers the version-one room API routes."),
        impl.symbol("call", "src/contact_api.rs", "Authenticates contact commands without reusing a room bearer."),
        impl.symbol("historical_epoch", "src/file_api.rs", "Enforces current and historical eligibility before issuing sealed epoch data."),
    ]
    verified_by = [
        impl.file("tests/cli_e2e.py", "Covers enrollment, room separation and durable replay through the standard CLI."),
        impl.file("tests/contact_e2e.py", "Covers signed contacts, approved direct send, and denial of pending or third-party room joins."),
        impl.file("tests/group_text_e2e.py", "Covers stale epoch, active membership and historical event visibility."),
    ]
}
impl.Bind(ref.interface("attachment_control")) {
    code = [
        impl.symbol("upload_url", "src/file_api.rs", "Checks uploader grant and returns an object PUT URL, not an upload proxy."),
        impl.symbol("download_url", "src/file_api.rs", "Checks current and publishing epoch membership before issuing a GET URL."),
    ]
    verified_by = [impl.file("tests/attachments_e2e.py", "Exercises resume, direct presigned transfer, publication race and current/historical download gating.")]
}
impl.Bind(ref.component("relay").operation("issue_challenge")) {
    code = [impl.symbol("make_nonce", "src/server.rs", "Issues and caches an expiring one-use challenge.")]
}

impl.Bind(ref.component("account_wire")) {
    owns = [impl.glob("src/lib.rs"), impl.glob("src/account_protocol.rs")]
}
impl.Bind(ref.component("account_service")) {
    owns = [impl.glob("src/account_server.rs"), impl.glob("src/account_store.rs"), impl.glob("src/listener_db.rs")]
}
impl.Bind(ref.interface("account_api")) {
    code = [
        impl.symbol("router", "src/account_server.rs", "Composes the v2-only Axum routes."),
        impl.symbol("approve", "src/account_server.rs", "Provides operator approval without exposing an HTTP endpoint."),
        impl.symbol("transcript", "src/account_protocol.rs", "Binds signature purpose, nonce, key pair and proof role."),
        impl.symbol("rotate", "src/account_server.rs", "Verifies both signatures before rotating the approved account key."),
    ]
    verified_by = [impl.file("src/account_server_test.rs", "Checks approval, authentication, isolation and rotation with real loopback HTTP.")]
}
impl.Bind(ref.invariant("stable_account_key_rotation")) {
    verified_by = [impl.file("src/account_server_test.rs", "Checks atomic rotation, old sessions and signing key revoked, stable user ID and restart.")]
}

impl.Bind(ref.component("account_client")) {
    owns = [impl.glob("src/account/**"), impl.glob("src/account_cli.rs")]
}
impl.Bind(ref.requirement("durable_client_key_replacement")) {
    verified_by = [impl.file("src/account/machine_test.rs", "Exercises interrupted rotation and preserves the conversation key.")]
}
impl.Bind(ref.component("mcp_bridge")) {
    owns = [impl.glob("src/bin/antikythera-mcp.rs"), impl.glob("src/mcp/**")]
}
impl.Bind(ref.interface("agent_mcp")) {
    code = [
        impl.symbol("RoomTools::messages_since", "src/bin/antikythera-mcp.rs", "Reads a bounded page from the pinned room."),
        impl.symbol("RoomTools::send_message", "src/bin/antikythera-mcp.rs", "Requires an operator-enabled send capability."),
        impl.symbol("authorize", "src/bin/antikythera-mcp.rs", "Authenticates the fixed connector and rejects untrusted browser origins."),
    ]
    verified_by = [impl.file("tests/mcp_e2e.py", "Exercises MCP negotiation, unauthorized access, room isolation, cursor and send opt-in.")]
}
impl.Bind(ref.requirement("agent_room_boundary")) {
    verified_by = [impl.file("tests/mcp_e2e.py", "Uses synthetic profiles to check that MCP cannot switch rooms or send on a read-only connector.")]
}


impl.Bind(ref.interface("managed_group_access")) {
    code = [
        impl.symbol("run_account_rooms", "src/server.rs", "Exposes the account and managed group routes on one loopback listener."),
        impl.symbol("register", "src/server.rs", "Consumes the approved account credential within the signed room-binding operation."),
        impl.symbol("verify_account_link", "src/server.rs", "Rechecks the current approved signing key for room grants."),
        impl.symbol("read_batch", "src/server.rs", "Enforces account and epoch access during an active stream."),
    ]
    verified_by = [
        impl.file("src/managed_rooms_test.rs", "Exercises real HTTP approval gates, stable binding, old grant revocation, repeated exchanges and isolated listener modes."),
        impl.file("tests/v2_mcp_e2e.py", "Exercises live operator-approved group communication through a fixed MCP connector and native Keychain."),
    ]
}
impl.Bind(ref.invariant("managed_group_two_gates")) {
    verified_by = [
        impl.file("src/managed_rooms_test.rs", "Checks account-to-room binding, pending membership denial and revoked room grants."),
        impl.file("tests/v2_mcp_e2e.py", "Checks owner admission before reading/sending and denial after removal.")
    ]
}

impl.Bind(ref.component("terminal_observer")) {
    owns = [impl.glob("src/terminal_log.rs")]
    code = [impl.symbol("with_http", "src/terminal_log.rs", "Opts in to logging the registered route, method, status and timing only.")]
}
impl.Bind(ref.requirement("terminal_diagnostics")) {
    verified_by = [impl.file("tests/v2_mcp_e2e.py", "Checks stdout milestones and excludes synthetic secrets, route values and plaintext.")]
}
