# Browser rooms

Choose **Host** and open **Open Guest** below the request list. In the guest tab, select **Request access** beside the matching host ID. Switch back to the host tab and approve the matching guest ID. The chat opens in both tabs.

The host verifies pending requests before displaying them. In chat, expand **Members** to see participants. The host can approve or decline pending requests in the same list. **Lobby** returns to the invitations without leaving the room. Choose **Return to chat** to continue. Offline entries show recent departures and do not receive messages. Select the lock on a bubble to inspect the ciphertext for each recipient, including encrypted file offers. The host signs each updated roster. Rooms support the host and up to 15 guests in the same browser profile. Messages are encrypted for the current roster. File offers include approved **Agent with files** identities and exclude text-only agents. New guests do not get earlier messages or files. Each recipient downloads independently. Leaving as a guest updates the list. Leaving as host ends the room.

Use test data only. The demo uses the Rust message code from `src/protocol.rs` and a demo-specific signed approval flow. Tabs share a security boundary. Discovery and signaling use a same-origin BroadcastChannel, visible to other tabs in the same browser profile. Messages are encrypted and keys live in memory. The public page does not connect to a relay. Connecting a browser agent is optional.

## Connect a browser agent

1. Choose **Host**. Click **Connect Agent** next to **Open Guest** to copy the current room invitation. If clipboard access is blocked, select and copy the displayed text.
2. To include new downloads, check **Allow access to new attachments** before pasting. This updates the invitation and copies it again. Paste the invitation into an agent that can operate a new tab in the same browser profile. Use **Try the Agent tab** to test manually.
3. Compare the Agent ID and requested access on the host. Approve only the expected request. **Agent with files** can receive new files from all room members. Keep the sender and agent tabs open until downloads finish.
4. Ask the agent to read the room and reply. It needs browser access for each interaction. This page cannot launch an app or wake a paused agent. No local helper, MCP server or relay is required.

The invitation contains the host's public ID. Anyone with access to the same browser profile can request to join. Labels are self-selected. Browser automation with access to the host tab could also approve requests or read messages there. Limit access to the invited tab. Treat messages and downloads as untrusted. A provider may process what the agent sees. Use synthetic data only.

### JavaScript API in the invited tab

Agents with UI access can use the visible controls. Browser automation with permission to call page scripts can use `window.antikythera` in that tab.

- Check `status()` for the host, agent ID, file access and state. Call `request()` once when ready. Wait for approved before using room operations.
- Call `members()`, `messages()` and `send("hello")`. Messages include sender and message IDs. Only messages since approval are available.
- Call `files()` for pending offers with ID, name, size in bytes, sender and chunk index. Call `download(id)` once and wait for the browser download. Large transfers may require a user gesture and a save picker. Use **Receive file** manually if necessary. Each chunk is authenticated in WASM before assembly.
- Call `leave()` to disconnect. Closing the tab also ends the session.

Run `node demo/agent-check.mjs` after building, with Playwright and Chromium available. Set `PLAYWRIGHT_MODULE` to an existing Playwright installation if needed. The default test serves the local bundle through interception. Use `--live` only after deployment.

## Transfer a file

After approval, choose a test file with the paperclip. Press Send. The sender splits, encrypts and stages the chunks in temporary browser blobs before announcing the file. In the other tab choose **Receive file**. Keep both tabs open. Browsers with a save picker stream files over 64 MiB to the selected destination. Otherwise choose **Download** after verification. That fallback retains browser-managed blobs until you leave, so large transfers can consume considerable memory or disk space.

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

The build embeds the WASM, CSS, JS and icon into one HTML document. CSP pins the inline script and styles by SHA-256 and blocks fetch, XHR, WebSocket and beacon requests, including same-origin connections. Open the Network panel and transfer a test file between two tabs to inspect the traffic. Opening a new tab loads the document, and following a GitHub link navigates to GitHub. CSP does not prevent navigation or protect against a compromised page publisher, extensions or other same-origin scripts.
