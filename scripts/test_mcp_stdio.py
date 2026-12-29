"""Windows release smoke test. Isolated desktop, synthetic MCP clients, no remote calls."""

import json
import re
import ctypes
from ctypes import wintypes
import os
import sqlite3
import subprocess
import sys
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from pathlib import Path
from tempfile import TemporaryDirectory


def send(process, method, args, request_id=None, *, wait=True):
    message = dict(jsonrpc="2.0", method=method, params=args)
    if request_id is not None:
        message["id"] = request_id
    process.stdin.write(json.dumps(message).encode() + b"\n")
    process.stdin.flush()
    if request_id is None or not wait:
        return
    frame = process.stdout.readline()
    assert frame and b"CANARY" not in frame, method
    if method == "tools/list":
        assert len(frame.rstrip(b"\r\n")) <= 64 * 1024
        print("Complete tool list frame", len(frame) - 1, "bytes")
    result = json.loads(frame)
    assert result["jsonrpc"] == "2.0" and result["id"] == request_id
    return result


def invoke(client, meta, tool, arguments, request_id):
    params = dict(meta, name=tool, arguments=arguments)
    return send(client, "tools/call", params, request_id)["result"]


def query(client, meta):
    timings = []
    for index in range(20):
        started = time.perf_counter()
        data = invoke(client, meta, "fdshell_status", {}, 100 + index)
        timings.append((time.perf_counter() - started) * 1000)
        details = json.loads(data["content"][0]["text"])
        assert details["idleTimeoutSeconds"] == 1800
        assert details == data["structuredContent"]
        assert details["toolCount"] == len(EXPECTED) and details["version"]
    for index, tool in enumerate(
        ("fdshell_ssh_metrics", "fdshell_sql_summary", "fdshell_redis_summary"), 120
    ):
        assert invoke(client, meta, tool, {}, index)["isError"]
    assert invoke(client, meta, "fdshell_status", {"password": "CANARY"}, 130)["isError"]
    return timings


# Independent, explicit inventory. A missing module must not make the
# negative test suite smaller and still pass.
FAMILIES = {
    "ssh": "metrics exec monitor processes stop",
    "sftp": "list read log write manage",
    "sql": "summary inspect query catalog update add_column manage insert",
    "redis": "summary inspect get set console scan read hset expire",
    "mqtt": "inspect subscribe shared publish retain clear_retained",
    "queue": "probe",
    "kafka": "list brokers groups detail lag read publish create",
    "rocketmq": "list detail lag read publish",
    "rabbitmq": "list exchanges bindings requeue publish exchange declare bind ack",
    "docker": "list inspect logs control hub plan deploy engine resource create rename",
}
EXPECTED = {"fdshell_status", "fdshell_connections"} | {
    f"fdshell_{family}_{op}" for family, ops in FAMILIES.items() for op in ops.split()
}
MUTATING = set("""
ssh_exec ssh_stop sftp_write sftp_manage sql_update sql_manage sql_insert sql_add_column
redis_set redis_hset redis_expire mqtt_shared mqtt_publish mqtt_retain mqtt_clear_retained
kafka_publish kafka_create rocketmq_publish rabbitmq_ack rabbitmq_declare rabbitmq_bind
rabbitmq_requeue rabbitmq_exchange rabbitmq_publish docker_control docker_deploy
docker_rename docker_create
""".split())


def all_tools(client, metadata, tools):
    # Conform to each advertised input schema but use an expired handle so
    # neither an authorization request nor a remote operation is possible.
    samples = {
        "line": "PING", "cursor": "0", "position": "0", "deadlineMs": "-1",
        "seconds": "60", "value": "new", "resourceId": "a" * 64, "partitions": "1",
        "expectedSha256": "", "input": "", "version": "", "pid": "42", "confirmPid": "42", "startTicks": "1",
        "id": "a" * 64, "image": "sha256:" + "1" * 64, "sql": "SELECT 1",
        "offset": "0", "partition": "0", "limit": "1", "page": "1",
        "hostPort": "", "containerPort": "", "payload": "CANARY",
    }
    denied = 0
    for i, tool in enumerate(tools, 301):
        name = tool["name"]
        schema = tool["inputSchema"]
        if name in {"fdshell_connections", "fdshell_status"}:
            continue
        assert schema["additionalProperties"] is False
        args = {"connectionId": "expired"}
        command = schema["properties"].get("command")
        if command and command["type"] == "object":
            args["command"] = {
                field: command["properties"][field].get("enum", [samples.get(field, "test")])[0]
                for field in command["required"]
            }
            if name == "fdshell_sftp_log":
                args["command"]["path"] = "test.log"
        elif command:
            args["command"] = command.get("enum", ["pwd"])[0]
        # Only these synthetic expired handles may be repeated. An excess
        # request must be rejected before dispatch without dropping the pipe.
        params = dict(metadata, name=name, arguments=args)
        reply = send(client, "tools/call", params, i)
        if "error" in reply:
            assert reply["error"]["code"] == -32000 and reply["error"]["message"].startswith("RATE_LIMIT:")
            time.sleep(1.05)
            reply = send(client, "tools/call", params, i + 1000)
            print("PASS explicit rate limit and same-session recovery")
        result = reply["result"]
        assert result["isError"] and "CONNECTION_EXPIRED" in result["content"][0]["text"], name
        denied += 1
    unknown = send(client, "tools/call", dict(metadata, name="CANARY", arguments={}), 499)
    assert unknown["error"]["code"] == -32602
    print("PASS expired handles for", denied, "tools and unknown name")
    return denied + 1


def exercise(first, second, root):
    info = dict(name="codex", version="1")
    params = dict(protocolVersion="2025-11-25", clientInfo=info, capabilities={})
    meta = dict(protocolVersion="2026-07-28", clientInfo=info, clientCapabilities={})
    modern = {"_meta": {"io.modelcontextprotocol/" + k: v for k, v in meta.items()}}
    init = send(first, "initialize", params, 1)["result"]
    assert init["protocolVersion"] == params["protocolVersion"]
    send(first, "notifications/initialized", {})
    for i, method in enumerate(("server/discover", "tools/list", "resources/list", "resources/templates/list", "resources/read"), 200):
        params = dict(modern, uri="fdshell://session/summary") if method == "resources/read" else modern
        request_id = "t" * 128 if method == "tools/list" else i
        result = send(second, method, params, request_id)["result"]
        assert result["resultType"] == "complete"
        if method == "tools/list":
            modern_tools = result["tools"]
        assert result["ttlMs"] == 0 and result["cacheScope"] == "private"
    tools = send(first, "tools/list", {}, 2)["result"]["tools"]
    names = {tool["name"] for tool in tools}
    assert len(names) == len(tools)
    assert {"fdshell_ssh_exec", "fdshell_sql_inspect", "fdshell_redis_inspect", "fdshell_mqtt_inspect"} <= names
    assert tools == modern_tools
    assert names == EXPECTED, sorted(names ^ EXPECTED)
    doc = Path(__file__).resolve().parents[1] / "docs/mcp-coverage.md"
    index = doc.read_text(encoding="utf-8").split("## 请求和结果")[0].split("## 工具索引")[-1]
    listed = re.findall(r"`(fdshell_[a-z_]+)`", index)
    assert sorted(listed) == sorted(names), "MCP tool index missing or duplicated"
    writes = {op for row in index.splitlines() if row.startswith("| ")
              for op in re.findall(r"`fdshell_([a-z_]+)`", row.split("|")[-2])}
    assert writes == MUTATING, "MCP tool index access mismatch"
    for tool in tools:
        op = tool["name"].removeprefix("fdshell_")
        assert tool["annotations"]["readOnlyHint"] == (op not in MUTATING), op
        schema = tool["inputSchema"]
        assert schema["type"] == "object" and schema["additionalProperties"] is False
        if op in {"redis_scan", "kafka_read", "docker_logs"}:
            command = schema["properties"]["command"]
            fields = command["properties"]
            extra = {"redis_scan": {"keyType"},
                     "kafka_read": {"messageKey", "keyEncoding", "headers"},
                     "docker_logs": {"filterText", "context"}}[op]
            assert extra <= fields.keys() and extra.isdisjoint(command["required"]), op
            if op == "redis_scan":
                assert set(fields["keyType"]["enum"]) == {"string", "hash", "list", "set", "zset", "stream"}
            if op == "docker_logs":
                assert fields["context"]["enum"] == ["0", "2"]
    for client, metadata in ((first, {}), (second, modern)):
        for method in ("tools/list", "resources/list", "resources/templates/list"):
            assert send(client, method, dict(metadata, cursor="invalid"), 501)["error"]["code"] == -32602
    print("PASS identical discovery, read/write annotations and invalid cursors", len(names))
    assert "resources" in send(first, "resources/list", {}, 3)["result"]
    assert "result" in send(first, "resources/read", {"uri": "fdshell://session/summary"}, 4)
    rejected = [
        ("fdshell_sql_inspect", "DELETE FROM x"),
        ("fdshell_redis_inspect", "DEL x"),
        ("fdshell_ssh_exec", "pwd\nls"),
    ]
    for index, (name, command) in enumerate(rejected, 5):
        assert invoke(first, {}, name, {"command": command,"connectionId":"expired"}, index)["isError"]
    # Exercise both protocol generations, including a burst over 64 requests.
    extra = all_tools(first, {}, tools) + all_tools(second, modern, tools)
    time.sleep(1.05)

    def last_action():
        with closing(sqlite3.connect(root / "mcp-audit.sqlite3")) as db:
            return db.execute("SELECT action FROM events ORDER BY id DESC LIMIT 1").fetchone()[0]
    denied = last_action()
    assert isinstance(denied, bytes) and len(denied) == 16
    with ThreadPoolExecutor(2) as pool:
        one = pool.submit(query, first, {})
        two = pool.submit(query, second, modern)
        samples = sorted(one.result() + two.result())
    print(f"Status with durable audit, {len(samples)} requests, p95 {samples[37]:.2f} ms")

    for client, metadata in [(first,{}),(second,modern)]:
        data = invoke(client, metadata, "fdshell_connections", {}, 70)
        directory = json.loads(data["content"][0]["text"])
        assert directory["connections"] == []
        assert data["structuredContent"] == directory
        data = invoke(client, metadata, "fdshell_ssh_exec", {"connectionId":"expired","command":"echo CANARY"}, 71)
        assert data["isError"] and "CONNECTION_EXPIRED" in data["content"][0]["text"]
    for client in (first, second):
        client.stdin.close()
        assert client.wait(timeout=5) == 0
    with closing(sqlite3.connect(root / "mcp-audit.sqlite3")) as db:
        assert db.execute("SELECT count(DISTINCT session) FROM events").fetchone()[0] == 2
        counts = dict(db.execute("SELECT action,count(*) FROM events GROUP BY action"))
        assert counts[denied] == 13 + extra and 42 in counts.values(), sorted(counts.values())
    assert not any(b"CANARY" in f.read_bytes() for f in root.glob("mcp-audit*"))
    print("PASS client isolation, policy denial, expired handles, reuse, audit redaction")


def activation(gui, launch):
    user = ctypes.windll.user32
    found = []
    @ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    def window(hwnd, _):
        pid = wintypes.DWORD()
        user.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
        title = ctypes.create_unicode_buffer(128)
        user.GetWindowTextW(hwnd, title, 128)
        if pid.value == gui.pid and title.value == "fdshell":
            found.append(hwnd)
        return True
    user.EnumWindows(window, 0)
    assert len(found) == 1, found
    hwnd = found[0]
    # A new process may advertise its window before the first frame is visible.
    def await_state(predicate):
        until = time.monotonic() + 4
        while gui.poll() is None and time.monotonic() < until:
            if predicate():
                return
            time.sleep(.025)
        raise AssertionError("test window did not reach the expected state")
    await_state(lambda: user.IsWindowVisible(hwnd))
    user.ShowWindow(hwnd, 6)
    await_state(lambda: user.IsIconic(hwnd))
    assert launch().wait(timeout=6)==0
    await_state(lambda: not user.IsIconic(hwnd) and user.IsWindowVisible(hwnd))
    print("PASS second launch restores original minimized desktop")
    return hwnd

def burst(clients, root):
    # Measure the actual stdio -> pipe -> GUI server -> encrypted audit -> stdio
    # round trip. No synthetic sleeps in the timed path or shared client objects.
    gate = threading.Barrier(len(clients), timeout=5)

    def events():
        with closing(sqlite3.connect(root / "mcp-audit.sqlite3")) as db:
            return db.execute("SELECT COUNT(*) FROM events").fetchone()[0]

    def measure(child, session):
        timings = []
        gate.wait()
        for req in range(10, 34):
            start = time.perf_counter_ns()
            data = invoke(child, {}, "fdshell_status", {}, req)
            timings.append((time.perf_counter_ns() - start) / 1e6)
            assert json.loads(data["content"][0]["text"])["session"] == session
        return timings

    before = events()
    with ThreadPoolExecutor(len(clients)) as pool:
        jobs = [pool.submit(measure, *client) for client in clients]
        samples = sorted(ms for job in jobs for ms in job.result())
    n = len(clients) * 24
    assert events() - before == n == len(samples)
    print(f"Concurrent stdio {len(clients)} x 24, {n} durable events, "
          f"median {samples[n//2]:.2f} ms p95 {samples[(95*n-1)//100]:.2f} ms "
          f"p99 {samples[(99*n-1)//100]:.2f} ms max {samples[-1]:.2f} ms")


def capacity(launch,gui,hwnd,root):
    params = dict(protocolVersion="2025-11-25",clientInfo=dict(name="codex",version="1"),capabilities={})
    def connect():
        child=launch("--mcp")
        send(child,"initialize",params,1)
        send(child,"notifications/initialized",{})
        data=invoke(child,{},"fdshell_status",{},2)
        return child,json.loads(data["content"][0]["text"])["session"]
    ctypes.windll.user32.ShowWindow(hwnd,6)
    clients=[connect() for _ in range(16)]
    assert len({session for child,session in clients})==16
    burst(clients, root)
    full=launch("--mcp")
    assert full.wait(timeout=4)==0 and b"SESSION_LIMIT" in full.stderr.read()
    clients[0][0].stdin.close()
    clients[0][0].wait(timeout=4)
    time.sleep(0.2)
    new=connect()
    assert new[1] not in {s for _,s in clients}
    for child,_ in clients[1:]+[new]:
        child.stdin.close()
        child.wait(timeout=4)
    print("PASS 16 independent sessions, limit and reconnection while minimized")
    time.sleep(.3)
    attached,_=connect()
    # Simulate an abrupt loss of only our isolated desktop, not a user process.
    gui.terminate()
    gui.wait(timeout=5)
    assert attached.wait(timeout=5)==0
    assert b"SESSION_CLOSED" in attached.stderr.read()
    print("PASS desktop loss releases bridge and reports recovery")

def main(exe, profile):
    children = []
    env = dict(os.environ, LOCALAPPDATA=str(profile))
    info = subprocess.STARTUPINFO()
    info.dwFlags |= subprocess.STARTF_USESHOWWINDOW
    info.wShowWindow = 0

    def launch(*args):
        child = subprocess.Popen(
            [exe, *args], cwd=profile, env=env, startupinfo=info,
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        )
        children.append(child)
        return child

    def stop():
        for child in reversed(children):
            if child.poll() is None:
                child.terminate()

    timer = threading.Timer(60, stop)
    timer.start()
    try:
        gui = launch()
        root = profile / "fdshell"
        for _ in range(100):
            if (root / "mcp-session.bin").exists():
                break
            assert gui.poll() is None
            time.sleep(0.1)
        assert (root / "mcp-session.bin").exists()
        time.sleep(1)
        hwnd = activation(gui, launch)
        cache = root / "Cache/layout-v1.json"
        assert not cache.exists()
        assert ctypes.windll.user32.PostMessageW(hwnd, 0x10, 0, 0)
        assert gui.wait(timeout=8) == 0
        raw = cache.read_bytes()
        assert len(raw) <= 256
        assert set(json.loads(raw)) == {"size", "maximized", "navigation", "files"}
        print("PASS normal desktop exit persists only geometry", len(raw), "bytes")
        gui = launch()
        time.sleep(1.5)
        hwnd = activation(gui, launch)
        exercise(launch("--mcp"), launch("--mcp"), root)
        time.sleep(1.5)
        capacity(launch,gui,hwnd,root)
    finally:
        timer.cancel()
        stop()
        for child in children:
            child.wait(timeout=5)
            child.stdin.close()
            child.stdout.close()
            child.stderr.close()


if __name__ == "__main__":
    fixture = TemporaryDirectory()
    try:
        main(Path(sys.argv[1]).resolve(strict=True), Path(fixture.name))
    finally:
        # capacity() deliberately kills the isolated desktop. Windows can
        # keep its background helper mapped briefly after the parent exits.
        deadline = time.monotonic() + 5
        while True:
            try:
                fixture.cleanup()
                break
            except PermissionError:
                if time.monotonic() >= deadline:
                    raise
                time.sleep(0.05)
