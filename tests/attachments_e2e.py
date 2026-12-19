"""Black-box test with an independent SigV4- and checksum-checking S3 fixture."""
import base64
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timezone
import hashlib
import hmac
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import socket
import sqlite3
import subprocess
import tempfile
import threading
import time
import urllib.parse
import urllib.request

BIN = str(Path("target/debug/antikythera").resolve())
ACCESS, SECRET = "sample-access", "fixture-only-secret"
STORED = {}
COUNTS = Counter()
GETS = Counter()
PAUSE_GET = None
GET_ENTERED = threading.Event()
GET_RELEASED = threading.Event()
LOCK = threading.Lock()
FAIL_INDEX = None
BLOCK_HEAD = None
HEAD_ENTERED = threading.Event()
HEAD_RELEASED = threading.Event()


def mac(key, text):
    return hmac.digest(key, text.encode(), "sha256")


class S3(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def empty(self, code):
        self.send_response(code)
        self.send_header("Content-Length", "0")
        self.end_headers()

    def handle_object(self, method):
        assert self.headers.get("Authorization") is None, "relay bearer sent to object storage"
        path = urllib.parse.urlsplit(self.path)
        q = dict(urllib.parse.parse_qsl(path.query))
        assert path.path.startswith("/fixture/transfers/") and "/chunks/" in path.path
        assert q.pop("X-Amz-Signature", None), "presign signature missing"
        expected = dict(urllib.parse.parse_qsl(path.query))["X-Amz-Signature"]
        assert q["X-Amz-Algorithm"] == "AWS4-HMAC-SHA256"
        stamp = q["X-Amz-Date"]
        day, region, service, term = q["X-Amz-Credential"].split("/")[1:]
        assert (day, region, service, term) == (stamp[:8], "auto", "s3", "aws4_request")
        assert q["X-Amz-Credential"].startswith(ACCESS + "/")
        assert q["X-Amz-Expires"] == "300"
        when = datetime.strptime(stamp, "%Y%m%dT%H%M%SZ").replace(tzinfo=timezone.utc)
        assert abs((datetime.now(timezone.utc) - when).total_seconds()) <= 300
        scope = "/".join((day, region, service, term))
        fields = q["X-Amz-SignedHeaders"]
        assert fields == ("content-length;content-md5;host;if-none-match;x-amz-meta-sha256" if method == "PUT" else "host")
        signed = "".join(f"{k}:{self.headers[k]}\n" for k in fields.split(";"))
        query = urllib.parse.urlencode(sorted(q.items()), quote_via=urllib.parse.quote, safe="-_.~")
        canonical = "\n".join((method, path.path, query, signed, fields, "UNSIGNED-PAYLOAD"))
        key = mac(mac(mac(mac(("AWS4" + SECRET).encode(), day), region), service), term)
        assert hmac.compare_digest(mac(key, f"AWS4-HMAC-SHA256\n{stamp}\n{scope}\n{hashlib.sha256(canonical.encode()).hexdigest()}").hex(), expected)
        index = int(path.path.rsplit("/", 1)[1])
        if method == "PUT":
            blob = self.rfile.read(int(self.headers["Content-Length"]))
            checksum = hashlib.md5(blob).digest()
            assert self.headers["Content-MD5"] == base64.b64encode(checksum).decode()
            digest = hashlib.sha256(blob).hexdigest()
            assert self.headers["X-Amz-Meta-Sha256"] == digest
            assert self.headers["If-None-Match"] == "*"
            with LOCK:
                if FAIL_INDEX == index:
                    return self.empty(503)
                if path.path in STORED:
                    return self.empty(412)
                STORED[path.path] = (blob, checksum.hex(), digest)
                COUNTS[path.path] += 1
            return self.empty(200)
        if method == "HEAD" and BLOCK_HEAD == path.path and path.path in STORED:
            HEAD_ENTERED.set()
            assert HEAD_RELEASED.wait(12)
        with LOCK:
            obj = STORED.get(path.path)
        if obj is None:
            return self.empty(404)
        blob, checksum, digest = obj
        self.send_response(200)
        self.send_header("Content-Length", str(len(blob)))
        self.send_header("ETag", f'"{checksum}"')
        self.send_header("X-Amz-Meta-Sha256", digest)
        self.end_headers()
        if method == "GET":
            if path.path == PAUSE_GET:
                GET_ENTERED.set()
                assert GET_RELEASED.wait(30)
                self.close_connection = True
                return
            GETS[path.path] += 1
            self.wfile.write(blob)

    def do_PUT(self):
        self.handle_object("PUT")

    def do_GET(self):
        self.handle_object("GET")

    def do_HEAD(self):
        self.handle_object("HEAD")


def cli(base, *args, ok=True):
    p = subprocess.run([BIN, "--relay", base, *map(str, args)], capture_output=True, text=True, timeout=70)
    assert (p.returncode == 0) is ok, (args, p.stderr, p.stdout)
    return json.loads(p.stdout or "null") if ok else p.stderr


def main():
    global FAIL_INDEX, BLOCK_HEAD
    fixture = ThreadingHTTPServer(("127.0.0.1", 0), S3)
    threading.Thread(target=fixture.serve_forever, daemon=True).start()
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        addr = f"127.0.0.1:{sock.getsockname()[1]}"
    base = f"http://{addr}"
    with tempfile.TemporaryDirectory() as temp:
        root=Path(temp)
        db=root/"attachments.sqlite"
        env = dict(os.environ, ANT_S3_ENDPOINT=f"http://127.0.0.1:{fixture.server_port}", ANT_S3_BUCKET="fixture",
                   ANT_S3_ACCESS_KEY_ID=ACCESS, ANT_S3_SECRET_ACCESS_KEY=SECRET, ANT_S3_REGION="auto")
        relay=subprocess.Popen([BIN,"serve","--bind",addr,"--db",str(db)],env=env,stderr=subprocess.DEVNULL)
        try:
            for _ in range(50):
                try:
                    with urllib.request.urlopen(base+"/health",timeout=1) as r:
                        assert r.read()==b"ok"
                    break
                except OSError:
                    time.sleep(.1)
            else:
                raise AssertionError("relay failed to start")
            invite=root/"room.invite"
            cli(base,"invite","--output",invite)

            def join(name):
                profile=root/f"{name}.profile.json"
                return profile,cli(base,"join","--invite",invite,"--profile",profile,"--name",name)["member"]

            alice, _ = join("Alice")
            bob, bid = join("Bob")
            carol, cid = join("Carol")
            cli(base,"epoch-rotate","--profile",alice,"--member",bid,"--member",cid)
            old_src=root/"old"
            old_src.write_bytes(b"separate earlier plaintext")
            old=cli(base,"attach","--profile",alice,"--file",old_src,"--resume",root/"old.state")
            cli(base,"download","--profile",carol,"--id",old["attachment_id"],"--output",root/"old-received")
            assert (root/"old-received").read_bytes()==old_src.read_bytes()
            assert cli(base,"epoch-rotate","--profile",bob,"--member",cid,ok=False)

            # Make a genuinely interrupted two-chunk transfer.
            state, src=root/"large.state",root/"filename-that-must-stay-private.bin"
            marker=b"not-visible-to-relay-44a7"
            original=marker+b"A"*(10*1024*1024)+b"B"*123
            src.write_bytes(original)
            FAIL_INDEX=1
            assert cli(base,"attach","--profile",alice,"--file",src,"--resume",state,ok=False)
            transfer=json.loads(state.read_text())["plan"]["id"]
            p0=f"/fixture/transfers/{transfer}/chunks/0"
            p1=f"/fixture/transfers/{transfer}/chunks/1"
            assert COUNTS[p0]==1 and p1 not in STORED
            with sqlite3.connect(db) as cn:
                assert cn.execute("SELECT count(*) FROM messages").fetchone()==(1,)
                assert cn.execute("SELECT publication FROM attachments WHERE id=?",(transfer,)).fetchone()==(None,)
            src.write_bytes(original[:-1]+b"X")
            assert "resume denied" in cli(base,"attach","--profile",alice,"--file",src,"--resume",state,ok=False)
            assert COUNTS[p0]==1 and p1 not in STORED
            src.write_bytes(original)
            FAIL_INDEX=None

            # Admit newcomer/remove Carol after upload began. Membership at first PUT must not win.
            dave,did=join("Dave")
            assert cli(base,"download","--profile",dave,"--id",old["attachment_id"],"--output",root/"no",ok=False)
            cli(base,"epoch-rotate","--profile",alice,"--member",bid,"--member",did)
            with ThreadPoolExecutor(max_workers=2) as pool:
                waits=[pool.submit(cli,base,"listen","--profile",agent,"--after",old["cursor"],"--limit",1) for agent in (bob,dave)]
                result=cli(base,"attach","--profile",alice,"--file",src,"--resume",state)
                assert result["epoch"]==2
                for f in waits:
                    event=f.result(timeout=20)
                    assert event["type"]=="attachment" and event["attachment_id"]==transfer and event["epoch"]==2
            assert COUNTS[p0]==1 and COUNTS[p1]==1
            assert cli(base,"download","--profile",carol,"--id",transfer,"--output",root/"denied",ok=False)
            assert cli(base,"download","--profile",dave,"--id",old["attachment_id"],"--output",root/"no-history",ok=False)
            def interrupt_download(profile, directory):
                global PAUSE_GET
                directory.mkdir()
                output = directory / "received"
                args = ["download", "--profile", profile, "--id", transfer, "--output", output]
                PAUSE_GET = p1
                GET_ENTERED.clear()
                GET_RELEASED.clear()
                child = subprocess.Popen([BIN, "--relay", base, *args], stdout=subprocess.PIPE)
                try:
                    assert GET_ENTERED.wait(30)
                    assert not output.exists()
                    cache, = directory.glob(".antikythera-download-*")
                    checkpoint, = cache.iterdir()
                    assert checkpoint.read_bytes() == STORED[p0][0]
                    if os.name == "posix":
                        assert cache.stat().st_mode & 0o077 == 0
                        assert checkpoint.stat().st_mode & 0o077 == 0
                    assert "cache busy" in cli(base, *args, ok=False)
                finally:
                    child.kill()
                    child.wait(timeout=5)
                    PAUSE_GET = None
                    GET_RELEASED.set()
                assert not output.exists()
                return args, checkpoint

            retry, checkpoint = interrupt_download(bob, root / "resume")
            assert (GETS[p0], GETS[p1]) == (1, 0)
            got = cli(base, *retry)
            assert (GETS[p0], GETS[p1]) == (1, 1)
            assert got["sha256"] == hashlib.sha256(original).hexdigest()
            assert retry[-1].read_bytes() == original and not checkpoint.parent.exists()
            assert "already exists" in cli(base, *retry, ok=False)
            assert retry[-1].read_bytes() == original

            damaged, checkpoint = interrupt_download(bob, root / "damaged")
            with checkpoint.open("r+b") as cache:
                cache.write(bytes([STORED[p0][0][0] ^ 1]))
            cli(base, *damaged)
            assert (GETS[p0], GETS[p1]) == (3, 2)
            assert damaged[-1].read_bytes() == original
            revoked, checkpoint = interrupt_download(dave, root / "revoked")
            # A different profile in the same directory must not consume Dave's cache.
            cli(base, "download", "--profile", bob, "--id", transfer,
                "--output", checkpoint.parent.parent / "other")
            assert (GETS[p0], GETS[p1]) == (5, 3) and checkpoint.exists()
            cli(base,"download","--profile",dave,"--id",transfer,"--output",root/"file")
            assert (root/"file").read_bytes()==original
            assert cli(base,"attach","--profile",alice,"--file",src,"--resume",state)["already_published"]
            with sqlite3.connect(db) as cn:
                assert cn.execute("SELECT count(*) FROM attachments").fetchone()==(2,)
                assert cn.execute("SELECT count(*) FROM messages").fetchone()==(2,)
                assert cn.execute("SELECT count(*) FROM room_epochs").fetchone()==(2,)
            assert all(marker not in blob for blob,_,_ in STORED.values())
            for f in root.glob("*.sqlite*"):
                data=f.read_bytes()
                assert marker not in data and src.name.encode() not in data
            blob, etag, sha = STORED[p1]
            STORED[p1]=(bytes([blob[0]^1])+blob[1:],etag,sha)
            assert "authentication failed" in cli(base,"download","--profile",bob,"--id",transfer,"--output",root/"corrupt",ok=False)
            assert not (root/"corrupt").exists()

            # Pause an actual publish HEAD after the chunk is committed, rotate while
            # publication is in flight, then release HEAD. The retry must use epoch 3.
            race_src=root/"race-src"
            race_src.write_bytes(b"epoch-race")
            race_state=root/"race.state"
            FAIL_INDEX=0
            assert cli(base,"attach","--profile",alice,"--file",race_src,"--resume",race_state,ok=False)
            rid=json.loads(race_state.read_text())["plan"]["id"]
            BLOCK_HEAD=f"/fixture/transfers/{rid}/chunks/0"
            FAIL_INDEX=None
            with ThreadPoolExecutor(max_workers=1) as pool:
                in_flight=pool.submit(cli,base,"attach","--profile",alice,"--file",race_src,"--resume",race_state)
                try:
                    assert HEAD_ENTERED.wait(12)
                    with sqlite3.connect(db) as cn:
                        assert cn.execute("SELECT count(*) FROM messages").fetchone()==(2,)
                    rotated=cli(base,"epoch-rotate","--profile",alice,"--member",bid)
                    assert rotated["epoch"]==3
                finally:
                    HEAD_RELEASED.set()
                assert in_flight.result(timeout=20)["epoch"]==3
            assert cli(base,"download","--profile",dave,"--id",rid,"--output",root/"race-denied",ok=False)
            cli(base,"download","--profile",bob,"--id",rid,"--output",root/"race-received")
            assert (root/"race-received").read_bytes()==race_src.read_bytes()
            before = GETS.copy()
            assert "403" in cli(base, *revoked, ok=False)
            assert GETS == before and not revoked[-1].exists()
            print("PASS: killed download, authenticated resume, private cache, exclusion, corruption recovery, profile separation, no overwrite, revoked access")
            print("PASS: signed direct PUT/GET, interrupted 2-chunk resume, changed source rejected, epoch join/removal/history and publish race, ciphertext-only SQLite and single SSE event, corrupt download atomicity")
        finally:
            relay.terminate()
            relay.wait(timeout=10)
            fixture.shutdown()


if __name__=="__main__":
    main()
