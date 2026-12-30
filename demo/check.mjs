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

host("request", other);
const group = host("approve");
assert.throws(() => guest("accept", {...group, members:group.members.slice(0,2)}));
guest("accept", group);
stranger("accept", group);
assert.throws(() => stranger("receive", {message}));
const shared = guest("send", {text});
assert.equal(host("receive", {message:shared}), text);
assert.equal(stranger("receive", {message:shared}), text);
const removed = host("remove", {id:other.member.id});
guest("accept", removed);
assert.throws(() => guest("accept", group));
assert.throws(() => stranger("accept", removed));
assert.throws(() => stranger("receive", {message:guest("send", {text})}));
assert.throws(() => guest("receive", {message:stranger("send", {text})}));
console.log("PASS: signed roster, group delivery, no prior history, stale roster and removed peer rejection");

const full = client();
const invitation = full("create");
const guests = [];
let roster;
for (let i = 0; i < 15; i++) {
  const member = client();
  guests.push(member);
  full("request", member("join", {offer:invitation, name:"Guest"}));
  roster = full("approve");
}
const extra = client()("join", {offer:invitation, name:"Guest"});
assert.throws(() => full("request", extra));
for (const member of guests) member("accept", roster);
const longText = "x".repeat(4000);
const broadcast = full("send", {text:longText});
for (const member of guests) assert.equal(member("receive", {message:broadcast}), longText);
console.log("PASS: 16 members, long group message, rejected 17th member");

const agent = client();
host("request", agent("join", {offer, name:"Agent"}));
assert.throws(() => agent("send",{text}));
const withAgent = host("approve");
guest("accept", withAgent);
agent("accept", withAgent);
const note = host("send",{text});
assert.equal(agent("receive",{message:note}),text);
const noFiles = host("send_file", file);
assert.throws(() => agent("receive_file",{message:noFiles}));
assert.deepEqual(guest("receive_file",{message:noFiles}),file);
assert.throws(() => agent("send_file",file));
console.log("PASS: agent admission, text and file exclusion");
