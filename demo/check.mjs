// Run with Node 22+ after building site/room.wasm.
import {readFile} from "node:fs/promises";
import {createHash} from "node:crypto";
import assert from "node:assert/strict";

const wasm = await WebAssembly.compile(await readFile(new URL("../site/room.wasm", import.meta.url)));
function client() {
  const {exports: api} = new WebAssembly.Instance(wasm, {
    browser: {entropy: (ptr, n) => crypto.getRandomValues(new Uint8Array(api.memory.buffer, ptr, n))}
  });
  const call = (op, fields = {}) => {
    const data = Buffer.from(JSON.stringify({...fields, op}));
    const ptr = api.buffer();
    new Uint8Array(api.memory.buffer, ptr, data.length).set(data);
    const n = api.invoke(data.length);
    if (!n) throw new Error("rejected");
    return JSON.parse(Buffer.from(api.memory.buffer, ptr, n).toString());
  };
  call.chunk = (id, index, bytes) => {
    const ptr = api.file_buffer(bytes.length);
    if (!ptr) throw Error("Chunk too large");
    new Uint8Array(api.memory.buffer, ptr, bytes.length).set(bytes);
    const length = call("chunk", {id, index});
    const output = api.file_buffer(length);
    return new Uint8Array(api.memory.buffer, output, length).slice();
  };
  return call;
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

const size = 10 * 1024 * 1024;
const file = {name:"private-example.txt", size:size + 1};
assert.throws(() => stranger("send_file", file));
assert.throws(() => host("send_file", {...file, size:100 * size + 1}));
const offerFile = host("send_file", file);
assert(!JSON.stringify(offerFile).includes(file.name));
assert.throws(() => guest("receive", {message:offerFile}));
assert.deepEqual(guest("receive_file", {message:offerFile}), file);
const data = new Uint8Array(size).fill(7);
const id = offerFile.id;
const fingerprint = host("fingerprint", {id});
assert.match(fingerprint, /^[a-f0-9]{64}$/);
assert.equal(guest("fingerprint", {id}), fingerprint);
assert.throws(() => stranger("fingerprint", {id}));
assert.throws(() => stranger("demo_key", {id}));
const key = host("demo_key", {id});
assert.equal(createHash("sha256").update(Buffer.from(key, "hex")).digest("hex"), fingerprint);
assert(!JSON.stringify(offerFile).includes(key));
const another = host("send_file", file);
assert.notEqual(host("fingerprint", {id:another.id}), fingerprint);
const sealed = host.chunk(id, 0, data);
assert.throws(() => host.chunk(id, 0, data));
sealed[0] ^= 1;
assert.throws(() => guest.chunk(id, 0, sealed));
sealed[0] ^= 1;
assert.deepEqual(guest.chunk(id, 0, sealed), data);
const end = host.chunk(id, 1, Uint8Array.of(42));
assert.deepEqual(guest.chunk(id, 1, end), Uint8Array.of(42));
assert.throws(() => guest.chunk(id, 1, end));
assert.equal(guest("demo_key", {id}), key);
console.log("PASS: file access, bounds, encrypted metadata, tampering and ordered chunks");
