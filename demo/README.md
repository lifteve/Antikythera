# Browser rooms

Choose **Host** and open **Open Guest in a new tab** below the request list. In the guest tab, select **Request access** beside the matching host ID. Switch back to the host tab and approve the matching guest ID. The chat opens in both tabs. To try one tab, select **Try with Echo instead** and approve Echo.

The host verifies pending requests before displaying them. Approving one guest closes admission to everyone else. Leave or press Escape to discard the conversation and return to the lobby.

Use test data only. The demo uses the Rust message code from `src/protocol.rs` and a demo-specific signed approval flow. Tabs share a security boundary. Discovery and signaling use a same-origin BroadcastChannel, visible to other tabs in the same browser profile. Messages are encrypted and keys live in memory. This demo does not connect to a relay or CLI.

## Build from the repository root

```console
rustup target add wasm32-unknown-unknown --toolchain 1.91.1
cargo +1.91.1 build --manifest-path demo/Cargo.toml --release --target wasm32-unknown-unknown --locked
cp demo/target/wasm32-unknown-unknown/release/antikythera_demo.wasm site/room.wasm
node demo/check.mjs
```

Use Node 22 or later for the checks. Serve only `site/` on localhost or HTTPS. Publish its contents including the generated WebAssembly module and `.nojekyll` at the root of the Pages branch. No backend or build workflow is required.
