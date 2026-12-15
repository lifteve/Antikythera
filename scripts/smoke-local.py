#!/usr/bin/env python3
"""Smoke test a running Antikythera relay and a real S3-compatible backend."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import select
import subprocess
import tempfile


def command(binary, relay, *args):
    return json.loads(subprocess.run(
        [binary, "--relay", relay, *map(str, args)], capture_output=True, text=True,
        check=True, timeout=120,
    ).stdout or "null")


def command_listen(binary, relay, profile):
    return subprocess.Popen(
        [binary, "--relay", relay, "listen", "--profile", str(profile), "--limit", "1"],
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
    )


def digest(path):
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


def smoke(args, work):
    binary = str(Path(args.bin).resolve())
    def send(*cli):
        return command(binary, args.relay, *cli)

    invite = work / "room.invite"
    alice, bob = (work / f"{name.lower()}.profile.json" for name in ("Alice", "Bob"))
    send("invite", "--output", invite)
    send("join", "--invite", invite, "--profile", alice, "--name", "Alice")
    bob_member = send("join", "--invite", invite, "--profile", bob, "--name", "Bob")
    send("epoch-rotate", "--profile", alice, "--member", bob_member["member"])

    source = work / "source.bin"
    with source.open("wb") as file:
        for _ in range(11):
            file.write(os.urandom(1024 * 1024))

    with command_listen(binary, args.relay, bob) as listener:
        try:
            ready, _, _ = select.select([listener.stderr], [], [], 15)
            if not ready or not listener.stderr.readline().startswith("listening on "):
                raise RuntimeError("SSE did not start")
            posted = send("attach", "--profile", alice, "--file", source,
                          "--resume", work / "source.upload-state.json")
            stdout, stderr = listener.communicate(timeout=30)
            if listener.returncode != 0:
                raise RuntimeError(stderr or "listen failed")
            notice = json.loads(stdout)
            if notice["type"] != "attachment" or notice["attachment_id"] != posted["attachment_id"]:
                raise RuntimeError("SSE notification did not match the uploaded attachment")
        finally:
            if listener.poll() is None:
                listener.kill()
                listener.wait()
    received = work / "received.bin"
    send("download", "--profile", bob, "--id", notice["attachment_id"], "--output", received)
    checksum = digest(source)
    if checksum != digest(received) or source.stat().st_size != 11 * 1024 * 1024:
        raise RuntimeError("whole-file size or SHA-256 mismatch")
    print(json.dumps({"attachment_id":notice["attachment_id"], "cursor":notice["cursor"],
                      "bytes":source.stat().st_size, "sha256":checksum, "result":"pass"}))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin", default="target/debug/antikythera")
    parser.add_argument("--relay", default=os.environ.get("ANT_RELAY_URL", "http://127.0.0.1:7878"))
    parser.add_argument("--keep", type=Path, help="create this new directory and retain client files for restart checks")
    args = parser.parse_args()
    try:
        if args.keep is not None:
            args.keep.mkdir(mode=0o700)
            smoke(args, args.keep)
        else:
            with tempfile.TemporaryDirectory() as directory:
                smoke(args, Path(directory))
    except subprocess.CalledProcessError as error:
        raise SystemExit(error.stderr.rstrip() or f"CLI failed ({error.returncode})") from error


if __name__ == "__main__":
    main()
