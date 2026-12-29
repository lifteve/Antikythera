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
    if (json.length > 65536) throw Error("Request too large");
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
  $("empty").hidden = true;
  if (s.host) document.title = "(" + s.rows.size + ") Join requests";
}

function stop() {
  const s = session;
  if (!s) return;
  if (s.bus) {
    if (s.target) post(s.active ? "left" : "cancel", s.target);
    if (s.host) post("offline");
    s.bus.close();
  }
  clearInterval(s.timer);
  clearFile();
  s.receiving?.writer?.abort().catch(() => {});
  for (const url of s.urls) URL.revokeObjectURL(url);
  session = null;
  $("chat").close();
  $("list").replaceChildren();
  $("log").replaceChildren();
  $("payload").textContent = $("warning").textContent = $("error").textContent = "";
  $("text").value = "";
  $("inspect").hidden = true;
  $("inspect").open = false;
  $("choose").hidden = false;
  $("lobby").hidden = true;
  document.title = "Antikythera";
}

async function start(host, notice = "") {
  stop();
  const s = session = {host, rows: new Map(), files: new Map(), urls: []};
  $("choose").hidden = true;
  $("lobby").hidden = true;
  $("error").textContent = "";
  try {
    compiled ??= await WebAssembly.compile(await (await fetch("./room.wasm?v=4")).arrayBuffer());
    if (s !== session) return;
    s.bus = new BroadcastChannel("antikythera-demo-v4");
    s.id = crypto.randomUUID();
    if (host) {
      s.me = client(compiled);
      s.offer = s.me("create");
      s.id = s.offer.member.id;
    }
    $("title").textContent = host ? "Host " + short(s.id) : "Guest";
    document.title = $("title").textContent;
    $("status").textContent = notice + (host ? "Listening for guests. Keep this tab open." : "Choose a host in this browser to request access.");
    $("heading").textContent = host ? "Join requests" : "Available hosts";
    $("empty").textContent = host ? "No requests yet. Open a guest tab to join." : "No hosts found. Select Host in another tab.";
    $("links").hidden = !host;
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
      if (s.target && s.target !== "echo") {
        if (stale(s.last)) return start(host, "Connection timed out. ");
        post("ping", s.target);
      }
      if (s.active) return;
      if (host) post("online");
      for (const [id, item] of s.rows) if (stale(item.seen)) remove(id);
    }, 5000);
    post(host ? "online" : "discover");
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
  $("cancel").hidden = false;
  $("cancel").focus();
  $("status").textContent = "Contacting Host " + short(id) + "…";
  post("hello", id);
}

function enqueue(id, data) {
  const s = session;
  const verified = s.me("inspect", data);
  const label = id === "echo" ? "Echo" : "Guest " + short(verified.id);
  row(id, label, [
    ["Approve", () => {
      s.me("request", data);
      const approval = s.me("approve");
      s.target = id;
      if (id === "echo") s.echo("accept", approval);
      else post("accepted", id, approval);
      post("offline");
      openChat(label);
    }],
    ["Decline", () => {
      if (id !== "echo") post("declined", id);
      remove(id);
      $("title").focus();
    }]
  ]);
}

function route(s, {type, from, to, data}) {
  if (to && to !== s.id) return;
  if (!s.active && !s.host && type === "online" && valid(from)) {
    row(from, "Host " + short(from), [["Request access", () => request(from)]]);
    const item = s.rows.get(from);
    if (item) item.seen = Date.now();
    return;
  }
  if (!s.active && !s.host && type === "offline") {
    remove(from);
    if (from === s.target) start(false, "This room is no longer available. ");
    return;
  }
  if (!s.active && s.host && type === "discover") return post("online");
  if (to !== s.id) return;
  if (type === "ping" && (s.rows.has(from) || from === s.target)) {
    if (s.rows.has(from)) s.rows.get(from).seen = Date.now();
    return post("pong", from);
  }
  if (s.host && !s.active) {
    if (type === "hello") post("offer", from, s.offer);
    if (type === "join") enqueue(from, data);
    if (type === "cancel") remove(from);
    return;
  }
  if (!s.target || from !== s.target) return;
  if (type === "pong") s.last = Date.now();
  if (type === "left" || type === "cancel") return start(s.host, "The other tab left. ");
  if (s.active) {
    if (type === "message") record(s.me("receive", {message:data}), data, false);
    else transfer(s, type, data);
    return;
  }
  if (type === "declined") return start(false, "Request declined. ");
  if (type === "offer" && data.member.id === from && !s.guest) {
    const join = s.me("join", {offer:data, name:"Guest"});
    s.guest = join.member.id;
    $("title").textContent = "Guest " + short(s.guest);
    $("status").textContent = "Waiting for approval. Switch to the Host " + short(from) + " tab and approve your guest ID.";
    post("join", from, join);
  }
  if (type === "accepted" && s.guest && data.id === s.guest) {
    s.me("accept", data);
    openChat("Host " + short(from));
  }
}

function openChat(label) {
  const s = session;
  s.active = true;
  s.last = Date.now();
  s.sent = 0;
  s.rows.clear();
  $("list").replaceChildren();
  $("lobby").hidden = true;
  $("peer").textContent = label;
  $("avatar").textContent = label[0];
  document.title = "Chat · " + label;
  $("chat").showModal();
  $("text").focus();
}

function record(text, envelope, mine) {
  const bubble = document.createElement("p");
  if (mine) bubble.className = "mine";
  bubble.setAttribute("aria-label", (mine ? "You, " : $("peer").textContent + ", ") + text);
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
  const file = $("file").files[0];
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
      post("message", s.target, message);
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

function clearFile() {
  $("file").value = "";
  $("selection").hidden = true;
  $("filename").textContent = "";
  $("text").hidden = false;
  $("text").required = true;
}

$("attach").onclick = () => $("file").click();
$("clear").onclick = clearFile;
$("file").onchange = () => {
  const file = $("file").files[0];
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
};

function offerFile(s, file) {
  const message = s.me("send_file", {name:file.name, size:file.size});
  if (s.target === "echo") {
    const info = s.echo("receive_file", {message});
    fileRow(s, message, info, file, true);
  } else {
    post("file", s.target, message);
    fileRow(s, message, file, file, false);
  }
  s.sent++;
  clearFile();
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
  status.textContent = format(info.size) + (source && !echo ? " · Waiting for acceptance" : "");
  const progress = document.createElement("progress");
  progress.setAttribute("aria-label", "Transfer progress");
  progress.hidden = true;
  row.prepend(label, status, progress);
  const t = {id, name, size:info.size, source, echo, row, status, progress, index:0, parts:[]};
  s.files.set(id, t);
  if (!source || echo) {
    const accept = document.createElement("button");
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
}

function nextChunk(s, t) {
  t.status.textContent = "Receiving · " + format(t.size);
  if (t.echo) sendChunk(s, t);
  else post("pull", s.target, {id:t.id, index:t.index});
}

function fail(s, t) {
  if (!t || s !== session) return;
  t.writer?.abort().catch(() => {});
  t.status.textContent = "Transfer failed. Send the file again.";
  t.parts = [];
  t.progress.hidden = true;
  s.files.delete(t.id);
  if (s.receiving === t) s.receiving = null;
  if (!t.echo) post("failed", s.target, {id:t.id});
}

async function sendChunk(s, t) {
  if (t.reading) return;
  t.reading = true;
  try {
    const offset = t.index * CHUNK;
    const bytes = await t.source.slice(offset, offset + CHUNK).arrayBuffer();
    if (s !== session || !s.files.has(t.id)) return;
    const data = s.me.chunk(t.id, t.index, new Uint8Array(bytes));
    t.reading = false;
    if (t.echo) return receiveChunk(s, t, data);
    post("block", s.target, {id:t.id, index:t.index, data});
    t.index++;
    updateProgress(t);
  } catch { fail(s, t); }
}

function updateProgress(t) {
  t.progress.hidden = false;
  t.progress.value = Math.min(1, t.index * CHUNK / Math.max(1, t.size));
  t.status.textContent = Math.round(100 * t.progress.value) + "% · " + format(t.size);
}

async function receiveChunk(s, t, data) {
  if (t.writing) return;
  t.writing = true;
  try {
    const bytes = (t.echo ? s.echo : s.me).chunk(t.id, t.index, data);
    if (t.writer) await t.writer.write(bytes);
    else t.parts.push(new Blob([bytes]));
    if (s !== session || !s.files.has(t.id)) return;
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
    if (!t.echo) post("done", s.target, {id:t.id});
    $("log").scrollTop = $("log").scrollHeight;
  } catch { fail(s, t); }
}

function transfer(s, type, data) {
  if (type === "file") {
    fileRow(s, data, s.me("receive_file", {message:data}), null, false);
    return;
  }
  const t = s.files.get(data?.id);
  if (!t || t.echo) return;
  if (type === "failed") return fail(s, t);
  if (type === "done" && t.source && t.index && t.index * CHUNK >= t.size) {
    t.status.textContent = format(t.size) + " · Received";
    t.progress.hidden = true;
    s.files.delete(t.id);
  }
  if (data.index !== t.index) return;
  if (type === "pull" && t.source) sendChunk(s, t);
  if (type === "block" && s.receiving === t && data.data instanceof Uint8Array) {
    receiveChunk(s, t, data.data);
  }
}

if (location.hash === "#guest") start(false);
