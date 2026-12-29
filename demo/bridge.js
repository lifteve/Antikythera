// Runs on loopback. The launch token never goes to Pages.
const token = location.hash.slice(1);
history.replaceState(null,"","/");
const button = document.querySelector("button");
const statusLine = document.querySelector("[role=status]");
const pages = "https://lifteve.github.io";
const nonce = crypto.randomUUID();
const events = [];
let child, port, closed = false;

async function sync() {
  const response = await fetch("/sync", {
    method:"POST", mode:"same-origin", redirect:"error",
    headers:{"Authorization":"Bearer " + token,"Content-Type":"application/json"},
    body:JSON.stringify(events.splice(0,8)), signal:AbortSignal.timeout(5000)
  });
  if (!response.ok) throw Error();
  return response.json();
}

function end() {
  if (closed) return;
  closed = true;
  port?.postMessage({type:"disconnect"});
  port?.close();
  statusLine.textContent = "Disconnected. Restart the command to reconnect.";
  events.length = 0;
  events.push({type:"closed"});
  sync().catch(()=>{});
}

async function pump() {
  if (closed) return;
  try {
    if (child.closed) return end();
    const {lines} = await sync();
    port.postMessage({type:"heartbeat"});
    for (const text of lines) port.postMessage({type:"send",text});
    setTimeout(pump,400);
  } catch { end(); }
}

async function setup() {
  const {host} = await sync();
  statusLine.textContent = "Ready";
  button.disabled = false;
  window.addEventListener("message", event => {
    if (closed || port || !child || event.source !== child || event.origin !== pages ||
        event.data !== nonce) return;
    const channel = new MessageChannel();
    port = channel.port1;
    port.onmessage = ({data}) => {
      if (data.type === "closed" || events.length >= 64) return end();
      if (data.type === "pending") statusLine.textContent = "Waiting for approval · Agent " + data.id.slice(0,8);
      if (data.type === "approved") statusLine.textContent = "Connected · text only";
      events.push(data);
    };
    child.postMessage({nonce,host},pages,[channel.port2]);
    pump();
  });
  button.onclick = () => {
    child = window.open(pages + "/Antikythera/?v=8#bridge=" + location.port + "." + nonce,"_blank");
    if (!child) {
      statusLine.textContent = "Allow the Pages tab and try again.";
      return;
    }
    button.disabled = true;
    statusLine.textContent = "Opening Pages…";
    setTimeout(()=>{ if (!port) end(); },20000);
  };
  window.addEventListener("pagehide",end);
}
setup().catch(()=>{statusLine.textContent = "Use the private link from the local agent."});
