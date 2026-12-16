#!/usr/bin/env python3
"""Real v1 relay, isolated temporary profiles and live Streamable HTTP MCP."""
import json
import os
from pathlib import Path
import secrets
import socket
import subprocess
import tempfile
import time
import urllib.error
import urllib.request

ROOT = Path(os.environ.get("CARGO_TARGET_DIR", "target")).resolve() / "debug"
CLI = ROOT / "antikythera"
MCP = ROOT / "antikythera-mcp"
HTTP = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def address():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return f"127.0.0.1:{sock.getsockname()[1]}"


def rpc(url, method, params=None, token=None, origin=None, host=None, expected=200):
    data = {"jsonrpc": "2.0", "id": 1, "method": method}
    if params is not None:
        data["params"] = params
    req = urllib.request.Request(url, json.dumps(data).encode(), headers={
        "Content-Type": "application/json",
        "Accept": "application/json, text/event-stream",
        "MCP-Protocol-Version": "2025-11-25",
    })
    if token is not None:
        req.add_header("Authorization", f"Bearer {token}")
    if origin is not None:
        req.add_header("Origin", origin)
    if host is not None:
        req.add_header("Host", host)
    try:
        with HTTP.open(req, timeout=10) as response:
            assert response.status == expected, response.status
            assert response.headers["Cache-Control"] == "no-store"
            return json.load(response)
    except urllib.error.HTTPError as exc:
        assert exc.code == expected, (exc.code, exc.read())
        return None


def ready(proc, url):
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline:
        assert proc.poll() is None, proc.returncode
        try:
            with HTTP.open(url, timeout=1):
                return
        except urllib.error.HTTPError as exc:
            assert exc.code == 401, exc.code
            return
        except OSError:
            time.sleep(0.05)
    raise AssertionError("service did not start")


def stop(proc):
    if proc.poll() is None:
        proc.terminate()
        try:
            proc.wait(timeout=3)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=3)


def test(root):
    relay_addr, read_addr, write_addr = (address() for _ in range(3))
    relay = f"http://{relay_addr}"
    read, write = (f"http://{x}/mcp" for x in (read_addr, write_addr))
    jobs = []

    def start(*args):
        job = subprocess.Popen([str(x) for x in args], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        jobs.append(job)
        return job

    def cli(*args, inputs=None, expected=0):
        run = subprocess.run([str(CLI), "--relay", relay, *map(str, args)], input=inputs,
                             capture_output=True, text=True, timeout=12)
        assert (run.returncode == 0) == (expected == 0), (run.returncode, run.stderr)
        return [json.loads(line) for line in run.stdout.splitlines()]

    def tool(url, token, name, **arguments):
        return rpc(url, "tools/call", {"name": name, "arguments": arguments}, token)

    try:
        ready(start(CLI, "serve", "--db", root / "db", "--bind", relay_addr), relay + "/health")
        one, two = root / "one.json", root / "two.json"
        room_ids = []
        for name, profile in (("one", one), ("two", two)):
            invite = root / f"{name}.invite"
            cli("invite", "--output", invite)
            room_ids.append(cli("join", "--invite", invite, "--profile", profile, "--name", name)[0]["room"])
        room, other = room_ids
        cli("send", "--profile", one, "--room", room, inputs="first")
        cli("send", "--profile", one, "--room", other, inputs="must not arrive", expected=1)
        cli("send", "--profile", two, "--room", other, inputs="outside room")

        token = secrets.token_hex(32)
        token_path = root / "token"
        token_path.write_text(token + "\n")
        token_path.chmod(0o600)
        config = ("--relay", relay, "--profile", one, "--room", room, "--cli", CLI, "--token-file", token_path)
        # Refuse public bind even if the operator's other settings are valid.
        refused = subprocess.run([MCP, *map(str, config), "--bind", "0.0.0.0:0"],
                                 capture_output=True, text=True, timeout=5)
        assert refused.returncode != 0 and "loopback" in refused.stderr
        token_path.chmod(0o644)
        refused = subprocess.run([MCP, *map(str, config), "--bind", read_addr],
                                 capture_output=True, text=True, timeout=5)
        token_path.chmod(0o600)
        assert refused.returncode != 0 and "group or other access" in refused.stderr
        ready(start(MCP, *config, "--bind", read_addr), read)
        ready(start(MCP, *config, "--bind", write_addr, "--allow-send"), write)

        rpc(read, "tools/list", expected=401)
        rpc(read, "tools/list", token=secrets.token_hex(32), expected=401)
        rpc(read, "tools/list", token=token, origin="http://example.test", expected=403)
        rpc(read, "tools/list", token=token, host="example.test", expected=403)
        init = rpc(read, "initialize", {
            "protocolVersion": "2025-11-25", "capabilities": {},
            "clientInfo": {"name": "synthetic-mcp-client", "version": "0.0.1"},
        }, token)
        assert "tools" in init["result"]["capabilities"], init
        assert [x["name"] for x in rpc(read, "tools/list", token=token)["result"]["tools"]] == ["messages_since"]
        assert set(x["name"] for x in rpc(write, "tools/list", token=token)["result"]["tools"]) == {"messages_since", "send_message"}

        denied = tool(read, token, "send_message", text="not allowed")
        assert "error" in denied or denied["result"]["isError"]
        invalid = tool(read, token, "messages_since", after=0, limit=1, room=other)
        assert "error" in invalid or invalid["result"]["isError"]
        before = tool(read, token, "messages_since", after=0, limit=4)["result"]["structuredContent"]
        assert [e["text"] for e in before["events"]] == ["first"], before
        assert before["room"] == room and before["cursor"] > 0
        after = tool(read, token, "messages_since", after=before["cursor"], limit=1)["result"]["structuredContent"]
        assert after["events"] == [] and after["cursor"] == before["cursor"], after

        message = "hello; $(not a shell command)"
        sent = tool(write, token, "send_message", text=message)["result"]["structuredContent"]
        fresh = tool(read, token, "messages_since", after=before["cursor"], limit=1)["result"]["structuredContent"]
        assert [e["text"] for e in fresh["events"]] == [message] and fresh["cursor"] == sent["receipt"]["cursor"]
        print("MCP auth, host/origin checks, read-only/opt-in send and v1 room/cursor isolation passed")
    finally:
        for proc in reversed(jobs):
            stop(proc)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        test(Path(tmp))
