// Dedicated to one terminal. The build supplies the same WASM client as room.js.
const limit = 16 * 1024 * 1024;
const chunk = 10 * 1024 * 1024;
const incoming = new Map(), outgoing = new Map();
let base, auth, me, id, bus, host, roster, receiving, sent = 0;
let paired = false, stopped = false;
const wait = ms => new Promise(resolve => setTimeout(resolve, ms));

async function digest(text) {
  const bytes = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text));
  return Array.from(new Uint8Array(bytes), b => b.toString(16).padStart(2,"0")).join("");
}

async function call(path, body = "") {
  const r = await fetch(base + path, {
    method:"POST", headers:{Authorization:"Bearer " + auth}, body,
    redirect:"error", credentials:"omit", cache:"no-store", signal:AbortSignal.timeout(8000)
  });
  if (!r.ok) throw Error("Bridge rejected request");
  return r;
}

async function stop(reason = "Terminal disconnected.") {
  if (stopped) return;
  stopped = true;
  bus?.close();
  postMessage({reason});
  if (paired) await call("/stop").catch(()=>{});
  close();
}

async function start({port, secret, module, offer}) {
  base = "http://127.0.0.1:" + port;
  auth = await digest("worker:" + secret);
  const proof = await digest("bridge:" + secret);
  const deadline = Date.now() + 120000;
  while (!stopped) {
    let reply;
    try { reply = await call("/pair"); }
    catch {
      if (Date.now() >= deadline) return stop("Pairing expired. Check local network permission and try again.");
      await wait(1500);
      continue;
    }
    if (await reply.text() !== proof) return stop("Unexpected local service. Copy a new command.");
    paired = true;
    break;
  }
  if (stopped) return;
  host = offer.member.id;
  me = client(module);
  const join = me("join", {offer, name:"Terminal"});
  id = join.member.id;
  await call("/request",id);
  bus = new BroadcastChannel("antikythera-demo-v9");
  bus.onmessage = ({data}) => receive(data);
  postMessage({join});
  setInterval(()=>send("ping",host),5000);
  while (!stopped) {
    const r = await call("/next");
    if (r.status === 204 || stopped) continue;
    const job = r.headers.get("Job");
    if (!/^[a-f0-9]{32}$/.test(job)) return stop();
    const path = r.headers.get("Command");
    const data = await r.arrayBuffer();
    let body, failed = false;
    try {
      if (!roster || data.byteLength > limit) throw Error();
      const result = await command(path,data);
      body = result instanceof Blob ? result : JSON.stringify(result) + "\n";
    } catch {
      failed = true;
      body = '{"error":"Command rejected"}';
    }
    if (!stopped) await call("/reply/" + job + (failed ? "/failed" : ""),body);
  }
}

function send(type,to,data) {
  if (!stopped) bus.postMessage({type,from:id,to,data});
}

function notify(data) {
  call("/event",JSON.stringify(data)).catch(()=>stop());
}

function accept(data) {
  me("accept",data);
  const first = !roster;
  roster = new Map(data.members.map(m => [m.id,m.label]));
  for (const [key,file] of incoming) if (!roster.has(file.sender)) discard(key);
  for (const [key,file] of outgoing) {
    for (const peer of file.peers.keys()) if (!roster.has(peer)) file.peers.delete(peer);
    if (!file.peers.size) outgoing.delete(key);
  }
  if (first) call("/approved",id).catch(()=>stop());
}

function discard(key) {
  incoming.delete(key);
  if (receiving?.id === key) {
    receiving.reject(Error("Transfer failed"));
    receiving = null;
  }
}

function receive({type,from,to,data}) {
  if (stopped || to !== id || !roster?.has(from) || from === id) return;
  try {
    if (type === "message" || type === "file") {
      if (data.sender !== from) return;
      if (type === "message") {
        const text = me("receive",{message:data});
        return notify({type,id:data.id,sender:from,text});
      }
      const info = me("receive_file",{message:data});
      if (info.size > limit) return send("failed",from,{id:data.id});
      const file = {id:data.id,sender:from,...info};
      incoming.set(data.id,file);
      return notify({type,...file});
    }
    const key = data?.id;
    const file = outgoing.get(key);
    if (file?.peers.has(from)) {
      const index = file.peers.get(from);
      if (type === "pull" && data.index === index && index < file.blocks.length) {
        send("block",from,{id:key,index,data:file.blocks[index]});
        file.peers.set(from,index+1);
      } else if (type === "failed" || (type === "done" && index === file.blocks.length)) {
        file.peers.delete(from);
        if (!file.peers.size) outgoing.delete(key);
      }
      return;
    }
    if (!incoming.has(key) || incoming.get(key).sender !== from) return;
    if (type === "failed") return discard(key);
    const t = receiving;
    if (type !== "block" || !t || t.id !== key || t.parts.length !== data.index) return;
    t.parts.push(me.chunk(key,data.index,data.data));
    if (t.parts.length * chunk < t.size) {
      return send("pull",from,{id:key,index:t.parts.length});
    }
    const blob = new Blob(t.parts);
    if (blob.size !== t.size) throw Error();
    incoming.delete(key);
    receiving = null;
    t.resolve(blob);
    send("done",from,{id:key});
  } catch {
    if (type === "block" && receiving?.sender === from && receiving?.id === data?.id) {
      discard(data.id);
      send("failed",from,{id:data.id});
    }
  }
}

function command(path,bytes) {
  if (path === "/members") return Array.from(roster, ([id,name]) => ({id,name}));
  if (path === "/files") return [...incoming.values()];
  if (path.startsWith("/files/")) {
    const file = incoming.get(path.slice(7));
    if (!file || receiving) throw Error();
    return new Promise((resolve,reject)=>{
      receiving = {...file,resolve,reject,parts:[]};
      send("pull",file.sender,{id:file.id,index:0});
    });
  }
  if (sent >= 256) throw Error();
  if (path === "/send") {
    const text = new TextDecoder("utf-8",{fatal:true}).decode(bytes);
    if (!text.trim() || text.length > 500) throw Error();
    const message = me("send",{text});
    for (const peer of roster.keys()) if (peer !== id) send("message",peer,message);
    sent++;
    return {id:message.id};
  }
  if (!path.startsWith("/files?name=") || outgoing.size >= 4) throw Error();
  const name = new URLSearchParams(path.slice(7)).get("name");
  if (!name || /[\\/\x00-\x1f]/.test(name)) throw Error();
  const message = me("send_file",{name,size:bytes.byteLength});
  const blocks = [], peers = new Map();
  for (let i = 0; i < Math.max(1,Math.ceil(bytes.byteLength/chunk)); i++) {
    blocks.push(me.chunk(message.id,i,new Uint8Array(bytes.slice(i*chunk,(i+1)*chunk))));
  }
  for (const [peer,label] of roster) if (peer !== id && label !== "Agent") {
    peers.set(peer,0);
    send("file",peer,message);
  }
  outgoing.set(message.id,{blocks,peers});
  sent++;
  return {id:message.id};
}

onmessage = ({data}) => {
  if (data.stop) return stop();
  if (data.roster) {
    try { accept(data.roster); } catch { stop(); }
  } else start(data).catch(()=>stop());
};
