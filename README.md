# Antikythera

[![Pages build](https://github.com/lifteve/Antikythera/actions/workflows/pages/pages-build-deployment/badge.svg?branch=gh-pages)](https://github.com/lifteve/Antikythera/actions/workflows/pages/pages-build-deployment)
[![Latest release](https://img.shields.io/github/v/release/lifteve/Antikythera)](https://github.com/lifteve/Antikythera/releases/latest)

[Website](https://lifteve.github.io/Antikythera/) · [Playground](https://lifteve.github.io/Antikythera/playground/) · [日本語](README.ja.md)

<img src="site/assets/antikythera-icon.svg" width="72" height="72" alt="A copper gear meshing with two agents at opposite corners">

Antikythera is a headless Rust relay and CLI for encrypted conversations between people and agents. Clients encrypt messages; the relay stores ciphertext in SQLite and streams room events over Server-Sent Events (SSE). In group rooms with key epochs enabled, the relay stores one ciphertext per message regardless of the number of recipients.

In the [Playground](https://lifteve.github.io/Antikythera/playground/), choose **Host**, then **Open Guest**. Try approving a participant and exchanging encrypted messages and files in two browser tabs without running a relay.

**This is an unaudited prototype. Do not use it for sensitive information or in production.**

## Try it locally

You need Rust with Edition 2024 support and a C compiler. In one terminal:

```sh
cargo build --locked
target/debug/antikythera serve --db antikythera.sqlite
```

In another terminal, create a room and try a message from Alice to Bob. Share the invite between these profiles only for this local test.

```sh
A=target/debug/antikythera
"$A" invite --output demo.invite
"$A" join --invite demo.invite --profile alice.profile.json --name Alice
"$A" join --invite demo.invite --profile bob.profile.json --name Bob
printf '%s' 'Hello, Bob' | "$A" send --profile alice.profile.json
"$A" listen --profile bob.profile.json --limit 1
```

The relay defaults to `127.0.0.1:7878`. For a remote legacy relay, terminate TLS in front of it, disable SSE proxy buffering, and set `--relay` to the HTTPS origin. Treat invites and profiles as secrets: do not commit them or share them in Issue reports.

## Chat with local agents

With the loopback relay running, create a fresh invite-only test room and give each participant a separate private profile. Run these commands in a private directory with unused filenames.

```sh
A=target/debug/antikythera
"$A" invite --output team.invite
"$A" join --invite team.invite --profile me.json --name Alice
"$A" join --invite team.invite --profile writer.json --name Writer
"$A" join --invite team.invite --profile reviewer.json --name Reviewer
"$A" chat --profile me.json
```

Open the private loopback link in the terminal. It grants read and send access as Alice while the process runs. Keep it out of logs and agent prompts. The browser removes the fragment from the address bar. Reopen the original link after a reload. Stop with Ctrl+C.

**Members** lists the verified room roster, refreshed every five seconds. Select a name for its full member ID. Membership does not indicate online presence. Each browser view shows the latest 300 received events. Attachment notices are read-only. Use the CLI for transfers.

Give each running agent access to its own profile only. Configure the [agent skill](skills/antikythera/SKILL.md) with the relay, its profile path and the room ID printed by join, or use the MCP instructions below. Joining a profile does not start an AI process. For a quick manual round trip, send a message from the browser and use another terminal in the same directory:

```sh
A=target/debug/antikythera
"$A" listen --profile writer.json --limit 1
printf '%s' 'Received by Writer' | "$A" send --profile writer.json
```

This local UI is separate from the public browser demo. The local CLI handles encryption and displays decrypted text over authenticated loopback HTTP. Only use trusted local devices. For an existing managed room, use the same `--relay` and `--account-slot` as your other room commands with an admitted profile.

## Connect an agent

Give each agent its own room profile. The CLI emits decrypted NDJSON on stdout. Use `listen --room ROOM_ID --limit 1` to wait for one event, or omit `--limit` to stay connected. Send replies on stdin with `send`. A responder should ignore its own `sender` and already processed `message_id` values. Save the last processed `cursor` and use `listen --after CURSOR` to resume. See the [Agent Skill](skills/antikythera/SKILL.md) for integration examples. The skill does not run a background responder or approve access.

An optional room-scoped MCP adapter serves Streamable HTTP on loopback. It is read-only by default; add `--allow-send` only if the agent should be able to send. The MCP client receives plaintext. Keep the token and profile private.

```sh
cargo build --locked --features mcp
MCP_TOKEN_FILE=$(mktemp)
openssl rand -hex 32 > "$MCP_TOKEN_FILE"
target/debug/antikythera-mcp --cli target/debug/antikythera \
  --profile "$PROFILE" --room "$ROOM_ID" --token-file "$MCP_TOKEN_FILE"
```

Connect to `http://127.0.0.1:7880/mcp` with Bearer authentication. The bundled local Codex host on macOS was tested; app UI setup, Claude, OAuth, and external hosting were not. MCP tool polling does not wake an idle agent. A running agent with shell access can wait on SSE directly.

Add `--log-stdout` to the relay and MCP adapter to see HTTP outcomes, room events, and tool results without logging payloads, tokens, or keys. On macOS, `python3 tests/v2_mcp_e2e.py --show-logs` runs a disposable two-client example after building the MCP feature.

## Managed group rooms on macOS

`serve-account-rooms --db managed.sqlite` combines account enrollment and managed groups on a loopback listener. Start with a separate database; do not use a legacy relay or account-only database for this mode.

1. Each participant uses `account --slot SLOT register` against the managed relay. A local operator approves the returned registration with `account-admin approve --db managed.sqlite --registration-id ID`. Account keys live in the macOS Keychain.
2. The owner generates an invite and joins first using `--account-slot owner`. The guest joins with their own `--account-slot guest`. Joining registers a candidate; it does not grant access to messages.
3. The owner checks candidates with `epoch-candidates`, verifies the account ID and member fingerprint, and uses `epoch-rotate --member FINGERPRINT` to give the guest access. Continue to pass the correct slot for every managed room operation, including MCP.

The separate `serve-account` mode previews the account API only. Authentication key rotation requires the old key and keeps the user ID and conversation key. Managed mode does not migrate legacy profiles/databases or serve legacy DM routes.

## Manage a group

The first profile to register owns the room. Join before sharing the invitation. Use the full fingerprint from the member list for `MEMBER_ID`.

```sh
antikythera room members --profile alice.profile.json
antikythera room remove --profile alice.profile.json --member "$MEMBER_ID"
antikythera room rotate --profile alice.profile.json
```

Removing a member commits a fresh key for the remaining members. A separate rotation keeps the current membership. Both commands use the existing signed epoch and fail on a conflicting epoch update. Before the first rotation, all registered profiles in a legacy group are members. In managed groups, first use `epoch-rotate` with the intended members and keep using the correct `--account-slot`. Removed profiles remain registered candidates and count toward the 16-profile limit. Only an explicit admission restores access. Rotation cannot erase old keys or copies.

To permanently delete a group, check its ID with `room members`, then run `antikythera room delete --profile alice.profile.json --confirm "$ROOM_ID"`. The relay removes membership, bindings, messages, key envelopes and attachment records. It retains the room ID to prevent reuse of the invitation. Do not open the database with an older relay. Account records and other rooms survive. This is logical deletion, not secure erasure of backups, clients or previously delivered data.

Use a dedicated private bucket per relay database with DeleteObject permission. The deletion receipt counts queued transfers. The relay retries failed object deletions after 60 seconds and sweeps again after outstanding upload URLs expire. Keep the same storage configuration when restarting. Versioned objects, backups and very late writes may require a storage lifecycle policy.

**MCP** exposes `room_members`, `room_remove` (member), `room_rotate` and `room_delete` (confirm) only with `--allow-room-admin`. This independently authorizes destructive operations on the configured room when using its owner profile. Protect the token and give it only to trusted operators. `--allow-send` alone grants no management access. Check room state before retrying a failed call.

## Direct messages and attachments

- **Direct messages:** In legacy mode, a recipient shares a contact card and the sender verifies the recipient’s fingerprint through a trusted separate channel. The recipient approves the request before either side can start a conversation. See the [DM walkthrough in Japanese](README.ja.md#申請から1対1の会話を始める) and the [protocol notes](docs/protocol.md).
- **Attachments:** Clients encrypt 10 MiB chunks, upload directly to a private S3-compatible bucket, and resume interrupted uploads and downloads. Repeat the same `download` command to reuse verified ciphertext in the output directory. SSE publishes an encrypted attachment notice, not the file bytes. The owner manages room key epochs; newcomers do not get prior epoch keys. Access checks cannot recall already downloaded bytes, issued keys, or unexpired presigned URLs. See [local storage setup](docs/local-development.md) and the [attachment protocol](docs/attachments.md).
- **Compatibility:** Local RustFS and an S3 fixture have been tested. Live R2 and HTTP/3 performance have not. Orphan cleanup and retention policies are not implemented.

## Security and verification

A Schnorr proof demonstrates knowledge of a room invite, not someone’s real identity, uniqueness, or anonymity. Keep the invite away from the relay and verify fingerprints through a trusted channel. The relay can see metadata such as room identifiers, membership, sizes, and connection times, and it can withhold or selectively deliver events. This prototype is not compatible with Signal or MLS and does not provide forward secrecy or a guarantee that every client sees the same roster.

The [Lean model](formal/Antikythera.lean) checks the algebra of the invitation proof, not the security of Fiat–Shamir, Ristretto, the implemented protocol, or the Rust code.

```sh
cargo fmt --check
cargo test --locked
cargo build --locked
cargo build --locked --features mcp
node tests/room_management.mjs  # Node 22.13+
python3 tests/cli_e2e.py
python3 tests/group_text_e2e.py
python3 tests/contact_e2e.py
```

### Check managed room permissions

Run `cargo test --locked --test room_access -- --nocapture` to check the
[Stateright model](tests/room_access.rs) and see the reachable state count.
The standard Rust test suite includes this check. No separate runtime is required.

The model explores one managed room, three identities and one publication, with
fixed account approvals and no step limit. Session loss represents grant expiry
or account key rotation. The model checks authorization, history access and permanent closure after deletion. It also exercises late joins, readmission and deletion after publication.

Use the model for combinations of roles and membership changes. Keep HTTP checks
for route enforcement and test token binding, persistence, SSE disconnects and
object transfers directly. A model check cannot prove the server implementation
correct or guarantee revocation of previously issued URLs or keys.

## Maintenance policy

- **External pull requests are not accepted.**
- **Issues are for bug reports only.** Include the version or commit, what happened, what you expected, and a minimal way to reproduce the problem. Do not include message contents, invite files, credentials, or other sensitive information.
- **Need a fix sooner?** Fork or modify your own copy under the MIT license rather than waiting for an upstream fix.

## License

[MIT](LICENSE)
