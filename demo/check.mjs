// Run with Node 22+ after building site/room.wasm.
import {readFile} from "node:fs/promises";
import assert from "node:assert/strict";

const wasm = await WebAssembly.compile(await readFile(new URL("../site/room.wasm", import.meta.url)));
function client() {
  const {exports: api} = new WebAssembly.Instance(wasm, {
    browser: {entropy: (ptr, n) => crypto.getRandomValues(new Uint8Array(api.memory.buffer, ptr, n))}
  });
  return (op, fields = {}) => {
    const data = Buffer.from(JSON.stringify({...fields, op}));
    const ptr = api.buffer();
    new Uint8Array(api.memory.buffer, ptr, data.length).set(data);
    const n = api.invoke(data.length);
    if (!n) throw new Error("rejected");
    return JSON.parse(Buffer.from(api.memory.buffer, ptr, n).toString());
  };
}

const host = client(), guest = client(), stranger = client();
const offer = host("create");
const request = guest("join", {offer, name:"Guest"});
const other = stranger("join", {offer, name:"Other"});
assert.throws(() => host("request", {...request, sig:"00".repeat(64)}), /rejected/);
assert.equal(host("inspect", request).id, request.member.id);
assert.equal(host("inspect", other).id, other.member.id);
assert.throws(() => host("approve"), /rejected/);
host("request", request);
const text = "Test · 一時ルーム";
for (const peer of [host, guest]) {
  assert.throws(() => peer("send", {text}), /rejected/);
}
const approval = host("approve");
assert.throws(() => stranger("accept", {...approval, id:other.member.id}), /rejected/);
const message = host("send", {text});
assert(!JSON.stringify(message).includes(text));
assert.throws(() => guest("receive", {message}), /rejected/);
guest("accept", approval);
assert.throws(() => guest("receive", {message:{...message, sig:"00".repeat(64)}}), /rejected/);
assert.equal(guest("receive", {message}), text);
assert.throws(() => guest("receive", {message}), /rejected/);
assert.equal(host("receive", {message:guest("send", {text})}), text);
console.log("PASS: pending access, forged request/approval, tampering, replay and two-way messages");
