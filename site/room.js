const $ = id => document.getElementById(id);
let compiled, session;
const short = id => id.slice(0, 8);
const valid = id => typeof id === "string" && /^[a-f0-9]{64}$/.test(id);

function client(module) {
  const {exports: api} = new WebAssembly.Instance(module, {
    browser: {entropy(ptr, size) {
      crypto.getRandomValues(new Uint8Array(api.memory.buffer, ptr, size));
    }}
  });
  const call = (op, data = {}) => {
    const json = new TextEncoder().encode(JSON.stringify({...data, op}));
    if (json.length > 196608) throw Error("Request too large");
    const ptr = api.buffer();
    new Uint8Array(api.memory.buffer, ptr, json.length).set(json);
    const length = api.invoke(json.length);
    if (!length) throw Error("Rejected by room");
    return JSON.parse(new TextDecoder().decode(new Uint8Array(api.memory.buffer, ptr, length)));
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

function post(type, to, data) {
  session.bus.postMessage({type, from: session.id, to, data});
}

function remove(id) {
  const s = session;
  s.rows.get(id)?.element.remove();
  s.rows.delete(id);
  count(s);
  $("empty").hidden = s.rows.size > 0;
  document.title = s.host && s.rows.size ? "(" + s.rows.size + ") Join requests" : $("title").textContent;
}

function row(id, label, actions) {
  const s = session;
  if (s.rows.has(id) || s.rows.size >= 32) return;
  const element = document.createElement("li");
  const name = document.createElement("strong");
  name.textContent = label;
  element.append(name);
  for (const [text, fn] of actions) {
    const button = document.createElement("button");
    button.textContent = text;
    button.setAttribute("aria-label", text + " " + label);
    if (text !== "Decline") button.className = "primary";
    button.onclick = fn;
    element.append(button);
  }
  s.rows.set(id, {element, seen: Date.now()});
  $("list").append(element);
  count(s);
  $("empty").hidden = true;
  if (s.host) document.title = "(" + s.rows.size + ") Join requests";
}

function stop() {
  const s = session;
  if (!s) return;
  hideKeys();
  if (s.bus) {
    if (s.target) post(s.active ? "left" : "cancel", s.target);
    if (s.host) post("offline");
    s.bus.close();
  }
  if (s.bridge) {
    s.bridge.postMessage({type:"closed"});
    s.bridge.close();
  }
  $("setup").hidden = $("agentPrivacy").hidden = true;
  clearInterval(s.timer);
  clearFile();
  s.receiving?.writer?.abort().catch(() => {});
  for (const url of s.urls) URL.revokeObjectURL(url);
  session = null;
  $("chat").close();
  $("list").replaceChildren();
  $("empty").before($("list"));
  $("participants").replaceChildren();
  $("log").replaceChildren();
  $("payload").textContent = $("warning").textContent = $("error").textContent = "";
  $("text").value = "";
  $("inspect").hidden = true;
  $("inspect").open = false;
  $("choose").hidden = false;
  $("lobby").hidden = true;
  document.title = "Antikythera";
}

async function start(host, notice = "", agentSetup = false, bridge = null) {
  stop();
  const s = session = {host, agentSetup, bridge, people:new Map(), seen:new Map(), rows: new Map(), files: new Map(), urls: []};
  $("choose").hidden = true;
  $("lobby").hidden = true;
  $("error").textContent = "";
  try {
    compiled ??= await WebAssembly.compile(
      Uint8Array.from(atob($("wasm").textContent), c => c.charCodeAt(0))
    );
    if (s !== session) return;
    s.bus = new BroadcastChannel("antikythera-demo-v8");
    s.id = crypto.randomUUID();
    if (host) {
      s.me = client(compiled);
      s.offer = s.me("create");
      s.id = s.offer.member.id;
    }
    $("title").textContent = host ? "Host " + short(s.id) : (agentSetup || bridge) ? "Agent" : "Guest";
    document.title = $("title").textContent;
    $("status").textContent = notice + (host ? "Listening for guests. Keep this tab open." : "Choose a host in this browser to request access.");
    $("heading").textContent = host ? "Join requests" : "Available hosts";
    $("empty").textContent = host ? "No requests yet. Open a guest tab to join." : "No hosts found. Select Host in another tab.";
    $("links").hidden = !host;
    $("agentPrivacy").hidden = !(agentSetup || bridge);
    if (agentSetup) $("status").textContent = "Select the host your local agent should request to join.";
    if (bridge) $("status").textContent = "Preparing the agent request…";
    $("cancel").hidden = true;
    $("empty").hidden = $("list").hidden = $("heading").hidden = false;
    $("lobby").hidden = false;
    $("title").focus({preventScroll:true});
    $("demo").scrollIntoView({block:"start"});
    s.bus.onmessage = event => {
      if (s !== session) return;
      try { route(s, event.data); }
      catch { $(s.active ? "warning" : "error").textContent = "Rejected an invalid message."; }
    };
    s.timer = setInterval(() => {
      const stale = time => Date.now() - time > 75000;
      if (s.bridge && (!window.opener || window.opener.closed || Date.now() - s.heartbeat > 90000)) {
        return start(false,"Agent disconnected. ");
      }
      if (s.target && s.target !== "echo") {
        if (stale(s.last)) return start(host, "Connection timed out. ");
        post("ping", s.target);
      }
      if (s.target === "echo" || (!host && s.active)) return;
      for (const [id, time] of s.seen) if (stale(time)) depart(s, id);
      if (host) post("online");
      for (const [id, item] of s.rows) if (stale(item.seen)) remove(id);
    }, 5000);
    if (!bridge) post(host ? "online" : "discover");
  } catch {
    if (s !== session) return;
    stop();
    $("error").textContent = "Unable to start. Reload in a browser with WebAssembly and BroadcastChannel.";
  }
}

function request(id) {
  const s = session;
  s.target = id;
  s.last = Date.now();
  s.me = client(compiled);
  $("list").hidden = $("heading").hidden = true;
  $("cancel").textContent = "Cancel request";
  $("cancel").hidden = false;
  $("cancel").focus();
  $("status").textContent = "Contacting Host " + short(id) + "…";
  post("hello", id);
}

const fileAgent = "Agent with files";
function enqueue(id, data) {
  const s = session;
  const verified = s.me("inspect", data);
  const echo = id === "echo";
  if (!echo && verified.id !== id) return;
  const agent = verified.name === "Agent" || verified.name === fileAgent;
  const label = echo ? "Echo" : (agent ? verified.name + " " : "Guest ") + short(id);
  if (agent) {
    $("agentPrivacy").hidden = false;
    $("agentNotice").hidden = false;
  }
  row(id, label, [
    ["Approve", () => {
      if (s.people.size >= 16) {
        $(s.active ? "warning" : "error").textContent = "Room full (16 members).";
        return;
      }
      s.me("request", data);
      const approval = s.me("approve");
      remove(id);
      if (echo) {
        s.target = "echo";
        s.echo("accept", approval);
        post("offline");
        for (const key of s.rows.keys()) remove(key);
      } else {
        remove("echo");
        s.seen.set(id, Date.now());
      }
      publish(s, approval);
    }],
    ["Decline", () => {
      if (!echo) post("declined", id);
      remove(id);
    }]
  ]);
  if (s.active) {
    $("roster").open = true;
    $("list").scrollIntoView({block:"nearest"});
  }
}

function publish(s, roster) {
  if (s.target !== "echo") {
    for (const member of roster.members.slice(1)) post("roster", member.id, roster);
  }
  display(s, roster);
}

function depart(s, id) {
  if (!s.seen.delete(id)) return;
  publish(s, s.me("remove", {id}));
}

function count(s) {
  $("count").textContent = "Members (" + s.people.size + ")" +
    (s.host && s.rows.size ? " · " + s.rows.size + " pending" : "");
}

function display(s, roster) {
  const people = new Map();
  s.agents = new Set(roster.members.filter(m => m.label === "Agent" || m.label === fileAgent).map(m => m.id));
  $("agentNotice").hidden = !s.agents.size;
  s.textOnly = new Set(roster.members.filter(m => m.label === "Agent").map(m => m.id));
  const nodes = roster.members.map(({id,label}, i) => {
    const name = i === 0 ? "Host " + short(id) :
      s.target === "echo" ? "Echo" : (s.agents.has(id) ? label + " " : "Guest ") + short(id);
    people.set(id, name);
    const item = document.createElement("span");
    item.title = id;
    item.textContent = name + (s.id === id ? " (you)" : "");
    if (id === s.id) item.className = "self";
    return item;
  });
  s.people = people;
  $("participants").replaceChildren(...nodes);
  count(s);
  $("inviteAgent").hidden = $("inviteMore").hidden = people.size >= 16;
  const alone = people.size < 2;
  $("text").disabled = $("attach").disabled = $("sample").disabled =
    $("compose").querySelector('button[aria-label="Send"]').disabled = alone;
  $("attach").disabled = $("sample").disabled = people.size - s.textOnly.size < 2;
  if ($("attach").disabled) clearFile();
  $("warning").textContent = alone ? "Waiting for another guest." : "";
  for (const t of s.files.values()) {
    if (t.echo) continue;
    if (t.source) {
      for (const id of t.recipients.keys()) if (!people.has(id)) finishPeer(s,t,id,false);
    } else if (!people.has(t.sender)) fail(s,t);
  }
  if (s.active) return;
  s.active = true;
  s.last = Date.now();
  s.sent = 0;
  if (s.bridge) {
    $("status").textContent = "Connected to Host " + short(s.target) + ". Leave this tab open for the agent.";
    $("cancel").textContent = "Disconnect agent";
    s.bridge.postMessage({type:"approved"});
    return;
  }
  if (s.host) $("requests").append($("list"));
  else s.rows.clear();
  $("lobby").hidden = true;
  $("roster").open = true;
  $("admit").hidden = !s.host || s.target === "echo";
  $("peer").textContent = "Room " + short(roster.members[0].id);
  $("self").textContent = people.get(s.id);
  $("avatar").textContent = s.host ? "H" : "G";
  document.title = $("peer").textContent;
  $("chat").showModal();
  $("text").focus();
}

function route(s, {type, from, to, data}) {
  if (to && to !== s.id) return;
  if (s.target === "echo") return;
  if (!s.active && !s.host && type === "online" && valid(from)) {
    if (s.bridge) return;
    row(from, "Host " + short(from), s.agentSetup ?
      [["Set up agent", () => setupAgent(from)]] : [["Request access", () => request(from)]]);
    const item = s.rows.get(from);
    if (item) item.seen = Date.now();
    return;
  }
  if (!s.host && type === "offline") {
    if (from === s.target) return start(false, "Host closed the room. ");
    if (!s.active) remove(from);
    return;
  }
  if (s.host && type === "discover") return post("online");
  if (to !== s.id) return;
  if (s.host) {
    if (type === "hello") return post("offer", from, s.offer);
    if (type === "join") return enqueue(from, data);
    if (type === "cancel" || type === "left") {
      remove(from);
      return depart(s, from);
    }
    if (type === "ping" && (s.rows.has(from) || s.seen.has(from))) {
      if (s.rows.has(from)) s.rows.get(from).seen = Date.now();
      if (s.seen.has(from)) s.seen.set(from, Date.now());
      return post("pong", from);
    }
  }
  if (!s.host && from === s.target) {
    if (type === "pong") s.last = Date.now();
    if (type === "declined" && !s.active) return start(false, "Request declined. ");
    if (type === "offer" && data.member.id === from && !s.guest) {
      const join = s.me("join", {offer:data, name:s.fileAccess ? fileAgent : s.bridge ? "Agent" : "Guest"});
      s.id = s.guest = join.member.id;
      $("title").textContent = (s.bridge ? "Agent " : "Guest ") + short(s.id);
      s.bridge?.postMessage({type:"pending",id:s.id});
      $("status").textContent = "Waiting for approval. Switch to the Host " + short(from) + " tab and approve your guest ID.";
      return post("join", from, join);
    }
    if (type === "roster" && s.guest) {
      s.me("accept", data);
      return display(s, data);
    }
  }
  if (!s.active || !s.people.has(from) || from === s.id) return;
  if ((type === "message" || type === "file") && data.sender !== from) return;
  if (type === "message") {
    const text = s.me("receive", {message:data});
    if (s.bridge) s.bridge.postMessage({type:"message",sender:from,text});
    else record(text, data, false);
  } else if (!s.bridge || s.fileAccess) transfer(s, type, data, from);
}

function record(text, envelope, mine) {
  const bubble = document.createElement("div");
  bubble.className = "bubble";
  if (mine) bubble.classList.add("mine");
  const author = session.people.get(envelope.sender);
  if (!mine) {
    const by = document.createElement("b");
    by.className = "author";
    by.textContent = author;
    bubble.append(by);
  }
  bubble.setAttribute("aria-label", (mine ? "You, " : author + ", ") + text);
  const time = document.createElement("time");
  const now = new Date();
  time.dateTime = now.toISOString();
  time.textContent = now.toLocaleTimeString([], {hour:"2-digit", minute:"2-digit"});
  bubble.append(document.createTextNode(text), time);
  $("log").append(bubble);
  $("log").scrollTop = $("log").scrollHeight;
  $("inspect").hidden = false;
  $("payload").textContent = JSON.stringify(envelope, null, 2);
  return bubble;
}

$("compose").onsubmit = event => {
  event.preventDefault();
  const s = session;
  const text = $("text").value.trim();
  const file = s?.sample || $("file").files[0];
  if (!s?.active || (!file && !text)) return;
  if (s.sent >= 256) {
    $("warning").textContent = "Message limit reached. Leave and start another room.";
    return;
  }
  try {
    if (file) return offerFile(s, file);
    const message = s.me("send", {text});
    if (s.target === "echo") {
      const reply = s.echo("send", {text:"Echo · " + s.echo("receive", {message})});
      const plain = s.me("receive", {message:reply});
      record(text, message, true);
      record(plain, reply, false);
    } else {
      for (const id of s.people.keys()) if (id !== s.id) post("message", id, message);
      record(text, message, true);
    }
    s.sent++;
    $("text").value = "";
    $("text").focus();
  } catch {
    $("warning").textContent = "Message rejected. Leave and try a new room.";
  }
};

$("echo").onclick = () => {
  const s = session;
  if (!s.rows.has("echo")) {
    s.echo = client(compiled);
    enqueue("echo", s.echo("join", {offer:s.offer, name:"Echo"}));
  }
};
$("host").onclick = () => start(true);
$("guest").onclick = () => start(false);
$("cancel").onclick = () => start(false, "Request cancelled. ");
$("back").onclick = () => {
  stop();
  history.replaceState(null, "", "#demo");
  $("host").focus();
};
$("leave").onclick = () => start(session.host, "Chat ended. ");
$("chat").oncancel = event => {
  event.preventDefault();
  $("leave").click();
};
window.addEventListener("pagehide", stop);
const CHUNK = 10 * 1024 * 1024;
const format = size => size < 1024 ? size + " B" : size < 1048576 ?
  Math.ceil(size / 1024) + " KiB" : (size / 1048576).toFixed(1) + " MiB";

function hideKeys() {
  for (const button of document.querySelectorAll('.key-info button[aria-expanded="true"]')) button.click();
}
document.addEventListener("visibilitychange", () => { if (document.hidden) hideKeys(); });

function clearFile() {
  if (session) session.sample = null;
  $("sample").hidden = false;
  $("file").value = "";
  $("selection").hidden = true;
  $("filename").textContent = "";
  $("text").hidden = false;
  $("text").required = true;
}

$("attach").onclick = () => $("file").click();
$("clear").onclick = clearFile;
$("sample").onclick = () => {
  clearFile();
  const unit = new Blob([new Uint8Array(1024 * 1024)]);
  session.sample = new File(Array(21).fill(unit), "demo-21MiB.bin");
  selectFile(session.sample);
};
$("file").onchange = () => {
  session.sample = null;
  selectFile($("file").files[0]);
};
function selectFile(file) {
  $("sample").hidden = true;
  $("warning").textContent = "";
  if (!file) return clearFile();
  if (file.size > 100 * CHUNK) {
    clearFile();
    $("warning").textContent = "Choose a file up to 1,000 MiB.";
    return;
  }
  $("filename").textContent = file.name + " · " + format(file.size);
  $("selection").hidden = false;
  $("text").hidden = true;
  $("text").required = false;
}

const icons = {
  Split: "M3 4h7v16H3zM14 4h7v4h-7zM14 10h7v4h-7zM14 16h7v4h-7z",
  Encrypt: "M5 10h14v11H5zM8 10V7a4 4 0 0 1 8 0v3M12 14v3",
  Store: "M3 5h18v6H3zM3 14h18v6H3zM6 8h2M6 17h2",
  Fetch: "M4 15v5h16v-5M12 3v12M7 10l5 5 5-5",
  Decrypt: "M5 10h14v11H5zM8 10V7a4 4 0 0 1 8-1M12 14v3",
  Assemble: "M5 3h9l5 5v13H5zM14 3v6h5M8 15l3 3 5-6"
};

function drawFlow(t, client, upload) {
  const view = $("transfer-view").content.firstElementChild.cloneNode(true);
  const stages = view.querySelector(".stages");
  const blocks = view.querySelector(".blocks");
  const counter = view.querySelector(".counter");
  const labels = upload ? ["Split","Encrypt","Store"] : ["Fetch","Decrypt","Assemble"];
  for (const label of labels) {
    const node = document.createElement("span");
    const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    const path = document.createElementNS(svg.namespaceURI, "path");
    svg.setAttribute("viewBox","0 0 24 24");
    svg.setAttribute("aria-hidden","true");
    path.setAttribute("d", icons[label]);
    svg.append(path);
    node.append(svg, label);
    stages.append(node);
  }
  t.count = Math.max(1, Math.ceil(t.size / CHUNK));
  for (let i = 0; i < t.count; i++) {
    const block = document.createElement("i");
    if (!upload) block.className = "sealed";
    blocks.append(block);
  }
  const key = view.querySelector(".key-info");
  key.setAttribute("aria-live", "off");
  const digest = client("fingerprint", {id:t.id});
  key.querySelector("summary code").textContent = digest.slice(0,12) + "…";
  key.querySelector(".digest").textContent = digest;
  const reveal = key.querySelector("button");
  const secret = key.querySelector(".secret");
  let timer;
  function hide() {
    clearTimeout(timer);
    secret.textContent = "";
    secret.hidden = true;
    reveal.textContent = "Show demo key";
    reveal.setAttribute("aria-expanded", "false");
  }
  key.ontoggle = () => { if (!key.open) hide(); };
  reveal.onclick = () => {
    if (!secret.hidden) return hide();
    secret.textContent = client("demo_key", {id:t.id});
    secret.hidden = false;
    reveal.textContent = "Hide demo key";
    reveal.setAttribute("aria-expanded", "true");
    timer = setTimeout(hide, 15000);
  };
  t.row.insertBefore(view, t.row.querySelector("time"));
  counter.textContent = t.count + (t.count === 1 ? " chunk" : " chunks") + " · Up to 10 MiB each";
  return (index, phase) => {
    const done = phase === 3;
    for (const [i, node] of Array.from(stages.children).entries()) {
      node.className = i < phase ? "complete" : i === phase ? "current" : "";
    }
    if (phase < 0) {
      counter.textContent = "Stopped";
      return;
    }
    blocks.children[index].className = done ? (upload ? "sealed" : "plain") : "busy";
    const action = done ? (upload ? "encrypted in this tab" : "verified and joined") : labels[phase];
    counter.textContent = "Chunk " + (index + 1) + " / " + t.count + " · " + action;
  };
}

// Allow short transfers and the first chunk to paint between real operations, even for a tiny file.
async function step(s, t, index, phase) {
  t.paint(index, phase);
  if ((!index || t.count <= 3) && !document.hidden && !matchMedia("(prefers-reduced-motion: reduce)").matches) {
    await new Promise(resolve => setTimeout(resolve, 320));
  }
  if (s !== session || !s.files.has(t.id)) throw Error("Stopped");
}

function offerFile(s, file) {
  let pending = 0;
  for (const item of s.files.values()) if (item.source || item.echo) pending += item.size;
  if (pending + file.size > CHUNK * 100) {
    $("warning").textContent = "Finish pending transfers first. This tab holds up to 1,000 MiB of outgoing files.";
    return;
  }
  const message = s.me("send_file", {name:file.name, size:file.size});
  const t = fileRow(s, message, file, true, s.target === "echo");
  s.sent++;
  clearFile();
  prepare(s, t, file, message);
}

async function prepare(s, t, file, message) {
  try {
    for (let i = 0; i < t.count; i++) {
      await step(s, t, i, 0);
      const bytes = await file.slice(i * CHUNK, (i + 1) * CHUNK).arrayBuffer();
      await step(s, t, i, 1);
      const data = s.me.chunk(t.id, i, new Uint8Array(bytes));
      await step(s, t, i, 2);
      t.storage.push(new Blob([data]));
      t.paint(i, 3);
      updateProgress(t, i + 1);
    }
    t.ready = true;
    t.progress.hidden = true;
    t.status.textContent = format(t.size) + " · Stored in this tab";
    if (t.echo) {
      const info = s.echo("receive_file", {message});
      const incoming = fileRow(s, message, info, false, true);
      incoming.storage = t.storage;
      incoming.sentRow = t.status;
    } else {
      for (const id of t.recipients.keys()) post("file", id, message);
    }
  } catch { fail(s, t); }
}

function fileRow(s, message, info, source, echo) {
  const {id} = message;
  const name = info.name.replace(/[\\/\x00-\x1f\u202a-\u202e\u2066-\u2069]/g, "_");
  const row = record("", message, !!source);
  row.classList.add("file");
  row.removeAttribute("aria-label");
  const label = document.createElement("b");
  label.textContent = name;
  const status = document.createElement("small");
  status.textContent = format(info.size) + (source && !echo ? " · Preparing" : "");
  const progress = document.createElement("progress");
  progress.setAttribute("aria-label", "Transfer progress");
  progress.hidden = true;
  row.querySelector("time").before(label, status, progress);
  const t = {id, name, size:info.size, source, echo, row, status, progress, index:0, parts:[], storage:[]};
  t.sender = message.sender;
  if (source && !echo) {
    t.recipients = new Map();
    for (const id of s.people.keys()) if (id !== s.id && !s.textOnly.has(id)) t.recipients.set(id, {index:0});
    t.total = t.recipients.size;
    t.delivered = 0;
  }
  t.paint = drawFlow(t, echo && !source ? s.echo : s.me, source);
  s.files.set(id, t);
  if (s.bridge) {
    s.bridge.postMessage({type:"attachment",id,name,size:t.size,sender:t.sender});
  } else if (!source) {
    const accept = document.createElement("button");
    accept.className = "receive";
    accept.textContent = echo ? "Receive as Echo" : "Receive file";
    row.append(accept);
    accept.onclick = async () => {
      if (s.receiving) {
        $("warning").textContent = "Finish the current download first.";
        return;
      }
      s.receiving = t;
      accept.disabled = true;
      try {
        if (t.size > 64 * 1024 * 1024 && window.showSaveFilePicker) {
          const handle = await window.showSaveFilePicker({suggestedName:name});
          if (s !== session) return;
          t.writer = await handle.createWritable();
          if (s !== session) return void t.writer.abort().catch(() => {});
        }
      } catch {
        s.receiving = null;
        accept.disabled = false;
        status.textContent = "File not saved. Choose a destination to continue.";
        return;
      }
      accept.remove();
      $("warning").textContent = "";
      nextChunk(s, t);
    };
  }
  $("log").scrollTop = $("log").scrollHeight;
  return t;
}

async function nextChunk(s, t) {
  try { await step(s, t, t.index, 0); } catch { return; }
  t.status.textContent = "Receiving · " + format(t.size);
  if (t.echo) sendChunk(s, t);
  else post("pull", t.sender, {id:t.id, index:t.index});
}

function fail(s, t) {
  if (!t || s !== session) return;
  t.writer?.abort().catch(() => {});
  if (s.bridge) s.bridge.postMessage({type:"unavailable",id:t.id});
  t.status.textContent = "Transfer failed. Send the file again.";
  t.paint(t.index, -1);
  t.storage = [];
  t.parts = [];
  t.progress.hidden = true;
  s.files.delete(t.id);
  if (s.receiving === t) s.receiving = null;
  t.row.querySelector("button.receive")?.remove();
  if (!t.echo && !t.source) post("failed", t.sender, {id:t.id});
}

function finishPeer(s, t, id, received) {
  if (!t.recipients.delete(id)) return;
  if (received) t.delivered++;
  t.status.textContent = format(t.size) + " · Received " + t.delivered + "/" + t.total;
  if (!t.recipients.size) {
    t.storage = [];
    s.files.delete(t.id);
    if (t.delivered < t.total) t.status.textContent += " · Transfer incomplete";
  }
}

async function sendChunk(s, t, to) {
  const peer = t.echo ? t : t.recipients.get(to);
  if (!peer || peer.reading) return;
  peer.reading = true;
  try {
    const bytes = await t.storage[peer.index].arrayBuffer();
    if (s !== session || !s.files.has(t.id)) return;
    const data = new Uint8Array(bytes);
    peer.reading = false;
    if (t.echo) {
      t.storage[t.index] = null;
      return receiveChunk(s, t, data);
    }
    if (!t.recipients.has(to)) return;
    post("block", to, {id:t.id, index:peer.index, data});
    peer.index++;
  } catch {
    if (s !== session) return;
    if (t.echo) return fail(s,t);
    post("failed", to, {id:t.id});
    finishPeer(s,t,to,false);
  }
}

function updateProgress(t, completed = t.index) {
  t.progress.hidden = false;
  t.progress.value = Math.min(1, completed * CHUNK / Math.max(1, t.size));
  t.status.textContent = Math.round(100 * t.progress.value) + "% · " + format(t.size);
}

async function receiveChunk(s, t, data) {
  if (t.writing) return;
  t.writing = true;
  try {
    await step(s, t, t.index, 1);
    const bytes = (t.echo ? s.echo : s.me).chunk(t.id, t.index, data);
    await step(s, t, t.index, 2);
    if (t.writer) await t.writer.write(bytes);
    else t.parts.push(new Blob([bytes]));
    if (s !== session || !s.files.has(t.id)) return;
    t.paint(t.index, 3);
    t.index++;
    updateProgress(t);
    t.writing = false;
    if (t.index * CHUNK < t.size) return nextChunk(s, t);
    if (t.writer) await t.writer.close();
    if (s !== session || !s.files.has(t.id)) return;
    if (!t.writer) {
      const link = document.createElement("a");
      link.href = URL.createObjectURL(new Blob(t.parts, {type:"application/octet-stream"}));
      s.urls.push(link.href);
      link.download = t.name;
      link.textContent = "Download";
      t.row.append(link);
    }
    t.status.textContent = format(t.size) + (t.writer ? " · Verified and saved" : " · Verified");
    t.progress.hidden = true;
    s.receiving = null;
    s.files.delete(t.id);
    if (t.echo) t.sentRow.textContent = format(t.size) + " · Received";
    else post("done", t.sender, {id:t.id});
    $("log").scrollTop = $("log").scrollHeight;
  } catch { fail(s, t); }
}

function transfer(s, type, data, from) {
  if (type === "file") {
    fileRow(s, data, s.me("receive_file", {message:data}), null, false);
    return;
  }
  const t = s.files.get(data?.id);
  if (!t || t.echo || (t.source && !t.ready)) return;
  if (t.source) {
    const peer = t.recipients.get(from);
    if (!peer) return;
    if (type === "failed") finishPeer(s,t,from,false);
    if (type === "done" && peer.index === t.count) finishPeer(s,t,from,true);
    if (type === "pull" && data.index === peer.index && peer.index < t.count) sendChunk(s,t,from);
    return;
  }
  if (from !== t.sender) return;
  if (type === "failed") return fail(s,t);
  if (data.index !== t.index) return;
  if (type === "block" && s.receiving === t && data.data instanceof Uint8Array) {
    receiveChunk(s, t, data.data);
  }
}

function setupAgent(id) {
  const update = () => {
    $("command").textContent = "node demo/agent.mjs " + id + ($("agentFiles").checked ? " --files" : "");
    $("copyCommand").textContent = "Copy command";
  };
  $("agentFiles").checked = false;
  $("agentFiles").onchange = update;
  update();
  $("setup").hidden = false;
  $("status").textContent = "Selected Host " + short(id);
  $("setup").scrollIntoView({block:"nearest"});
}
$("copyCommand").onclick = async () => {
  try {
    await navigator.clipboard.writeText($("command").textContent);
    $("copyCommand").textContent = "Copied";
  } catch { $("copyCommand").textContent = "Select the command to copy"; }
};
$("agent").onclick = () => start(false, "", true);

// Only a tab opened by the local helper can bind this disposable Agent identity.
function downloadForAgent(s, id) {
  const t = s.files.get(id);
  if (!t || s.receiving || !s.people.has(t.sender)) {
    return s.bridge.postMessage({type:"unavailable",id});
  }
  s.receiving = t;
  // Do not pull another encrypted chunk until the local process accepts this one.
  t.writer = {
    write(bytes) {
      return new Promise((resolve, reject) => {
        const timer = setTimeout(() => fail(s,t), 30000);
        t.ack = ok => {
          clearTimeout(timer);
          delete t.ack;
          if (ok) resolve();
          else reject(Error("Agent disconnected"));
        };
        s.bridge.postMessage({type:"chunk",id,index:t.index,bytes},[bytes.buffer]);
      });
    },
    async abort() { t.ack?.(false); },
    async close() { s.bridge.postMessage({type:"complete",id}); }
  };
  nextChunk(s,t);
}

function connectAgent(port, nonce) {
  const origin = "http://127.0.0.1:" + port;
  const parent = window.opener;
  history.replaceState(null, "", "#demo");
  if (!parent || port > 65535 || window !== top) return;
  $("choose").hidden = true;
  $("error").textContent = "Connecting to local agent…";
  const timeout = setTimeout(() => {
    window.removeEventListener("message", bind);
    $("error").textContent = "Agent unavailable. Restart the local command.";
  }, 15000);
  async function bind(event) {
    if (event.origin !== origin || event.source !== parent || event.data?.nonce !== nonce ||
        !valid(event.data.host) || event.ports.length !== 1) return;
    clearTimeout(timeout);
    window.removeEventListener("message", bind);
    const link = event.ports[0];
    await start(false, "", false, link);
    const s = session;
    if (s?.bridge !== link) return;
    s.heartbeat = Date.now();
    s.fileAccess = event.data.files === true;
    link.onmessage = ({data}) => {
      if (session !== s) return;
      if (data.type === "disconnect") return start(false, "Agent disconnected. ");
      if (data.type === "heartbeat") {
        s.heartbeat = Date.now();
        return;
      }
      if (s.active && s.fileAccess && valid(data.id)) {
        if (data.type === "download") return downloadForAgent(s,data.id);
        const t = s.receiving;
        if (data.type === "ack" && t?.id === data.id && data.index === t.index) t.ack?.(true);
        return;
      }
      if (!s.active || data.type !== "send" || typeof data.text !== "string" ||
          !data.text.trim() || data.text.length > 500) return;
      try {
        if (s.sent >= 256) throw Error();
        const message = s.me("send", {text:data.text});
        for (const id of s.people.keys()) if (id !== s.id) post("message", id, message);
        s.sent++;
        link.postMessage({type:"sent"});
      } catch { start(false, "Agent send failed. "); }
    };
    request(event.data.host);
  }
  window.addEventListener("message", bind);
  parent.postMessage(nonce, origin);
}

const pairing = /^#bridge=([1-9][0-9]{0,4})\.([0-9a-f-]{36})$/.exec(location.hash);
if (pairing) connectAgent(Number(pairing[1]),pairing[2]);
else if (location.hash === "#guest") start(false);
else if (location.hash === "#agent") start(false, "", true);
