"""Run after cargo build --locked; only synthetic data and loopback."""
import json
import socket
import sqlite3
import subprocess
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path
from tempfile import TemporaryDirectory

binary = str(Path(sys.argv[1] if len(sys.argv) > 1 else "target/debug/antikythera").resolve())
with socket.socket() as sock:
    sock.bind(("127.0.0.1", 0))
    addr = f"127.0.0.1:{sock.getsockname()[1]}"
relay = f"http://{addr}"

def invoke(*args, data=None, error=None):
    result = subprocess.run([binary, "--relay", relay, *map(str, args)],
                            input=data, capture_output=True, text=True, timeout=15)
    if error:
        assert result.returncode != 0 and error in result.stderr, (args, result.stderr)
        return
    assert result.returncode == 0, (args, result.stderr)
    return json.loads(result.stdout or "null")

def start(db):
    p = subprocess.Popen([binary, "serve", "--bind", addr, "--db", str(db)],
                         stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        for _ in range(75):
            try:
                with urllib.request.urlopen(relay + "/health", timeout=.5) as response:
                    assert response.read() == b"ok"
                return p
            except (OSError, urllib.error.URLError, TimeoutError):
                time.sleep(.1)
        raise AssertionError("relay never started")
    except BaseException:
        p.kill()
        p.wait()
        raise

with TemporaryDirectory() as directory:
    d = Path(directory)
    db, card, state = d/"relay.sqlite", d/"bob.card", d/"request.private"
    alice, bob, eve = [d/n for n in ("alice.identity", "bob.identity", "eve.identity")]
    ad, bd = d/"alice.room", d/"bob.room"
    server = start(db)
    try:
        a, b, e = [invoke("contact", "create", "--identity", p, "--name", n)["identity"]
                   for p, n in [(alice, "Alice"), (bob, "Bob"), (eve, "Eve")]]
        invoke("contact", "offer", "--identity", bob, "--card", card)
        invoke("contact", "offer", "--identity", bob, "--card", card)
        invoke("contact", "request", "--identity", alice, "--card", card, "--to", e,
               "--state", state, error="contact fingerprint mismatch")
        assert not state.exists()
        request = ["contact", "request", "--identity", alice, "--card", card, "--to", b, "--state", state]
        submitted = invoke(*request)
        room, ident = submitted["room"], submitted["request"]
        witness = json.loads(state.read_text())["witness"]
        assert state.stat().st_mode & 0o077 == 0
        assert not submitted["accepted"]
        assert invoke(*request) == submitted
        assert invoke("contact", "list", "--identity", eve) == []
        inbox = invoke("contact", "list", "--identity", bob)
        assert len(inbox) == 1 and inbox[0]["peer"] == a and inbox[0]["direction"] == "incoming"
        # Only synthetic fixture code reveals the private witness to verify that
        # the normal room join still cannot bypass a pending or two-party DM.
        test_invite = d/"test.invite"
        test_invite.write_text(witness)
        for path in [d/"pending-outsider", d/"pending-requester"]:
            invoke("join", "--invite", test_invite, "--profile", path, "--name", "Not admitted",
                   error="403")
        pending_profile = json.loads(alice.read_text())
        pending_profile["witness"] = witness
        sender_before = d/"pending-sender"
        sender_before.write_text(json.dumps(pending_profile))
        sender_before.chmod(0o600)
        invoke("members","--profile",sender_before,error="403")
        invoke("contact", "accept", "--identity", eve, "--id", ident, "--from", a,
               "--profile", d/"eve.room", error="404")
        invoke("contact", "accept", "--identity", bob, "--id", ident, "--from", e,
               "--profile", bd, error="applicant fingerprint mismatch")
        assert not bd.exists()
        open_room = ["contact", "open", "--identity", alice, "--state", state, "--profile", ad]
        invoke(*open_room, error="awaiting the recipient")
        assert not ad.exists()
        # A relay restart does not lose the pending request or the stable receipt.
        server.terminate()
        server.wait(timeout=10)
        server = start(db)
        assert invoke(*request) == submitted
        acceptance = ["contact", "accept", "--identity", bob, "--id", ident, "--from", a, "--profile", bd]
        accepted = invoke(*acceptance)
        assert accepted["accepted"]
        invoke("send", "--profile", bd, data="not yet connected", error="waiting for both")
        server.terminate()
        server.wait(timeout=10)
        server = start(db)
        # Simulate lost response: retry with the already-written profile and
        # independently recover requester state after another relay restart.
        assert invoke(*acceptance) == accepted
        assert invoke(*open_room)["room"] == room
        assert invoke(*open_room)["accepted"]
        invoke("join", "--invite", test_invite, "--profile", d/"third.party", "--name", "Third party", error="403")
        invoke("epoch-rotate", "--profile", bd, "--member", a, error="403")
        assert sorted(x["id"] for x in invoke("members", "--profile", ad)) == sorted([a, b])
        text_a, text_b = "DM Alice to Bob — synthetic", "DM Bob to Alice — synthetic"
        posted = invoke("send", "--profile", ad, data=text_a)
        received = invoke("listen", "--room", room, "--profile", bd, "--limit", 1)
        assert received["text"] == text_a and received["sender"] == a
        invoke("send", "--profile", bd, data=text_b)
        received = invoke("listen", "--room", room, "--profile", ad, "--after", posted["cursor"], "--limit", 1)
        assert received["text"] == text_b and received["sender"] == b
        with sqlite3.connect(db) as cn:
            entries = [row[0] for row in cn.execute("SELECT entry FROM messages WHERE room=?", (room,))]
            assert len(entries) == 2
            for entry in entries:
                assert sorted(json.loads(entry)["message"]["boxes"]) == sorted([a,b])
            stored = cn.execute("SELECT request,acceptance FROM contact_requests").fetchall()
            assert len(stored) == 1 and stored[0][1] is not None
            assert all(witness not in field for field in stored[0])
        for file in (db, Path(str(db) + "-wal")):
            if file.exists():
                content = file.read_bytes()
                assert all(word.encode() not in content for word in (witness, text_a, text_b))
        print("PASS: pinned identities, signed acceptance, pending and outsider denial, restart retries, pairwise DM and selected SSE, ciphertext-only contact persistence")
    finally:
        if server.poll() is None:
            server.terminate()
            server.wait(timeout=10)
