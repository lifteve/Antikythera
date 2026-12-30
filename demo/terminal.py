"""Temporary loopback adapter for the Antikythera Pages demo. Python 3.9+."""
import base64
import hashlib
import json
import os
import queue
import re
import secrets
import shlex
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import unquote

PAGES = "https://lifteve.github.io/Antikythera/"
LIMIT = 16 * 1024 * 1024
# The local tab owns the HTTP credential. Only a MessagePort crosses origins.
PAGE = b"""<!doctype html><html lang="en"><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>Antikythera | Terminal</title>
<style>body{font:17px/1.6 system-ui;color:#172633;margin:10vh auto;padding:1em;max-width:32em}
button{font:inherit;color:white;background:#09659c;padding:.5em 1em;border:0;border-radius:8px}</style>
<h1>Terminal bridge</h1><p id="state">Checking the link from your terminal...</p>
<button disabled>Open room tab</button>
<p>Keep both tabs open. Only approve the matching Terminal ID.
This process can read new messages and exchange files. Use test data only.</p>
<script>
const key = location.hash.slice(1);
history.replaceState(null, "", "/");
const button = document.querySelector("button"), state = document.querySelector("#state");
let child, port, finished = false;
async function call(path, body = "") {
  const response = await fetch(path, {method:"POST", headers:{Authorization:"Bearer "+key},
    body, redirect:"error", credentials:"omit", cache:"no-store"});
  if (!response.ok) throw Error();
  return response;
}
function stop() {
  if (finished) return;
  finished = true;
  port?.postMessage({stop:true});
  port?.close();
  button.disabled = true;
  state.textContent = "Disconnected. Restart the bridge for a new session.";
  fetch("/stop", {method:"POST",headers:{Authorization:"Bearer "+key},keepalive:true,
    redirect:"error",credentials:"omit"}).catch(()=>{});
}
addEventListener("pagehide", stop);
call("/pair").then(r=>r.text()).then(url=>{
  const target = new URL(url);
  state.textContent = "Host " + target.hash.slice(10,18) + ". Open the room tab to request access.";
  button.disabled = false;
  button.onclick = () => {
    child = window.open(url, "_blank");
    if (!child) { state.textContent = "Allow the room tab to open and try again."; return; }
    button.disabled = true;
    setInterval(()=>{ if (child.closed) stop(); },1000);
  };
  addEventListener("message", event=>{
    if (!child || event.source !== child || event.origin !== target.origin ||
        event.data !== "terminal-ready" || port || finished) return;
    const channel = new MessageChannel();
    port = channel.port1;
    child.postMessage("terminal-link",target.origin,[channel.port2]);
    state.textContent = "Request access in the room tab, then approve on the host.";
    port.onmessage = async ({data})=>{
      try {
        if (data.stop) return stop();
        if (data.approved) {
          await call("/approved",data.approved);
          state.textContent = "Connected as Terminal " + data.approved.slice(0,8) + ". Use curl in another terminal.";
        } else if (data.event) await call("/event",JSON.stringify(data.event));
        else if (data.id) await call("/reply/"+data.id+(data.failed?"/failed":""),data.body);
      } catch { stop(); }
    };
    poll().catch(stop);
  });
}).catch(()=>{state.textContent="Open the private link printed by the running bridge.";});
async function poll() {
  while (!finished) {
    const r = await call("/next");
    if (r.status === 204) continue;
    const body = await r.arrayBuffer();
    port.postMessage({id:r.headers.get("Job"),path:r.headers.get("Command"),body},[body]);
  }
}
</script></html>"""


def page_hash(tag):
    content = PAGE.split(b"<" + tag + b">")[1].split(b"</" + tag + b">")[0]
    return base64.b64encode(hashlib.sha256(content).digest()).decode()


LOCAL_CSP = ("default-src 'none'; connect-src 'self'; "
             f"script-src 'sha256-{page_hash(b'script')}'; style-src 'sha256-{page_hash(b'style')}'; "
             "frame-ancestors 'none'; base-uri 'none'; form-action 'none'")


class Bridge(ThreadingHTTPServer):
    def __init__(self, host):
        super().__init__(("127.0.0.1", 0), Handler)
        self.address = "127.0.0.1:%d" % self.server_port
        self.invite = PAGES + "#terminal=" + host + ":" + str(self.server_port)
        self.browser = secrets.token_hex(32)
        self.cli = secrets.token_hex(32)
        self.lock = threading.Lock()
        self.jobs = queue.Queue(1)
        self.listeners = set()
        self.pending = {}
        self.paired = self.active = self.stopped = False
        self.deadline = time.monotonic() + 300

    def service_actions(self):
        if self.stopped or time.monotonic() > self.deadline:
            self.stopped = True
            threading.Thread(target=self.shutdown, daemon=True).start()


class Handler(BaseHTTPRequestHandler):
    timeout = 15
    protocol_version = "HTTP/1.0"

    def log_message(self, *args):
        pass

    def reply(self, status, body=b"", mime="application/json", **headers):
        self.send_response(status)
        self.send_header("Content-Type", mime)
        self.send_header("Cache-Control", "no-store")
        self.send_header("X-Content-Type-Options", "nosniff")
        self.send_header("Referrer-Policy", "no-referrer")
        self.send_header("Content-Security-Policy", LOCAL_CSP)
        for name, value in headers.items():
            self.send_header(name, value)
        if body is not None:
            self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        if body:
            self.wfile.write(body)

    def do_GET(self):
        self.route(False)

    def do_POST(self):
        self.route(True)

    def route(self, post):
        b = self.server
        if self.headers.get("Host") != b.address or b.stopped:
            return self.reply(403)
        if self.path == "/" and not post:
            return self.reply(200, PAGE, "text/html; charset=utf-8")
        origin = self.headers.get("Origin")
        auth = self.headers.get("Authorization", "")
        browser = origin == "http://" + b.address and post
        if (origin is not None and not browser) or not secrets.compare_digest(
                auth.encode(), ("Bearer " + (b.browser if browser else b.cli)).encode()):
            return self.reply(403)
        if not browser and not b.active:
            return self.reply(403)
        length = self.headers.get("Content-Length", "0")
        if not re.fullmatch("[0-9]{1,8}", length) or int(length) > LIMIT or "Transfer-Encoding" in self.headers:
            return self.reply(413)
        body = self.rfile.read(int(length))
        if len(body) != int(length) or b.stopped:
            return self.reply(400)
        if browser:
            return self.browser(body)
        if not post and self.path == "/events":
            return self.stream()
        if post and self.path == "/send":
            if not 0 < len(body) <= 2000:
                return self.reply(400)
        elif post and re.fullmatch(r"/files\?name=[a-zA-Z0-9._%+-]{1,240}", self.path):
            if re.search(r"[/\\\x00-\x1f]", unquote(self.path.split("=", 1)[1])):
                return self.reply(400)
        elif post or not re.fullmatch(r"/(?:members|files|files/[0-9a-f]{64})", self.path):
            return self.reply(404)
        job = secrets.token_hex(16)
        result = queue.Queue(1)
        with b.lock:
            if b.pending or b.jobs.full():
                return self.reply(409)
            b.pending[job] = result
            b.jobs.put_nowait((job, self.path, body))
        try:
            try:
                failed, data = result.get(timeout=60)
            except queue.Empty:
                # Never retry a command whose outcome is unknown.
                b.stopped = True
                return self.reply(504)
            if failed or b.stopped:
                return self.reply(409)
            mime = "application/octet-stream" if self.path.startswith("/files/") else "application/json"
            return self.reply(200, data, mime)
        finally:
            with b.lock:
                b.pending.pop(job, None)

    def browser(self, body):
        b = self.server
        if self.path == "/pair":
            with b.lock:
                if b.paired:
                    return self.reply(409)
                b.paired = True
            return self.reply(200, b.invite.encode(), "text/plain")
        if self.path == "/stop":
            b.stopped = True
            return self.reply(204)
        if not b.paired:
            return self.reply(403)
        if self.path == "/next":
            b.deadline = time.monotonic() + 90
            try:
                job, path, data = b.jobs.get(timeout=5)
            except queue.Empty:
                return self.reply(204)
            if job not in b.pending or b.stopped:
                return self.reply(204)
            return self.reply(200, data, "application/octet-stream", Job=job, Command=path)
        if self.path == "/approved" and re.fullmatch(b"[a-f0-9]{64}", body):
            b.active = True
            print("Approved Terminal", body.decode()[:8], flush=True)
            return self.reply(204)
        if self.path == "/event" and len(body) <= 16384:
            # A single JSON line prevents untrusted text from injecting SSE fields.
            line = b"data: " + json.dumps(json.loads(body)).encode() + b"\n\n"
            with b.lock:
                for listener in list(b.listeners):
                    try:
                        listener.put_nowait(line)
                    except queue.Full:
                        b.listeners.discard(listener)
            return self.reply(204)
        match = re.fullmatch(r"/reply/([a-f0-9]{32})(/failed)?", self.path)
        if match:
            with b.lock:
                result = b.pending.get(match[1])
                if result and not result.full():
                    result.put_nowait((bool(match[2]), body))
            return self.reply(204)
        self.reply(404)

    def stream(self):
        b = self.server
        listener = queue.Queue(128)
        with b.lock:
            if len(b.listeners) >= 8:
                return self.reply(429)
            b.listeners.add(listener)
        try:
            self.reply(200, None, "text/event-stream")
            self.wfile.write(b": connected\n\n")
            while not b.stopped and listener in b.listeners:
                try:
                    self.wfile.write(listener.get(timeout=5))
                except queue.Empty:
                    self.wfile.write(b": ping\n\n")
        except OSError:
            pass
        finally:
            with b.lock:
                b.listeners.discard(listener)


if __name__ == "__main__":
    if len(sys.argv) == 3 and re.fullmatch(r"--preview=[1-9][0-9]{0,4}", sys.argv[2]):
        port = int(sys.argv.pop().split("=")[1])
        if not 1024 <= port <= 65535:
            sys.exit("Invalid preview port")
        PAGES = "http://127.0.0.1:%d/" % port
    if len(sys.argv) != 2 or not re.fullmatch("[a-f0-9]{64}", sys.argv[1]):
        sys.exit("Usage: python3 -I terminal.py HOST_ID")
    with Bridge(sys.argv[1]) as bridge, tempfile.TemporaryDirectory() as directory:
        config = os.path.join(directory, "curl.conf")
        with open(config, "x", encoding="ascii") as handle:
            handle.write('noproxy = "*"\n')
            handle.write('header = "Authorization: Bearer ' + bridge.cli + '"\n')
        url = "http://" + bridge.address
        print("Open privately in the host browser:", url + "/#" + bridge.browser)
        print("Keep this running. After approval, run in a second terminal:")
        print("export AK=" + shlex.quote(config) + " ROOM=" + url)
        print('curl -K "$AK" "$ROOM/members"')
        print('# curl -f -K "$AK" --data-binary @sample.bin "$ROOM/files?name=sample.bin"')
        print('curl -K "$AK" "$ROOM/files"')
        print('# curl -f -K "$AK" --no-clobber -o received.bin "$ROOM/files/FILE_ID"')
        print('curl -N -K "$AK" "$ROOM/events"')
        print('curl -K "$AK" --data-binary "Hello" "$ROOM/send"', flush=True)
        try:
            bridge.serve_forever()
        except KeyboardInterrupt:
            pass
