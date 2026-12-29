"""Crash tests using the real CLI and the local signed-object fixture."""
import hashlib
import json
import os
from pathlib import Path
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request

from attachments_e2e import ACCESS, BIN, COUNTS, GETS, S3, SECRET, STORED, ThreadingHTTPServer, cli

committed = threading.Event()
release = threading.Event()
attempts = []


class LostReplyStore(S3):
    def do_PUT(self):
        attempts.append(self.path.split("?")[0])
        super().do_PUT()

    def empty(self, code):
        if self.command == "PUT" and code == 200 and len(attempts) == 2:
            committed.set()
            assert release.wait(20)
            self.close_connection = True
            return
        super().empty(code)


def exercise(base, root):
    invite = root / "invite"
    cli(base, "invite", "--output", invite)
    alice, bob = root / "alice", root / "bob"
    cli(base, "join", "--invite", invite, "--profile", alice, "--name", "Alice")
    bid = cli(base, "join", "--invite", invite, "--profile", bob, "--name", "Bob")["member"]
    cli(base, "epoch-rotate", "--profile", alice, "--member", bid)
    src, state = root / "src", root / "resume"
    original = os.urandom(10 * 1024 * 1024 + 1024)
    src.write_bytes(original)
    send = ["attach", "--profile", alice, "--file", src, "--resume", state]
    child = subprocess.Popen([BIN, "--relay", base, *send])
    try:
        assert committed.wait(60), "second PUT never committed"
    finally:
        child.kill()
        child.wait(timeout=5)
        release.set()
    transfer = json.loads(state.read_text())["plan"]["id"]
    assert cli(base, *send)["attachment_id"] == transfer
    assert attempts == [f"/fixture/transfers/{transfer}/chunks/{i}" for i in range(2)]
    assert list(COUNTS.values()) == [1, 1]
    print("PASS: no duplicate PUT after lost reply and uploader death")

    directory = root / "download"
    directory.mkdir()
    output = directory / "file"
    retry = ["download", "--profile", bob, "--id", transfer, "--output", output]
    # Each ciphertext chunk fits. Only the final plaintext write crosses the limit.
    if sys.platform == "linux":
        wrapper = (
            "import os,resource,signal,sys; "
            "signal.signal(signal.SIGXFSZ, signal.SIG_DFL); "
            "resource.setrlimit(resource.RLIMIT_FSIZE, (int(sys.argv[1]),)*2); "
            "os.execv(sys.argv[2],sys.argv[2:])"
        )
        killed = subprocess.run([sys.executable, "-c", wrapper, str(len(original) - 1),
                                 BIN, "--relay", base, *retry], timeout=70)
        assert killed.returncode == -signal.SIGXFSZ, killed.returncode
        assert not output.exists()
        cache, = directory.iterdir()
        assert cache.name.startswith(".antikythera-download-")
        assert {f.read_bytes() for f in cache.iterdir()} == {v[0] for v in STORED.values()}
        assert list(GETS.values()) == [1, 1]
        print("PASS: fatal signal during assembly left only authenticated ciphertext")
    result = cli(base, *retry)
    assert list(GETS.values()) == [1, 1]
    assert result["sha256"] == hashlib.sha256(original).hexdigest()
    assert list(directory.iterdir()) == [output] and output.read_bytes() == original
    print("PASS: complete SHA-256 match and one GET per chunk across restarts")


def main():
    with ThreadingHTTPServer(("127.0.0.1", 0), LostReplyStore) as store, tempfile.TemporaryDirectory() as temp:
        threading.Thread(target=store.serve_forever, daemon=True).start()
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            addr = f"127.0.0.1:{sock.getsockname()[1]}"
        base = f"http://{addr}"
        root = Path(temp)
        env = dict(os.environ, ANT_S3_ENDPOINT=f"http://127.0.0.1:{store.server_port}",
                   ANT_S3_BUCKET="fixture", ANT_S3_ACCESS_KEY_ID=ACCESS,
                   ANT_S3_SECRET_ACCESS_KEY=SECRET, ANT_S3_REGION="auto")
        relay = subprocess.Popen([BIN, "serve", "--bind", addr, "--db", root / "db"], env=env)
        try:
            for _ in range(50):
                try:
                    with urllib.request.urlopen(base + "/health", timeout=1) as res:
                        assert res.read() == b"ok"
                    break
                except OSError:
                    time.sleep(.1)
            else:
                raise AssertionError("relay failed to start")
            exercise(base, root)
        finally:
            relay.terminate()
            relay.wait(timeout=10)
            store.shutdown()


if __name__ == "__main__":
    main()
