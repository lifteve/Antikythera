#!/usr/bin/env python3
"""Opt-in macOS journey using live MCP, an isolated relay DB and synthetic Keychain slots."""
import argparse
import hashlib
import json
import secrets
import subprocess
import sys
import tempfile
from pathlib import Path

# Keep the checkout clean when sharing the protocol helpers.
sys.dont_write_bytecode = True
from mcp_e2e import CLI, MCP, address, ready, rpc, stop  # noqa: E402

SERVICE = "com.lifteve.antikythera.account.v2"


def journey(root, show_logs=False):
    relay_addr, legacy_addr, mcp_addr = (address() for _ in range(3))
    relay, legacy = f"http://{relay_addr}", f"http://{legacy_addr}"
    mcp = f"http://{mcp_addr}/mcp"
    owner = f"mcp_owner_{secrets.token_hex(12)}"
    guest = f"mcp_guest_{secrets.token_hex(12)}"
    db = root / "account.sqlite3"
    jobs = []
    registered = set()

    def start(*args, trace=None):
        command = list(map(str, args))
        if trace:
            command.append("--log-stdout")
        if trace and not show_logs:
            with (root / trace).open("w") as output:
                proc = subprocess.Popen(command, stdout=output, stderr=subprocess.DEVNULL)
        else:
            proc = subprocess.Popen(command, stdout=None if trace else subprocess.DEVNULL,
                                    stderr=None if trace else subprocess.DEVNULL)
        jobs.append(proc)
        return proc

    def cli(*args, endpoint=relay, slot=None, inputs=None, success=True):
        command = [str(CLI), "--relay", endpoint]
        if slot is not None:
            command.extend(("--account-slot", slot))
        result = subprocess.run(command + list(map(str, args)), input=inputs,
                                capture_output=True, text=True, timeout=20)
        assert (result.returncode == 0) == success, (args, result.returncode, result.stderr)
        rows = [json.loads(line) for line in result.stdout.splitlines()]
        return rows[0] if len(rows) == 1 else rows

    def register(slot):
        registered.add(slot)
        return cli("account", "--slot", slot, "register")["registration_id"]

    def approve(registration_id):
        cli("account-admin", "approve", "--db", db, "--registration-id", registration_id)

    def call(bearer, action, ok=True, **arguments):
        result = rpc(mcp, "tools/call", {"name": action, "arguments": arguments}, bearer)
        assert ("error" not in result and not result["result"].get("isError")) == ok, result
        if ok:
            return result["result"]["structuredContent"]

    try:
        ready(start(CLI, "serve-account-rooms", "--bind", relay_addr, "--db", db,
                    trace="relay.log"), relay + "/health?private-query-fixture")
        ready(start(CLI, "serve", "--bind", legacy_addr, "--db", root / "legacy.db"), legacy + "/health")
        approve(register(owner))
        guest_request = register(guest)
        invite = root / "test.invite"
        owner_profile = root / "owner.json"
        guest_profile = root / "guest.json"
        cli("invite", "--output", invite)
        room = cli("join", "--invite", invite, "--profile", owner_profile, "--name", "Synthetic owner",
                   slot=owner)["room"]
        # Generate the private profile against a separate synthetic v1 relay so
        # neither profile creation nor the invitation proves v2 approval.
        guest_member = cli("join", "--invite", invite, "--profile", guest_profile,
                           "--name", "Synthetic guest", endpoint=legacy)["member"]
        cli("epoch-rotate", "--profile", owner_profile, slot=owner)
        token = secrets.token_hex(32)
        token_path = root / "token"
        token_path.write_text(token + "\n")
        token_path.chmod(0o600)
        ready(start(MCP, "--bind", mcp_addr, "--relay", relay, "--cli", CLI, "--profile", guest_profile,
                    "--account-slot", guest, "--room", room, "--token-file", token_path, "--allow-send",
                    trace="mcp.log"), mcp)

        # The connector can start, but its tools cannot open a room when the
        # configured account registration is still pending.
        call(token, "messages_since", ok=False, after=0, limit=1)
        call(token, "send_message", ok=False, text="pending account must not send")
        approve(guest_request)
        old = cli("account", "--slot", guest, "login")
        # Asking for a session registers the cryptographic candidate but does
        # not grant membership in an already epoch-enabled room.
        call(token, "messages_since", ok=False, after=0, limit=1)
        call(token, "send_message", ok=False, text="unadmitted candidate must not send")
        rotated = cli("epoch-rotate", "--profile", owner_profile, "--member", guest_member, slot=owner)
        assert guest_member in rotated["members"], rotated
        cli("send", "--profile", owner_profile, "--room", room, slot=owner, inputs="before key rotation")
        received = call(token, "messages_since", after=0, limit=1)
        assert received["room"] == room
        assert [row["text"] for row in received["events"]] == ["before key rotation"], received
        call(token, "messages_since", ok=False, after=0, limit=1, room="ab" * 32)

        new = cli("account", "--slot", guest, "rotate")
        assert new["user_id"] == old["user_id"] and new["signing_key"] != old["signing_key"]
        assert new["conversation_public_key"] == old["conversation_public_key"]
        sent = call(token, "send_message", text="after key rotation")
        after = call(token, "messages_since", after=received["cursor"], limit=1)
        assert sent["receipt"]["cursor"] == after["cursor"]
        assert [row["text"] for row in after["events"]] == ["after key rotation"], after

        cli("epoch-rotate", "--profile", owner_profile, slot=owner)
        call(token, "messages_since", ok=False, after=after["cursor"], limit=1)
        call(token, "send_message", ok=False, text="removed member must not send")
        if not show_logs:
            relay_log = (root / "relay.log").read_text()
            mcp_log = (root / "mcp.log").read_text()
            for expected in [
                "relay listening", "POST route=/v2/registrations status=200 stage=registration_pending",
                "POST route=/v2/registrations/status status=200 stage=registration_approved",
                "POST route=/v2/sessions status=200", "relay room_epoch_committed",
                "GET route=/v1/rooms/{room}/events status=403", "relay message_committed",
                "relay sse_open", "relay sse_emit", "relay sse_close",
            ]:
                assert expected in relay_log, expected
            for expected in [
                "mcp listening", "route=/mcp status=401", "tool=messages_since outcome=error",
                "tool=messages_since outcome=ok", "tool=send_message outcome=ok",
            ]:
                assert expected in mcp_log, expected
            for secret in [
                token, room, owner, guest, guest_request, str(guest_profile),
                "before key rotation", "after key rotation", "private-query-fixture",
            ]:
                assert secret not in relay_log and secret not in mcp_log, "sensitive log field"
        print("Approved MCP: registration gate, owner admission, scoped read/write, key rotation and removal passed")
    finally:
        for proc in reversed(jobs):
            stop(proc)
        for slot in registered:
            # The origin is normalized with a trailing slash by the CLI.
            item = hashlib.sha256(f"{relay}/\0{slot}".encode()).hexdigest()
            subprocess.run(
                ["/usr/bin/security", "delete-generic-password", "-s", SERVICE, "-a", item],
                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=10, check=False,
            )
            (Path.home() / "Library/Application Support/Antikythera/keychain-locks" / item).unlink(missing_ok=True)


if __name__ == "__main__":
    if sys.platform != "darwin":
        sys.exit("This opt-in E2E requires macOS Keychain.")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--show-logs", action="store_true", help="stream relay and MCP diagnostics to this terminal")
    with tempfile.TemporaryDirectory() as tmp:
        journey(Path(tmp), show_logs=parser.parse_args().show_logs)
