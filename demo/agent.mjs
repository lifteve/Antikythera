// Node 22+. One disposable, connection to one selected Pages host.
import {createServer} from "node:http";
import {createHash,randomBytes} from "node:crypto";
import {readFileSync, mkdtempSync, openSync, closeSync, writeFileSync, renameSync, unlinkSync, rmdirSync} from "node:fs";
import {tmpdir} from "node:os";
import {join} from "node:path";
import {createInterface} from "node:readline";

const files = process.argv[3] === "--files";
const host = process.argv[2];
if (!/^[a-f0-9]{64}$/.test(host ?? "")) {
  console.error("Usage: node demo/agent.mjs HOST_ID [--files]");
  process.exit(1);
}
const script = readFileSync(new URL("./bridge.js", import.meta.url));
const page = `<!doctype html><html lang="en"><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>Antikythera · Local agent</title>
<h1>Connect a local agent</h1>
<p>Host <code>${host.slice(0,8)}</code> on lifteve.github.io</p>
<p>Once approved, new room text goes to the local process. Its replies go to everyone.
${files ? "This agent can list and download new attachments." : "Text only."}
Your agent may use a model provider. Only use test data.</p>
<p>Keep this window and the new Pages tab open. Close either to disconnect.</p>
<button disabled>Request access</button> <span role="status">Checking private link…</span>
<script src="/bridge.js"></script></html>`;

const token = randomBytes(32).toString("hex");
const queue = [];
let origin, state = "waiting", last = Date.now();
const emit = event => console.log(JSON.stringify(event));
const offers = new Map();
const chunkSize = 10 * 1024 * 1024;
const valid = id => typeof id === "string" && /^[a-f0-9]{64}$/.test(id);
let download;

function discard() {
  if (!download) return;
  const {fd,dir} = download;
  download = null;
  if (fd !== undefined) closeSync(fd);
  try { unlinkSync(join(dir,"partial")); } catch {}
  try { rmdirSync(dir); } catch {}
}
process.on("exit",discard);
for (const signal of ["SIGTERM","SIGINT"]) process.on(signal,()=>close(signal));

async function saveChunk(req,res,id,index) {
  const d = download;
  if (!d || d.id !== id || d.busy || d.index !== index || index >= Math.max(1,Math.ceil(d.size/chunkSize))) {
    return res.writeHead(403).end();
  }
  d.busy = true;
  let remaining = Math.min(chunkSize,d.size - d.written);
  for await (const bytes of req) {
    if (d !== download || bytes.length > remaining) throw Error();
    writeFileSync(d.fd,bytes);
    d.hash.update(bytes);
    d.written += bytes.length;
    remaining -= bytes.length;
  }
  if (remaining || d !== download) throw Error();
  d.index++;
  d.busy = false;
  res.writeHead(204).end();
}

function close(reason) {
  emit({type:"closed",reason});
  process.exit(0);
}
const lines = createInterface({input:process.stdin,terminal:false});
lines.on("line", text => {
  if (state !== "active" || queue.length >= 32 || !text.trim() || text.length > 500) {
    emit({type:"rejected",reason:"Wait for approval and send one nonempty line of up to 500 characters."});
    return;
  }
  if (text === "/files" || text.startsWith("/download ")) {
    if (!files) return emit({type:"rejected",reason:"File access disabled"});
    if (text === "/files") return emit({type:"files",files:[...offers.values()]});
    const id = text.slice(10);
    if (download || !offers.has(id)) return emit({type:"rejected",reason:"Unavailable or busy"});
    try {
      const dir = mkdtempSync(join(tmpdir(),"antikythera-"));
      download = {id,dir,size:offers.get(id).size,index:0,written:0,hash:createHash("sha256")};
      download.fd = openSync(join(dir,"partial"),"wx",0o600);
      queue.push({type:"download",id});
    } catch {
      discard();
      emit({type:"rejected",reason:"Cannot create private download"});
    }
    return;
  }
  queue.push({type:"send",text});
});
lines.on("close", () => close("stdin closed"));
setInterval(() => {
  if (Date.now() - last > (state === "waiting" ? 300000 : 90000)) close("timeout");
}, 5000);

const server = createServer(async (req, res) => {
  res.setHeader("Cache-Control", "no-store");
  res.setHeader("Referrer-Policy", "no-referrer");
  res.setHeader("X-Content-Type-Options", "nosniff");
  res.setHeader("Content-Security-Policy", "default-src 'none'; script-src 'self'; connect-src 'self'; worker-src 'none'; frame-ancestors 'none'; form-action 'none'; base-uri 'none'");
  const reject = () => res.writeHead(403).end();
  if ("http://" + req.headers.host !== origin) return reject();
  if (req.method === "GET" && req.url === "/") return res.writeHead(200, {"Content-Type":"text/html; charset=utf-8"}).end(page);
  if (req.method === "GET" && req.url === "/bridge.js") return res.writeHead(200, {"Content-Type":"text/javascript"}).end(script);
  if (req.method !== "POST" || req.headers.origin !== origin ||
      req.headers.authorization !== "Bearer " + token) return reject();
  try {
    const chunk = /^\/chunk\/([a-f0-9]{64})\/(\d+)$/.exec(req.url);
    if (chunk && files && state === "active") return await saveChunk(req,res,chunk[1],Number(chunk[2]));
    if (req.url !== "/sync") return reject();
    let raw = "";
    req.setEncoding("utf8");
    for await (const part of req) {
      raw += part;
      if (raw.length > 65536) return reject();
    }
    const events = JSON.parse(raw);
    if (!Array.isArray(events) || events.length > 32) return reject();
    for (const event of events) {
      if (event.type === "closed") return close("disconnected");
      if (event.type === "pending" && state === "waiting" && /^[a-f0-9]{64}$/.test(event.id)) {
        state = "pending";
        emit({type:state,host,id:event.id});
      } else if (event.type === "approved" && state === "pending") {
        state = "active";
        emit({type:"approved",host});
      } else if (event.type === "message" && state === "active" &&
          typeof event.text === "string" && /^[a-f0-9]{64}$/.test(event.sender)) {
        emit({type:"message",sender:event.sender,text:event.text});
      } else if (files && state === "active" && valid(event.id)) {
        const {type,id,name,size,sender} = event;
        if (type === "attachment" && valid(sender) && typeof name === "string" && name.length <= 1024 &&
            Number.isSafeInteger(size) && size >= 0 && size <= 100 * chunkSize && !offers.has(id)) {
          const offer = {id,name,size,sender};
          offers.set(id,offer);
          emit({type,...offer});
        } else if (type === "unavailable") {
          offers.delete(id);
          if (download?.id === id) discard();
          emit({type,id});
        } else if (type === "complete" && download?.id === id) {
          const d = download;
          if (d.busy || !d.index || d.written !== d.size) throw Error();
          closeSync(d.fd);
          d.fd = undefined;
          const path = join(d.dir,"attachment.bin");
          renameSync(join(d.dir,"partial"),path);
          download = null;
          offers.delete(id);
          emit({type:"downloaded",id,path,size:d.size,sha256:d.hash.digest("hex")});
        } else return reject();
      } else if (event.type === "sent" && state === "active") {
        emit({type:"sent"});
      } else return reject();
    }
    last = Date.now();
    res.writeHead(200, {"Content-Type":"application/json"}).end(JSON.stringify({host,files,lines:queue.splice(0,8)}));
  } catch { discard(); reject(); }
});
server.listen(0,"127.0.0.1",()=>{
  origin = "http://127.0.0.1:" + server.address().port;
  console.error("Open privately in the host browser. Do not share this link:");
  console.error(origin + "/#" + token);
});
