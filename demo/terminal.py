"""Temporary loopback adapter for the Antikythera Pages demo. Python 3.9+."""
import hashlib
import http.client
import json
import os
import queue
import re
import secrets
import select
import shlex
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import unquote

LIMIT = 16 * 1024 * 1024


class Bridge(ThreadingHTTPServer):
    def __init__(self, port, origin, secret):
        super().__init__(("127.0.0.1", port), Handler)
        self.address = "127.0.0.1:%d" % port
        self.origin = origin
        self.proof = hashlib.sha256(("bridge:" + secret).encode()).hexdigest()
        self.browser = hashlib.sha256(("worker:" + secret).encode()).hexdigest()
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
        if self.headers.get("Origin") == self.server.origin:
            self.send_header("Access-Control-Allow-Origin", self.server.origin)
            self.send_header("Access-Control-Allow-Methods", "POST")
            self.send_header("Access-Control-Allow-Headers", "Authorization, Content-Type")
            self.send_header("Access-Control-Expose-Headers", "Job, Command")
            self.send_header("Access-Control-Max-Age", "60")
            if self.headers.get("Access-Control-Request-Private-Network") == "true":
                self.send_header("Access-Control-Allow-Private-Network", "true")
        for name, value in headers.items():
            self.send_header(name, value)
        if body is not None:
            self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        if body:
            self.wfile.write(body)

    def do_OPTIONS(self):
        if (self.headers.get("Host") != self.server.address or
                self.headers.get("Origin") != self.server.origin or
                self.headers.get("Access-Control-Request-Method") != "POST"):
            return self.reply(403)
        self.reply(204)

    def do_GET(self):
        self.route(False)

    def do_POST(self):
        self.route(True)

    def route(self, post):
        b = self.server
        if self.headers.get("Host") != b.address or b.stopped:
            return self.reply(403)
        origin = self.headers.get("Origin")
        auth = self.headers.get("Authorization", "")
        browser = origin == b.origin and post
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
                b.deadline = time.monotonic() + 10
            return self.reply(200, b.proof.encode(), "text/plain")
        if self.path == "/stop":
            b.stopped = True
            return self.reply(204)
        if not b.paired:
            return self.reply(403)
        if self.path == "/next":
            b.deadline = time.monotonic() + 10
            try:
                job, path, data = b.jobs.get(timeout=2)
            except queue.Empty:
                return self.reply(204)
            if job not in b.pending or b.stopped:
                return self.reply(204)
            return self.reply(200, data, "application/octet-stream", Job=job, Command=path)
        if self.path == "/request" and re.fullmatch(b"[a-f0-9]{64}", body):
            b.identity = body
            print("Approve Terminal", body.decode()[:8], "in the host tab.", flush=True)
            return self.reply(204)
        if self.path == "/approved" and not b.active and body == getattr(b, "identity", None):
            b.active = True
            print("Approved Terminal", body.decode()[:8], "· Type a message and press Enter. Ctrl+C to stop.", flush=True)
            return self.reply(204)
        if self.path == "/event" and len(body) <= 16384:
            # A single JSON line prevents untrusted text from injecting SSE fields.
            event = json.loads(body)
            if event.get("sender") != getattr(b, "identity", b"").decode():
                label = event.get("text", event.get("name", ""))
                # Never interpret terminal control sequences from the room.
                safe = "".join(c if c.isprintable() else " " for c in label)
                print(event["sender"][:8], ">", safe, flush=True)
            line = b"data: " + json.dumps(event).encode() + b"\n\n"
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


def chat(bridge):
    """Keep curl available alongside interactive input. Do not retry uncertain POSTs."""
    threading.Thread(target=bridge.serve_forever, daemon=True).start()
    readable = True
    while not bridge.stopped:
        if not readable or not bridge.active:
            time.sleep(0.2)
            continue
        if not select.select([sys.stdin], [], [], 0.25)[0]:
            continue
        text = sys.stdin.readline()
        if not text:
            readable = False
            continue
        if not text.strip():
            continue
        conn = http.client.HTTPConnection(bridge.address, timeout=10)
        try:
            conn.request("POST", "/send", text.rstrip("\n").encode(),
                         {"Authorization": "Bearer " + bridge.cli})
            if conn.getresponse().status != 200:
                print("Message rejected. Check length or wait for the current transfer.")
        except (OSError, http.client.HTTPException):
            print("Delivery unknown. Check the room before retrying.")
        finally:
            conn.close()


if __name__ == "__main__":
    origin, port, secret = sys.argv[1].split()
    if (origin != "https://lifteve.github.io" and
            not re.fullmatch(r"http://127\.0\.0\.1:[0-9]{1,5}", origin)):
        sys.exit("Unsupported demo origin")
    if not (49152 <= int(port) <= 65535 and re.fullmatch("[a-f0-9]{64}", secret)):
        sys.exit("Invalid pairing command")
    try:
        server = Bridge(int(port), origin, secret)
    except OSError:
        sys.exit("Port unavailable. Stop pairing and copy a new command.")
    with server as bridge, tempfile.TemporaryDirectory() as directory:
        config = os.path.join(directory, "curl.conf")
        with open(config, "x", encoding="ascii") as handle:
            handle.write('noproxy = "*"\n')
            handle.write('header = "Authorization: Bearer ' + bridge.cli + '"\n')
        url = "http://" + bridge.address
        print("Waiting for the host. Keep this terminal open. Stop with Ctrl+C.")
        print("After approval, run in a second terminal:")
        print("export AK=" + shlex.quote(config) + " ROOM=" + url)
        print('curl -K "$AK" "$ROOM/members"')
        print('# curl -f -K "$AK" --data-binary @sample.bin "$ROOM/files?name=sample.bin"')
        print('curl -K "$AK" "$ROOM/files"')
        print('# curl -f -K "$AK" --no-clobber -o received.bin "$ROOM/files/FILE_ID"')
        print('curl -N -K "$AK" "$ROOM/events"')
        print('curl -K "$AK" --data-binary "Hello" "$ROOM/send"', flush=True)
        try:
            chat(bridge)
        except KeyboardInterrupt:
            bridge.stopped = True
