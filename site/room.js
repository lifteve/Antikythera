const $ = id => document.getElementById(id);
const incoming = /^#join=([a-f0-9]{32})\.([a-f0-9]{64})$/.exec(location.hash);
const empty = $("payload").textContent;
let current, compiled;

function client(module) {
  const {exports: api} = new WebAssembly.Instance(module, {
    browser: {entropy(ptr, size) {
      crypto.getRandomValues(new Uint8Array(api.memory.buffer, ptr, size));
    }}
  });
  return (op, data = {}) => {
    const json = new TextEncoder().encode(JSON.stringify({...data, op}));
    if (json.length > 65536) throw Error("Request too large");
    const ptr = api.buffer();
    new Uint8Array(api.memory.buffer, ptr, json.length).set(json);
    const length = api.invoke(json.length);
    if (!length) throw Error("Rejected by room");
    return JSON.parse(new TextDecoder().decode(new Uint8Array(api.memory.buffer, ptr, length)));
  };
}

function show(panel, status) {
  for (const id of ["choose","invite","join","pending","chat"]) $(id).hidden = id !== panel;
  $("stop").hidden = !current;
  $("status").textContent = status;
  $("error").textContent = "";
}

function end(status, notify = true) {
  const room = current;
  current = null;
  clearTimeout(room?.timer);
  if (notify) room?.channel?.postMessage({type:"closed"});
  room?.channel?.close();
  $("log").replaceChildren();
  $("text").value = $("identity").textContent = "";
  $("guest").removeAttribute("href");
  $("copy").textContent = "Copy invite";
  $("payload").textContent = empty;
  $("summary").textContent = "Waiting for a message";
  show(incoming ? "join" : "choose", status);
}

function record(who, text, envelope, mine = false) {
  const p = document.createElement("p");
  const label = document.createElement("b");
  label.textContent = who;
  p.append(label, document.createTextNode(text));
  if (mine) p.className = "mine";
  const log = $("log");
  log.append(p);
  log.scrollTop = log.scrollHeight;
  $("summary").textContent = (mine ? "Sent" : "Verified") + " · " + envelope.id.slice(0, 12);
  $("payload").textContent = JSON.stringify(envelope, null, 2);
  $("payload").scrollTop = 0;
}

function live() {
  show("chat", "Connected · " + current.peer);
  $("text").focus();
}

function pending(r, request) {
  const {id, name} = r.me("request", request);
  r.peer = name;
  $("identity").textContent = name + " · " + id.slice(0, 16) + " requests access.";
  $("decision").hidden = false;
  show("pending", "Signature verified");
  $("approve").focus();
}

function route(r, packet) {
  if (r !== current) return;
  const {type, data} = packet;
  if (type === "closed") return end("Room closed", false);
  if (type === "denied") return end("Request declined", false);
  if (type === "hello" && r.offer && !r.peer) {
    r.channel.postMessage({type:"offer", data:r.offer});
  } else if (type === "offer" && incoming && !r.peer) {
    if (data.member.id !== incoming[2]) throw Error();
    const request = r.me("join", {offer:data, name:"Guest"});
    r.peer = "Host";
    r.id = request.member.id;
    clearTimeout(r.timer);
    $("identity").textContent = "Your guest ID · " + request.member.id.slice(0, 16);
    $("decision").hidden = true;
    show("pending", "Waiting for approval");
    r.channel.postMessage({type:"request", data:request});
  } else if (type === "request" && r.offer && !r.peer) {
    pending(r, data);
  } else if (type === "accepted" && incoming && data.id === r.id) {
    r.me("accept", data);
    live();
  } else if (type === "message") {
    const text = r.me("receive", {message:data});
    record(r.peer, text, data);
  }
}

async function start(mode) {
  if (current) return;
  const r = current = {};
  show(null, "Preparing keys…");
  try {
    compiled ??= await WebAssembly.compile(await (await fetch("./room.wasm")).arrayBuffer());
    if (current !== r) return;
    r.me = client(compiled);
    if (!incoming) r.offer = r.me("create");
    if (mode === "echo") {
      r.echo = client(compiled);
      return pending(r, r.echo("join", {offer:r.offer, name:"Echo"}));
    }
    const code = incoming ? incoming[1] : crypto.randomUUID().replaceAll("-", "");
    r.channel = new BroadcastChannel("antikythera-demo-" + code);
    r.channel.onmessage = event => {
      try { route(r, event.data); }
      catch { $("error").textContent = "An invalid or unauthorized packet was rejected."; }
    };
    if (incoming) {
      r.channel.postMessage({type:"hello"});
      r.timer = setTimeout(() => {
        if (current === r && !r.peer) end("Host unavailable", false);
      }, 10000);
    } else {
      $("guest").href = "#join=" + code + "." + r.offer.member.id;
      show("invite", "Waiting for a guest");
    }
  } catch {
    if (current === r) end("Could not start. Reload in a modern browser.");
  }
}

$("echo").onclick = () => start("echo");
$("pair").onclick = () => start("pair");
$("request").onclick = () => start("request");
$("stop").onclick = () => end("Stopped · keys discarded");
$("deny").onclick = () => {
  current.channel?.postMessage({type:"denied"});
  end("Request declined", false);
};
$("copy").onclick = async () => {
  try {
    await navigator.clipboard.writeText($("guest").href);
    $("copy").textContent = "Copied";
  } catch {
    $("error").textContent = "Use Copy link address on the guest link.";
  }
};
$("approve").onclick = () => {
  const r = current;
  const accepted = r.me("approve");
  if (r.echo) r.echo("accept", accepted);
  else r.channel.postMessage({type:"accepted",data:accepted});
  live();
  if (r.echo) {
    const message = r.echo("send", {text:"Echo is ready. Send me a test message."});
    record("Echo", r.me("receive", {message}), message);
  }
};
$("compose").onsubmit = event => {
  event.preventDefault();
  const r = current;
  const text = $("text").value.trim();
  if (!text || !r) return;
  try {
    const message = r.me("send", {text});
    if (r.echo) {
      const plain = r.echo("receive", {message});
      const reply = r.echo("send", {text:"Echo · " + plain});
      const response = r.me("receive", {message:reply});
      record("You", text, message, true);
      record("Echo", response, reply);
    } else {
      r.channel.postMessage({type:"message", data:message});
      record("You", text, message, true);
    }
    $("text").value = "";
    $("text").focus();
  } catch {
    $("error").textContent = "Message rejected. Restart the demo to create fresh keys.";
  }
};
window.addEventListener("pagehide", () => end("Room closed"));
if (incoming) {
  show("join", "Guest invitation");
  $("demo").scrollIntoView();
}
