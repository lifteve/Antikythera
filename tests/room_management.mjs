// Node 22.13+ after cargo build --locked --features mcp. No external services.
import assert from "node:assert/strict";
import {execFile, spawn} from "node:child_process";
import {randomBytes} from "node:crypto";
import {once} from "node:events";
import {mkdtempSync, rmSync, writeFileSync} from "node:fs";
import {createServer} from "node:http";
import {tmpdir} from "node:os";
import {join, resolve} from "node:path";
import {DatabaseSync} from "node:sqlite";
import {setTimeout as sleep} from "node:timers/promises";
import {promisify} from "node:util";

const cli = resolve(process.env.CARGO_TARGET_DIR || "target","debug","antikythera");
const cwd = mkdtempSync(join(tmpdir(),"room-admin-"));
const jobs = [];
const token = randomBytes(32).toString("hex");
const blobs = new Map();
let failDelete = true;
const storage = createServer(async (req,res) => {
  const url = new URL(req.url,"http://localhost");
  assert(url.searchParams.has("X-Amz-Signature"));
  assert.match(url.pathname,/^\/fixture\/transfers\/[a-f0-9]{64}\/chunks\/0$/);
  const id = url.pathname;
  if (req.method === "PUT") {
    for await (const _ of req) { /* drain the synthetic encrypted chunk */ }
    blobs.set(id,{"Content-Length":req.headers["content-length"],
      "x-amz-meta-sha256":req.headers["x-amz-meta-sha256"],
      ETag:Buffer.from(req.headers["content-md5"],"base64").toString("hex")});
  } else if (req.method === "HEAD") {
    res.writeHead(blobs.has(id)?200:404,blobs.get(id) || {});
  } else {
    assert.equal(req.method,"DELETE");
    if (failDelete) res.statusCode=503;
    else blobs.delete(id);
  }
  res.end();
});

async function start(bin,args,endpoint) {
  const server = createServer().listen(0,"127.0.0.1");
  await once(server,"listening");
  const addr = "127.0.0.1:"+server.address().port;
  await new Promise(done=>server.close(done));
  const url = "http://"+addr+endpoint;
  const proc = spawn(bin,[...args,"--bind",addr],{cwd,timeout:60000,stdio:"inherit",
    env:{ANT_S3_ENDPOINT:"http://127.0.0.1:"+storage.address().port,ANT_S3_BUCKET:"fixture",
      ANT_S3_ACCESS_KEY_ID:"local",ANT_S3_SECRET_ACCESS_KEY:"fixture"}});
  jobs.push(proc);
  for(let i=0;i<60;i++){
    try {await fetch(url,{signal:AbortSignal.timeout(1000)});return url;}
    catch {await sleep(100);}
  }
  throw Error("service unavailable");
}
async function stop(proc) {
  if(proc.exitCode!==null || proc.signalCode) return;
  const done=once(proc,"exit");
  proc.kill();
  await done;
}
async function rpc(url,method,params) {
  const response=await fetch(url,{method:"POST",headers:{
    "Content-Type":"application/json",Accept:"application/json, text/event-stream",
    "MCP-Protocol-Version":"2025-11-25",Authorization:"Bearer "+token
  },body:JSON.stringify({id:1,jsonrpc:"2.0",method,params}),signal:AbortSignal.timeout(10000)});
  return response.json();
}
let db;
try {
  storage.listen(0,"127.0.0.1");
  await once(storage,"listening");
  const serve=async()=>new URL(await start(cli,["serve","--db","relay.sqlite"],"/health")).origin;
  let relay=await serve();
  const run=async(...args)=>(await promisify(execFile)(cli,["--relay",relay,...args],{cwd,timeout:10000})).stdout;
  async function send(name) {
    const proc=execFile(cli,["--relay",relay,"send","--profile",name],{cwd,timeout:10000});
    proc.stdin.end("rotation check");
    return (await once(proc,"exit"))[0];
  }
  const enroll=async(name,invite="group")=>JSON.parse(await run("join","--invite",invite,"--profile",name,"--name",name));
  await run("invite","--output","group");
  const {room,member:owner}=await enroll("owner");
  const {member:bob}=await enroll("bob");
  const {member:carol}=await enroll("carol");
  await run("invite","--output","other");
  await enroll("unrelated","other");
  await assert.rejects(run("room","delete","--profile","bob","--confirm",room));
  await assert.rejects(run("room","remove","--profile","owner","--member",owner));
  const removed=JSON.parse(await run("room","remove","--profile","owner","--member",bob));
  assert.deepEqual(removed.members,[owner,carol].sort());
  await assert.rejects(run("members","--profile","bob"));
  assert.notEqual(await send("bob"),0);
  assert.equal(await send("carol"),0);
  await enroll("pending");
  writeFileSync(join(cwd,"token"),token,{mode:0o600});
  const adapter=(...flags)=>start(cli+"-mcp",["--relay",relay,"--room",room,"--profile","owner",
    "--cli",cli,"--token-file","token",...flags],"/mcp");
  const limited=await adapter("--allow-send");
  assert(!(await rpc(limited,"tools/list",{})).result.tools.some(t=>t.name.startsWith("room_")));
  assert((await rpc(limited,"tools/call",{name:"room_delete",arguments:{confirm:room}})).error);
  const admin=await adapter("--allow-room-admin");
  const tool=async(name,args={})=>{
    const {result,error}=await rpc(admin,"tools/call",{name,arguments:args});
    assert(!error && !result.isError,JSON.stringify(error || result));
    return result.structuredContent;
  };
  assert.equal((await tool("room_members")).members.length,2);
  assert.deepEqual((await tool("room_rotate")).members,removed.members);
  await assert.rejects(run("members","--profile","pending"));
  assert.notEqual(await send("pending"),0);
  assert.equal(JSON.parse(await run("listen","--profile","owner","--limit","1")).text,"rotation check");
  assert.equal((await tool("room_remove",{member:carol})).epoch,3);
  await assert.rejects(run("members","--profile","carol"));
  await assert.rejects(tool("room_delete",{confirm:"0".repeat(64)}));
  writeFileSync(join(cwd,"sample"),"fixture");
  await run("attach","--profile","owner","--file","sample","--resume","resume");
  assert.equal(blobs.size,1);
  const receipt=await tool("room_delete",{confirm:room});
  assert.equal(receipt.attachments_queued,1);
  db=new DatabaseSync(join(cwd,"relay.sqlite"));
  for (const table of ["messages","members","room_epochs","attachments"])
    assert.equal(db.prepare("SELECT count(*) AS n FROM "+table+" WHERE room=?").get(room).n,0);
  const queue=()=>db.prepare("SELECT due,sweep FROM object_cleanup").get();
  for(let i=0;i<60 && queue()?.due===0;i++) await sleep(100);
  assert(queue().due>0 && queue().sweep>0);
  await stop(jobs[0]);
  failDelete=false;
  db.exec("UPDATE object_cleanup SET due=0");
  relay=await serve();
  await assert.rejects(enroll("rejoin"));
  await run("members","--profile","unrelated");
  for(let i=0;i<60 && queue()?.sweep;i++) await sleep(100);
  assert.equal(blobs.size,0);
  assert.equal(queue().sweep,0);
  blobs.set("/fixture/transfers/"+db.prepare("SELECT id FROM object_cleanup").get().id+"/chunks/0",{});
  db.exec("UPDATE object_cleanup SET due=0");
  for(let i=0;i<60 && queue();i++) await sleep(100);
  assert.equal(queue(),undefined);
  assert.equal(blobs.size,0);
  console.log("PASS: CLI removal, MCP permissions and rotation, deletion, restart, isolation and object retries");
} finally {
  db?.close();
  for(const proc of jobs.reverse()) await stop(proc);
  storage.close();
  rmSync(cwd,{recursive:true,force:true});
}
