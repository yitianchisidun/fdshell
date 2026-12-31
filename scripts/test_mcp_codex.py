"""Observe MCP channel sharing in a real Codex app-server on Windows.

Use an isolated, empty desktop and two ephemeral threads. Invoke only
fdshell_status. No model turns, saved credentials or real connections.
"""

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
from tempfile import TemporaryDirectory
from threading import Timer
import time


def rpc(client, request_id, method, params):
    packet = {"method": method, "params": params}
    if request_id is not None:
        packet["id"] = request_id
    client.stdin.write((json.dumps(packet) + "\n").encode())
    client.stdin.flush()
    if request_id is None:
        return
    for line in client.stdout:
        reply = json.loads(line)
        if "method" in reply or reply.get("id") != request_id:
            continue
        if "error" in reply:
            raise RuntimeError(f"{method} failed with {reply['error'].get('code')}")
        return reply["result"]
    raise RuntimeError(f"Codex closed during {method}")


def observe(client, root, paired):
    rpc(client, 1, "initialize", {
        "clientInfo": {"name": "fdshell_lab", "title": "fdShell Lab", "version": "1.0"},
        "capabilities": {"experimentalApi": True},
    })
    rpc(client, None, "initialized", {})
    ids = []
    for i in range(2):
        result = rpc(client, 2 + i, "thread/start", {"cwd": str(root), "ephemeral": True})
        ids.append(result["thread"]["id"])
    assert ids[0] and ids[1] and ids[0] != ids[1]
    for i, thread in enumerate(ids):
        report = rpc(client, 4 + i, "mcpServerStatus/list", {
            "threadId": thread, "serverName": "fdshell",
        })
        servers = [s for s in report["data"] if s["name"] == "fdshell"]
        assert len(servers) == 1
        tools = servers[0]["tools"]
        assert all(t in tools for t in ("fdshell_status", "fdshell_connections", "fdshell_request_access"))
    sessions = {}
    for i, thread in enumerate(ids * 2):
        result = rpc(client, 6 + i, "mcpServer/tool/call", {
            "threadId": thread, "server": "fdshell", "tool": "fdshell_status", "arguments": {},
        })
        assert not result.get("isError")
        status = json.loads(result["content"][0]["text"])
        assert status["pairedConfiguration"] is paired
        assert status["connected"] and status["application"] == "Codex"
        assert status["session"] and status["toolCount"] == len(tools)
        assert sessions.setdefault(thread, status["session"]) == status["session"]
    # Sharing varies by host version and registration scope. Neither outcome
    # proves that thread IDs or the advertised client name are trustworthy.
    print(f"PASS Codex, two distinct threads, four status calls, {len(tools)} tools, "
          f"{len(set(sessions.values()))} MCP session(s)")
    return set(sessions.values())


def run(args, root, sealed=None):
    pairing = ', FDSHELL_PAIRED_CONFIG = ' + json.dumps(sealed) if sealed else ''
    home = root / "codex"
    home.mkdir()
    (home / "config.toml").write_text(f"""
check_for_update_on_startup = false
[analytics]
enabled = false
[mcp_servers.fdshell]
command = {json.dumps(str(args.bridge))}
args = ["--mcp"]
env = {{ LOCALAPPDATA = {json.dumps(str(root))}{pairing} }}
""", encoding="utf-8")
    allowed = {"SYSTEMROOT", "TEMP", "TMP", "PATH", "WINDIR", "SYSTEMDRIVE", "COMSPEC",
               "PROGRAMFILES", "PATHEXT", "USERNAME", "NUMBER_OF_PROCESSORS", "PROCESSOR_ARCHITECTURE"}
    env = {k: v for k, v in os.environ.items() if k.upper() in allowed}
    env.update(CODEX_HOME=str(home), LOCALAPPDATA=str(root), APPDATA=str(root),
               USERPROFILE=str(root), HOME=str(root), HTTP_PROXY="http://127.0.0.1:9",
               HTTPS_PROXY="http://127.0.0.1:9")
    info = subprocess.STARTUPINFO()
    info.dwFlags |= subprocess.STARTF_USESHOWWINDOW
    options = dict(cwd=root, env=env, startupinfo=info, creationflags=subprocess.CREATE_NO_WINDOW)
    app = subprocess.Popen([args.app], **options, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        for _ in range(100):
            if (root / "fdshell" / "mcp-session.bin").exists():
                break
            assert app.poll() is None
            time.sleep(0.1)
        else:
            raise RuntimeError("Isolated fdShell desktop failed to start")
        previous = set()
        for _ in range(2):
            with subprocess.Popen([args.codex, "app-server", "--listen", "stdio://"], **options,
                                  stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=subprocess.DEVNULL) as client:
                watchdog = Timer(35, client.kill)
                watchdog.start()
                try:
                    current = observe(client, root, sealed is not None)
                    assert previous.isdisjoint(current), "new app-server reused an old session"
                    previous = current
                finally:
                    client.stdin.close()
                    try:
                        client.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        client.kill()
                    finally:
                        watchdog.cancel()
        print("PASS new app-server gets a fresh MCP session")
    finally:
        if app.poll() is None:
            app.terminate()
        app.wait(timeout=10)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("app", "bridge"):
        parser.add_argument("--" + name, required=True, type=lambda p: Path(p).resolve(strict=True))
    parser.add_argument("--codex", default=shutil.which("codex"))
    args = parser.parse_args()
    if os.name != "nt" or not args.codex:
        parser.error("Requires Windows and a Codex CLI with app-server support")
    with TemporaryDirectory(prefix="fdshell-codex-", ignore_cleanup_errors=True) as temp:
        run(args, Path(temp))


if __name__ == "__main__":
    main()
