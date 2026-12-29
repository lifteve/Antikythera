// Node 22+. One disposable, text-only connection to one selected Pages host.
import {createServer} from "node:http";
import {randomBytes} from "node:crypto";
import {readFileSync} from "node:fs";
import {createInterface} from "node:readline";

const host = process.argv[2];
if (!/^[a-f0-9]{64}$/.test(host ?? "")) {
  console.error("Usage: node demo/agent.mjs HOST_ID");
  process.exit(1);
}
const script = readFileSync(new URL("./bridge.js", import.meta.url));
const page = `<!doctype html><html lang="en"><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>Antikythera · Local agent</title>
<h1>Connect a local agent</h1>
<p>Host <code>${host.slice(0,8)}</code> on lifteve.github.io</p>
<p>Once approved, new room text goes to the local process. Its replies go to everyone.
Your agent may use a model provider. Only use test messages.</p>
<p>Keep this window and the new Pages tab open. Close either to disconnect.</p>
<button disabled>Request access</button> <span role="status">Checking private link…</span>
<script src="/bridge.js"></script></html>`;

const token = randomBytes(32).toString("hex");
const queue = [];
let origin, state = "waiting", last = Date.now();
const emit = event => console.log(JSON.stringify(event));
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
  queue.push(text);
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
  if (req.method !== "POST" || req.url !== "/sync" || req.headers.origin !== origin ||
      req.headers.authorization !== "Bearer " + token) return reject();
  try {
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
      } else if (event.type === "sent" && state === "active") {
        emit({type:"sent"});
      } else return reject();
    }
    last = Date.now();
    res.writeHead(200, {"Content-Type":"application/json"}).end(JSON.stringify({host,lines:queue.splice(0,8)}));
  } catch { reject(); }
});
server.listen(0,"127.0.0.1",()=>{
  origin = "http://127.0.0.1:" + server.address().port;
  console.error("Open privately in the host browser. Do not share this link:");
  console.error(origin + "/#" + token);
});
