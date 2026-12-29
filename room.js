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
  const s = session = {host, rows: new Map()};
  $("choose").hidden = true;
  $("lobby").hidden = true;
  $("error").textContent = "";
  try {
    compiled ??= await WebAssembly.compile(await (await fetch("./room.wasm?v=2")).arrayBuffer());
    if (s !== session) return;
    s.bus = new BroadcastChannel("antikythera-demo-v2");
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
}

$("compose").onsubmit = event => {
  event.preventDefault();
  const s = session;
  const text = $("text").value.trim();
  if (!s?.active || !text) return;
  if (s.sent >= 256) {
    $("warning").textContent = "Message limit reached. Leave and start another room.";
    return;
  }
  try {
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
if (location.hash === "#guest") start(false);
