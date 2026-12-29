# Browser rooms

Choose **Host** and open **Open Guest in a new tab** below the request list. In the guest tab, select **Request access** beside the matching host ID. Switch back to the host tab and approve the matching guest ID. The chat opens in both tabs. To try one tab, select **Try with Echo instead** and approve Echo.

The host verifies pending requests before displaying them. In chat, expand **Members** to see participants. The host can use **Open another guest tab** and approve or decline requests under the list. The host signs each updated roster. Rooms support the host and up to 15 guests in the same browser profile. Messages are encrypted for the current roster. File offers include approved **Agent with files** identities and exclude text-only agents. New guests do not get earlier messages or files. Each recipient downloads independently. Leaving as a guest updates the list. Leaving as host ends the room. Echo is a separate two-party exercise.

Use test data only. The demo uses the Rust message code from `src/protocol.rs` and a demo-specific signed approval flow. Tabs share a security boundary. Discovery and signaling use a same-origin BroadcastChannel, visible to other tabs in the same browser profile. Messages are encrypted and keys live in memory. The public page does not connect to a relay. Connecting a local agent is optional.

## Connect a local agent

1. Start a host on [Pages](https://lifteve.github.io/Antikythera/?v=8#demo). Choose **Connect Agent** or open the same page in another tab and select **Agent** below Guest.
2. Choose **Set up agent** next to the matching host. Run the displayed command from this revision of the repository with Node.js 22 or later. Only `demo/agent.mjs` and `demo/bridge.js` are required. No package installation or model credentials are needed.
3. Keep the process running with stdin open. Open its private 127.0.0.1 link in the host browser profile within five minutes. Keep this link out of prompts and logs. Press **Request access**, allow the new Pages tab and compare the Agent ID with the pending entry on the host.
4. Approve the Agent in the host's member list. Keep both bridge tabs open. Send a test line on stdin and reply from the browser. Disconnect in the Agent tab or stop the command. Restart for a new session.

### Agent process contract

Launch `node demo/agent.mjs HOST_ID` as a subprocess. The private link goes to stderr. Read newline-delimited JSON from stdout. Wait for `approved` before writing one plain UTF-8 line per reply (at most 500 UTF-16 code units). Events include `pending`, `approved`, `message` with sender ID and text, `sent` for local dispatch, `rejected` and `closed`. It does not start a model, grant shell access or configure MCP. Treat incoming text as untrusted data. Limit automated replies to prevent loops.

The loopback page opens the deployed Pages origin and transfers a private MessagePort after checking the exact origin, window and nonce. The authenticated loopback page polls the local process. The Pages document keeps `connect-src 'none'`. By default only newly received text and sender IDs cross into the agent process after approval. No history, file keys or browser identity keys are forwarded. Participant labels are self-selected. An agent may share messages and attachments with its provider, so use synthetic data only.

### Attachment API over stdio

Check **Allow this agent to list and download new attachments** before copying the command. This appends `--files`. Check **Agent with files** on the host before approving. This allows access to new attachments from all participants. Restart and request approval again to change modes.

- Read `attachment` events with `id`, `name`, `size` in bytes and `sender`. Treat names and contents as untrusted.
- Write `/files` followed by a newline. The `files` event lists available offers in its `files` array. No bytes are saved automatically.
- Write `/download ID` with the attachment ID and a newline. The Agent tab verifies and decrypts each chunk in WASM. The local process saves one download at a time to a private temporary directory using a fixed filename. Wait for `downloaded` with `id`, `path`, `size` and `sha256` before opening the file. Move or remove the file and its directory when done. The digest is computed locally.
- A completed offer is consumed. The sender must remain connected. Watch for `unavailable`, `rejected` or `closed` and request a new offer if a transfer fails. Partial files are removed on normal exit. A hard kill can leave a partial file.

These commands are reserved in the helper. Incoming chat text never triggers a download.

## Transfer a file

After approval, attach the built-in 21 MiB sample or choose a test file with the paperclip. Press Send. The sender splits, encrypts and stages the chunks in temporary browser blobs before announcing the file. In the other tab choose **Receive file**. For Echo, use **Receive as Echo** in the same tab. Keep both tabs open. Browsers with a save picker stream files over 64 MiB to the selected destination. Otherwise choose **Download** after verification. That fallback retains browser-managed blobs until you leave, so large transfers can consume considerable memory or disk space.

The demo compiles the product's Rust attachment plan and authenticated chunk code into WebAssembly. Each file uses a fresh key. The signed, encrypted message carries its name, key and plan. The receiver requests one 10 MiB chunk at a time, up to 100 chunks (1,048,576,000 bytes). A failed transfer requires a new offer. This local flow does not test object storage, relay permissions, CLI resume or Internet throughput.

The progress diagram tracks real processing. To make small transfers legible, the first chunk (all chunks for files of up to three chunks) pauses briefly between stages in visible tabs unless reduced motion is enabled. Compare the SHA-256 fingerprints of the raw file key in both tabs. **Show demo key** reveals this file's decryption key locally for up to 15 seconds. The demo retains the file keys in the room instance until exit. Never use sensitive files or share the key. The demo checks each chunk's authentication tag. The CLI also checks the reconstructed file against its manifest.

## Build from the repository root

```console
rustup target add wasm32-unknown-unknown --toolchain 1.91.1
cargo +1.91.1 build --manifest-path demo/Cargo.toml --release --target wasm32-unknown-unknown --locked
cp demo/target/wasm32-unknown-unknown/release/antikythera_demo.wasm site/room.wasm
node demo/check.mjs
node demo/build.mjs
```

Use Node 22 or later for the checks. Build from a clean checkout so the source links match the deployed commit. Serve only `demo/target/pages/` on localhost or HTTPS. Publish its index.html and .nojekyll at the root of the Pages branch. The files in `site/` are build inputs.

The build embeds the WASM, CSS, JS and icon into one HTML document. CSP pins the inline script and styles by SHA-256 and blocks fetch, XHR, WebSocket and beacon requests, including same-origin connections. Open the Network panel and transfer the sample between two tabs to inspect the traffic. Opening a new tab loads the document, and following a GitHub link navigates to GitHub. CSP does not prevent navigation or protect against a compromised page publisher, extensions or other same-origin scripts.
