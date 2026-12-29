const $ = selector => document.querySelector(selector);
const token = location.hash.slice(1);
history.replaceState(null, "", "/");
const log = $("#log"), status = $("#status"), field = $("input");
let me, cursor = 0, sending = false, connected = false, roster = "";

async function api(path, body = {}, signal) {
  const response = await fetch(path, {
    signal, method:"POST", mode:"same-origin", redirect:"error", cache:"no-store",
    headers:{"Authorization":"Bearer " + token, "Content-Type":"application/json"},
    body:JSON.stringify(body)
  });
  if (!response.ok) throw Error("Request failed");
  return response;
}

function enable() {
  field.disabled = !connected;
  $("form button").disabled = !connected || sending;
}

$("#toggle").onclick = () => {
  const list = $("#roster");
  list.hidden = !list.hidden;
  $("#toggle").setAttribute("aria-expanded", String(!list.hidden));
};

async function refresh(signal) {
  const state = await (await api("/members", {}, signal)).json();
  me = state.me;
  $("#room").textContent = "Room " + state.room.slice(0, 10);
  $("#toggle").textContent = "Members (" + state.members.length + ")";
  const next = JSON.stringify(state.members);
  if (next === roster) return;
  roster = next;
  $("#people").replaceChildren(...state.members.map(({name, id}) => {
    const li = document.createElement("li"), details = document.createElement("details");
    const summary = document.createElement("summary"), code = document.createElement("code");
    summary.textContent = name + (id === me ? " (you)" : "") + " · " + id.slice(0, 8);
    code.textContent = id;
    details.append(summary, code);
    li.append(details);
    return li;
  }));
}

function show(event) {
  if (event.error) throw Error("Access lost");
  if (event.cursor <= cursor) return;
  cursor = event.cursor;
  const mine = event.sender === me;
  const stick = mine || log.scrollHeight - log.scrollTop - log.clientHeight < 60;
  const bubble = document.createElement("article"), author = document.createElement("b");
  if (mine) bubble.className = "mine";
  author.textContent = (mine ? "You" : event.name || "Member") + " · " + event.sender.slice(0,8);
  bubble.append(author, document.createTextNode(event.text ?? "Attachment · open with the CLI"));
  log.append(bubble);
  if (log.childElementCount > 300) log.firstElementChild.remove();
  if (stick) log.scrollTop = log.scrollHeight;
}

$("form").onsubmit = async e => {
  e.preventDefault();
  const text = field.value;
  if (sending || !connected || !text.trim()) return;
  if (new TextEncoder().encode(text).length > 4096) {
    status.textContent = "Message exceeds 4,096 bytes.";
    return;
  }
  sending = true;
  enable();
  try {
    await api("/send", {text});
    if (field.value === text) field.value = "";
    if (connected) status.textContent = "Sent";
  } catch {
    status.textContent = "Send unconfirmed. Check the conversation before retrying.";
  } finally {
    sending = false;
    enable();
    field.focus();
  }
};

async function run() {
  if (!/^[0-9a-f]{64}$/.test(token)) {
    status.textContent = "Open the private link printed by antikythera chat.";
    return;
  }
  while (true) {
    let timer;
    const controller = new AbortController();
    try {
      await refresh(controller.signal);
      const response = await api("/listen", {after:cursor}, controller.signal);
      const reader = response.body.pipeThrough(new TextDecoderStream()).getReader();
      connected = true;
      enable();
      status.textContent = "Listening for room messages";
      const poll = async () => {
        try {
          await refresh(controller.signal);
          if (!controller.signal.aborted) timer = setTimeout(poll, 5000);
        } catch { controller.abort(); }
      };
      timer = setTimeout(poll, 5000);
      let buffer = "";
      for (;;) {
        const {value, done} = await reader.read();
        if (done) break;
        const lines = (buffer + value).split("\n");
        buffer = lines.pop();
        for (const line of lines) show(JSON.parse(line));
      }
    } catch {
      // Never replay an outgoing message on a connection failure.
    } finally {
      controller.abort();
      clearTimeout(timer);
      connected = false;
      enable();
      roster = "";
      $("#people").replaceChildren();
      $("#toggle").textContent = "Members";
      status.textContent = "Room unavailable. Reconnecting…";
    }
    await new Promise(resolve => setTimeout(resolve, 3000));
  }
}
run();
