"""Black-box CLI/SQLite/SSE checks. Run after cargo build --locked."""
from pathlib import Path
from tempfile import TemporaryDirectory
import json
import select
import socket
import sqlite3
import subprocess
import sys
import time
import urllib.error
import urllib.request

binary = str(Path(sys.argv[1] if len(sys.argv) > 1 else "target/debug/antikythera").resolve())
with socket.socket() as sock:
    sock.bind(("127.0.0.1", 0))
    addr = f"127.0.0.1:{sock.getsockname()[1]}"
relay = f"http://{addr}"

def call(*args, input=None):
    return json.loads(subprocess.run([binary, "--relay", relay, *map(str, args)], input=input,
                                     check=True, capture_output=True, text=True, timeout=15).stdout or "null")

def start(db):
    p = subprocess.Popen([binary, "serve", "--bind", addr, "--db", str(db)], stdout=subprocess.DEVNULL,
                         stderr=subprocess.DEVNULL)
    try:
        for _ in range(60):
            try:
                with urllib.request.urlopen(relay + "/health", timeout=1) as r:
                    assert r.read() == b"ok"
                    return p
            except (urllib.error.URLError, TimeoutError):
                time.sleep(.1)
        raise AssertionError("server did not become healthy")
    except BaseException:
        p.kill()
        p.wait()
        raise

def live(profile, room=None):
    args = [binary, "--relay", relay, "listen", "--profile", str(profile), "--limit", "1"]
    if room is not None:
        args += ["--room", room]
    p = subprocess.Popen(args,
                         stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    try:
        ready, _, _ = select.select([p.stderr], [], [], 15)
        assert ready and p.stderr.readline().startswith("listening on ")
        return p
    except BaseException:
        p.kill()
        p.wait()
        raise

def event(p):
    out, err = p.communicate(timeout=15)
    assert p.returncode == 0, err
    return json.loads(out)

with TemporaryDirectory() as t:
    d = Path(t)
    db, invite, other = d/"relay.sqlite", d/"room.invite", d/"other.invite"
    server = start(db)
    listeners = []
    try:
        try:
            urllib.request.urlopen(relay+"/v1/roster", timeout=3)
            raise AssertionError("anonymous roster leaked")
        except urllib.error.HTTPError as e:
            assert e.code == 401
        call("invite", "--output", invite)
        call("invite", "--output", other)
        alice, bob, carol, outsider = (d/f"{n}.profile.json" for n in ("alice","bob","carol","outsider"))
        rooms = {}
        for n, p in (("Alice",alice),("Bob",bob),("Carol",carol),("Outsider",outsider)):
            rooms[n] = call("join", "--invite", other if p == outsider else invite, "--profile", p, "--name", n)["room"]
        assert len(call("members", "--profile", alice)) == 3
        assert len(call("members", "--profile", outsider)) == 1
        try:
            urllib.request.urlopen(relay + "/v1/rooms/" + rooms["Alice"] + "/events", timeout=3)
            raise AssertionError("anonymous explicit room feed opened")
        except urllib.error.HTTPError as e:
            assert e.code == 401
        denied = subprocess.run([binary, "--relay", relay, "listen", "--profile", str(outsider),
                                 "--room", rooms["Alice"], "--limit", "1"], capture_output=True, text=True, timeout=3)
        assert denied.returncode != 0 and "selected room does not match the profile" in denied.stderr
        listeners.append(live(bob, rooms["Alice"]))
        listeners.append(live(carol))
        plaintext = "No plaintext on the relay: violet lighthouses 89117"
        posted = call("send", "--profile", alice, input=plaintext)
        for listener in listeners:
            received = event(listener)
            assert received["cursor"] == posted["cursor"] and received["text"] == plaintext
            assert received["name"] == "Alice"
        isolated = call("send", "--profile", outsider, input="separate room")
        assert isolated["cursor"] > posted["cursor"]
        with sqlite3.connect(db) as cn:
            entries = cn.execute("SELECT entry FROM messages ORDER BY cursor").fetchall()
        assert len(entries) == 2
        assert db.read_bytes().find(plaintext.encode()) == -1
        wal = Path(str(db) + "-wal")
        assert not wal.exists() or wal.read_bytes().find(plaintext.encode()) == -1
        message = json.loads(entries[0][0])["message"]
        assert len(message["boxes"]) == 3 and all(len(b["nonce"]) == 48 for b in message["boxes"].values())
        assert all(plaintext not in row[0] and "separate room" not in row[0] for row in entries)
        server.terminate()
        server.wait(timeout=10)
        server = start(db)
        assert call("listen", "--profile", bob, "--limit", 1)["text"] == plaintext
        assert call("listen", "--profile", outsider, "--room", rooms["Outsider"], "--limit", 1)["text"] == "separate room"
        second = call("send", "--profile", bob, input="第二メッセージ")
        resumed = call("listen", "--profile", alice, "--room", rooms["Alice"], "--after", posted["cursor"], "--limit", 1)
        assert resumed["cursor"] == second["cursor"] and resumed["text"] == "第二メッセージ"
        print("PASS: authorization, 3-member live SSE, room separation, SQLite ciphertext, restart replay, cursor resume")
    finally:
        for listener in listeners:
            if listener.poll() is None:
                listener.kill()
                listener.wait()
        if server.poll() is None:
            server.terminate()
            server.wait(timeout=5)
