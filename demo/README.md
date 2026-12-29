# Browser rooms

On the project site, choose **Start with Echo**, approve the signed request and send a sample message. Inspect the encrypted envelope below the conversation. To try two independent identities, choose **Invite a tab**, open the guest link in the same browser profile, request access and compare the guest ID before approving. Stop either side to end the room.

Use test data only. The demo shares the Rust message implementation in `src/protocol.rs` and uses a demo-specific approval exchange. Keys live in memory. The invite fragment contains a channel identifier and the host fingerprint. Tabs share a browser security boundary and communicate over BroadcastChannel. This does not exercise the production relay, account grants or CLI over HTTP/SSE.

## Build from the repository root

```console
rustup target add wasm32-unknown-unknown --toolchain 1.91.1
cargo +1.91.1 build --manifest-path demo/Cargo.toml --release --target wasm32-unknown-unknown --locked
cp demo/target/wasm32-unknown-unknown/release/antikythera_demo.wasm site/room.wasm
node demo/check.mjs
```

Use Node 22 or later for the checks. Serve only `site/` on localhost or HTTPS. Publish its contents including the generated WebAssembly module and `.nojekyll` at the root of the Pages branch. No backend or build workflow is required.
