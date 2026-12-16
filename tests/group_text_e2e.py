"""CLI regression for a legacy room migrated to epoch-group text."""
from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import socket
import sqlite3
import subprocess
import tempfile
import threading
import time
import urllib.error
import urllib.request

BIN = str(Path("target/debug/antikythera").resolve())
ENTERED, RELEASED = threading.Event(), threading.Event()
POSTS = []


def cli(base, *args, plaintext=None, ok=True):
    p = subprocess.run([BIN, "--relay", base, *map(str, args)], capture_output=True,
                       text=True, input=plaintext, timeout=20)
    assert (p.returncode == 0) == ok, (args, p.stderr, p.stdout)
    return [json.loads(line) for line in p.stdout.splitlines()]


def proxy_for(base):
    class RelayProxy(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def forward(self):
            body = self.rfile.read(int(self.headers.get("Content-Length", "0")))
            headers = {k: v for k, v in self.headers.items()
                       if k.lower() in ("authorization", "content-type")}
            publishing = self.command == "POST" and self.path == "/v1/messages"
            if publishing and not ENTERED.is_set():
                ENTERED.set()
                assert RELEASED.wait(10)
            req = urllib.request.Request(base + self.path, headers=headers,
                                         data=body if self.command == "POST" else None,
                                         method=self.command)
            try:
                res = urllib.request.urlopen(req, timeout=5)
            except urllib.error.HTTPError as e:
                res = e
            with res:
                if publishing:
                    POSTS.append((res.status, json.loads(body)))
                data = res.read()
                self.send_response(res.status)
                self.send_header("Content-Type", res.headers.get("Content-Type", "application/json"))
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

        do_GET = forward
        do_POST = forward

    return ThreadingHTTPServer(("127.0.0.1", 0), RelayProxy)


def main():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        addr = f"127.0.0.1:{sock.getsockname()[1]}"
    base = f"http://{addr}"
    proxy = proxy_for(base)
    threading.Thread(target=proxy.serve_forever,daemon=True).start()

    with tempfile.TemporaryDirectory() as work:
        d = Path(work)
        db = d/"relay.sqlite"
        relay = subprocess.Popen([BIN, "serve", "--bind", addr, "--db", str(db)],
                                 stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            for _ in range(50):
                try:
                    with urllib.request.urlopen(base+"/health", timeout=1) as r:
                        assert r.read() == b"ok"
                    break
                except OSError:
                    time.sleep(.1)
            else:
                raise AssertionError("relay did not start")
            invite, alice, bob, carol = (d/name for name in ("room.invite","a.json","b.json","c.json"))
            cli(base,"invite","--output",invite)
            cli(base,"join","--invite",invite,"--profile",alice,"--name","Alice")
            bid = cli(base,"join","--invite",invite,"--profile",bob,"--name","Bob")[0]["member"]
            cli(base,"send","--profile",alice,plaintext="legacy")
            cli(base,"epoch-rotate","--profile",alice,"--member",bid)
            first = cli(base,"send","--profile",alice,plaintext="group first")[0]
            bob_rows = cli(base,"listen","--profile",bob,"--limit",2)
            assert [x["text"] for x in bob_rows] == ["legacy","group first"]
            cid = cli(base,"join","--invite",invite,"--profile",carol,"--name","Carol")[0]["member"]
            cli(base,"send","--profile",carol,plaintext="pending",ok=False)

            # The CLI fetched epoch 1 before the owner installs epoch 2. The relay
            # must reject the stale ciphertext and the CLI must re-encrypt.
            with ThreadPoolExecutor(max_workers=1) as pool:
                pending = pool.submit(cli, f"http://127.0.0.1:{proxy.server_port}",
                                      "send","--profile",alice,plaintext="次の世代")
                try:
                    assert ENTERED.wait(8)
                    cli(base,"epoch-rotate","--profile",alice,"--member",cid)
                finally:
                    RELEASED.set()
                second = pending.result(timeout=15)[0]
            assert [status for status,_ in POSTS] == [409,200]
            assert [data["epoch"] for _,data in POSTS] == [1,2]
            assert POSTS[0][1]["body"]["nonce"] != POSTS[1][1]["body"]["nonce"]
            assert second["cursor"] > first["cursor"]
            assert cli(base,"listen","--profile",carol,"--limit",1)[0]["text"] == "次の世代"
            assert cli(base,"listen","--profile",bob,"--limit",1,ok=False) == []
            cli(base,"send","--profile",bob,plaintext="removed",ok=False)
            a_rows = cli(base,"listen","--profile",alice,"--limit",3)
            assert [x["text"] for x in a_rows] == ["legacy","group first","次の世代"]
            with sqlite3.connect(db) as conn:
                rows=[json.loads(v) for v, in conn.execute("SELECT entry FROM messages ORDER BY cursor")]
            assert len(rows)==3 and "boxes" in rows[0]["message"]
            for i,n in enumerate((1,2),start=1):
                assert set(rows[i]["group"]) == {"id","sender","epoch","body","sig"}
                assert rows[i]["group"]["epoch"] == n
                assert set(rows[i]["group"]["body"]) == {"nonce","data"}
                assert "text" not in rows[i]
            assert "group first" not in json.dumps(rows) and "次の世代" not in json.dumps(rows,ensure_ascii=False)
            print("PASS: legacy history, single ciphertext, stale-epoch rejection and fresh re-encryption, newcomer/removed, SSE")
        finally:
            RELEASED.set()
            relay.terminate()
            relay.wait(timeout=10)
            proxy.shutdown()


if __name__ == "__main__":
    main()
