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


def send(process, method, args, request_id=None, *, wait=True, uncorrelated=False):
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
    assert result["jsonrpc"] == "2.0" and result["id"] == (None if uncorrelated else request_id)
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
EXPECTED = {"fdshell_status", "fdshell_connections", "fdshell_request_access"} | {
    f"fdshell_{family}_{op}" for family, ops in FAMILIES.items() for op in ops.split()
}
MUTATING = set("""
ssh_exec ssh_stop sftp_write sftp_manage sql_update sql_manage sql_insert sql_add_column
redis_set redis_hset redis_expire mqtt_shared mqtt_publish mqtt_retain mqtt_clear_retained
kafka_publish kafka_create rocketmq_publish rabbitmq_ack rabbitmq_declare rabbitmq_bind
rabbitmq_requeue rabbitmq_exchange rabbitmq_publish docker_control docker_deploy
docker_rename docker_create
""".split())


def check_capabilities(tools):
    """Guard against keeping a tool name while losing its advertised functionality."""
    schemas = {t["name"].removeprefix("fdshell_"): t["inputSchema"] for t in tools}
    assert set(schemas["request_access"]["required"]) == {"connectionId", "tool"}
    assert set(schemas["connections"]["properties"]) >= {"connectionId", "offset"}
    actions = {
        "sql_manage": (
            "createTable copyTable renameTable renameColumn addUnique addPrimary "
            "setNotNull dropNotNull setDefault dropDefault addCheck dropCheck "
            "createIndex createUniqueIndex dropIndex dropColumn truncate dropTable "
            "createSchema renameSchema"
        ),
        "sql_catalog": "tables fields objects ddl waits",
        "sftp_manage": "mkdir rename chmod remove",
        "docker_list": "apps containers images volumes networks",
        "docker_control": "start stop restart pause unpause",
        "docker_create": "network volume",
        "docker_inspect": "inspect stats top changes",
        "docker_engine": "info disk events",
        "docker_resource": "network volume history",
        "docker_hub": "search tags",
    }
    for op, expected in actions.items():
        fields = schemas[op]["properties"]["command"]["properties"]
        key = "resource" if op == "docker_list" else "action"
        assert set(expected.split()) <= set(fields[key]["enum"]), op
    options = {
        "sql_manage": "value operator defaultFunction",
        "ssh_processes": "pid filterText",
        "sftp_list": "filterText",
        "sftp_log": "endBefore",
        "redis_scan": "filterText expiry maxTtl",
        "docker_list": "offset filterText",
        "kafka_read": "filterText metadataOnly withProgress",
        "rocketmq_read": "filterText metadataOnly withProgress",
        "mqtt_subscribe": "metadataOnly",
        "mqtt_shared": "metadataOnly",
    }
    for op in ("kafka_list", "kafka_brokers", "kafka_groups", "kafka_detail", "kafka_lag",
               "rocketmq_list", "rocketmq_detail", "rabbitmq_list", "rabbitmq_bindings",
               "rabbitmq_exchanges"):
        options[op] = "offset filterText"
    for op, keys in options.items():
        command = schemas[op]["properties"]["command"]
        assert set(keys.split()) <= command["properties"].keys() - set(command["required"]), op
    print("PASS action and parameter coverage for", len(actions.keys() | options.keys()), "tools")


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
        if name=="fdshell_request_access":
            args["tool"]="fdshell_sql_query"
        command = schema["properties"].get("command")
        if command and command["type"] == "object":
            args["command"] = {
                field: command["properties"][field].get("enum", [samples.get(field, "test")])[0]
                for field in command["required"]
            }
            if name == "fdshell_sql_manage":
                args["command"].update(action="renameColumn",newName="other",columns="",confirmTarget="")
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
    check_capabilities(tools)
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
    for client, metadata in [(first, {}), (second, modern)]:
        # The bridge must reject overlong input before dispatch and keep serving.
        for size in (22_000, 80_000):
            err = send(client, "tools/call", {
                **metadata, "name": "fdshell_status", "arguments": {"padding": "x" * size},
            }, 804, uncorrelated=size > 65536)
            assert err["error"]["message"].startswith("INVALID_FRAME"), err
            ping = send(client, "ping", metadata, 805)["result"]
            if client == first:
                assert ping == {}
            else:
                assert ping["resultType"] == "complete"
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
    def connect(name="codex", label="Codex"):
        child=launch("--mcp")
        init=dict(params, clientInfo=dict(name=name,version="1"))
        send(child,"initialize",init,1)
        send(child,"notifications/initialized",{})
        data=invoke(child,{},"fdshell_status",{},2)
        identity=data["structuredContent"]
        assert identity["application"] == label
        return child,identity["session"]
    ctypes.windll.user32.ShowWindow(hwnd,6)
    variants = [
        ("codex", "Codex"), ("codex_cli_rs", "Codex"),
        ("WorkBuddy", "WorkBuddy"), ("workbuddy-desktop", "WorkBuddy"),
        ("claude-code", "Claude"), ("Claude Desktop", "Claude"),
        ("CodeBuddy CLI", "CodeBuddy"), ("vscode", "VS Code"),
    ]
    clients=[connect(*variant) for variant in variants * 2]
    assert len({session for child,session in clients})==16
    burst(clients, root)
    full=launch("--mcp")
    send(full, "initialize", params, 1)
    send(full, "notifications/initialized", {})
    limit=invoke(full, {}, "fdshell_connections", {}, 2)
    assert limit["isError"] and limit["structuredContent"]["code"]=="SESSION_LIMIT"
    clients[0][0].stdin.close()
    clients[0][0].wait(timeout=4)
    time.sleep(0.2)
    resumed=invoke(full, {}, "fdshell_connections", {}, 3)
    assert not resumed["isError"]
    new=full,invoke(full, {}, "fdshell_status", {}, 4)["structuredContent"]["session"]
    assert new[1] not in {s for _,s in clients}
    for child,_ in clients[1:]+[new]:
        child.stdin.close()
        child.wait(timeout=4)
    print("PASS 16 independent sessions, limit and reconnection while minimized")
    time.sleep(.3)
    attached,previous=connect()
    # Simulate an abrupt loss of only our isolated desktop, not a user process.
    gui.terminate()
    gui.wait(timeout=5)
    time.sleep(.2)
    missing=invoke(attached, {}, "fdshell_connections", {}, 100)
    assert missing["isError"] and missing["structuredContent"]["code"]=="DESKTOP_UNAVAILABLE",missing
    stale=invoke(attached, {}, "fdshell_ssh_exec", {"connectionId":"expired","command":"pwd"}, 101)
    assert stale["isError"] and stale["structuredContent"]["code"]=="SESSION_CLOSED"
    cold=launch("--mcp")
    assert "instructions" in send(cold,"initialize",params,1)["result"]
    send(cold,"notifications/initialized",{})
    assert invoke(cold, {}, "fdshell_status", {}, 2)["isError"]
    standby=send(cold,"tools/list",{},3)["result"]["tools"]
    assert {t["name"] for t in standby} == EXPECTED
    check_capabilities(standby)
    for i, method in enumerate(("tools/list", "resources/list", "resources/templates/list"), 110):
        assert send(cold, method, {"cursor": "bogus"}, i)["error"]["code"] == -32602
    assert send(cold, "resources/list", {"_meta": False}, 114)["error"]["code"] == -32602
    # A stateless protocol client also needs a complete tool error while
    # the desktop is offline. No cached initialization or process restart.
    modern = {"_meta": {
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientInfo": {"name": "codex", "version": "1"},
        "io.modelcontextprotocol/clientCapabilities": {},
    }}
    offline = launch("--mcp")
    discovery = send(offline, "server/discover", modern, 10)["result"]
    assert discovery["cacheScope"] == "private" and discovery["ttlMs"] == 0
    for i, method in enumerate(("tools/list", "resources/list", "resources/templates/list"), 120):
        assert send(offline, method, dict(modern, cursor="bogus"), i)["error"]["code"] == -32602
    for field, code in (("clientInfo", -32602), ("clientCapabilities", -32602), ("protocolVersion", -32022)):
        broken = {"_meta": {**modern["_meta"], "io.modelcontextprotocol/" + field: False}}
        assert send(offline, "server/discover", broken, 125)["error"]["code"] == code
    assert send(offline, "tools/list", modern, 17)["result"]["tools"] == standby
    failure = invoke(offline, modern, "fdshell_connections", {}, 11)
    assert failure["resultType"] == "complete" and failure["isError"]
    assert failure["structuredContent"]["code"] == "DESKTOP_UNAVAILABLE"
    assert failure["_meta"]["io.modelcontextprotocol/serverInfo"]["name"] == "fdshell"
    assert "cacheScope" not in send(offline, "ping", modern, 12)["result"]
    replacement=launch()
    time.sleep(1.8)
    assert replacement.poll() is None
    assert send(cold, "tools/list", {}, 4)["result"]["tools"] == standby
    print("PASS complete startup catalog before desktop availability and after recovery")
    for client, metadata in [(attached, {}), (cold, {}), (offline, modern)]:
        recovered=invoke(client, metadata, "fdshell_connections", {}, 102)
        assert recovered["structuredContent"]["connections"]==[]
        current=invoke(client, metadata, "fdshell_status", {}, 103)["structuredContent"]
        assert current["session"] and current["session"]!=previous and current["application"]=="Codex"
        client.stdin.close()
        assert client.wait(timeout=5)==0
    print("PASS cold start, desktop crash, explicit rediscovery, fresh sessions, no replay")


def main(exe, profile, bridge=None):
    children = []
    # Keep the automatic update check local, even on hosts with NO_PROXY set.
    env = dict(os.environ, LOCALAPPDATA=str(profile), NO_PROXY="",
               HTTP_PROXY="http://127.0.0.1:9", HTTPS_PROXY="http://127.0.0.1:9")
    info = subprocess.STARTUPINFO()
    info.dwFlags |= subprocess.STARTF_USESHOWWINDOW
    info.wShowWindow = 0

    env.pop("FDSHELL_PAIRED_CONFIG", None)

    def launch(*args, invalid_pair=False):
        child_env = dict(env, FDSHELL_PAIRED_CONFIG="CANARY!invalid") if invalid_pair else env
        child = subprocess.Popen(
            [bridge if bridge and args == ("--mcp",) else exe, *args], cwd=profile, env=child_env, startupinfo=info,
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
        rejected = launch("--mcp", invalid_pair=True)
        start = dict(protocolVersion="2025-11-25", clientInfo=dict(name="codex", version="1"), capabilities={})
        assert "PAIRING_FAILED" in send(rejected, "initialize", start, 1)["result"]["instructions"]
        send(rejected, "notifications/initialized", {})
        denial = invoke(rejected, {}, "fdshell_connections", {}, 2)
        assert denial["isError"] and "PAIRING_FAILED" in denial["content"][0]["text"]
        rejected.stdin.close()
        rejected.wait(timeout=5)
        print("PASS invalid configuration never becomes an ordinary session")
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
        bridge = Path(sys.argv[2]).resolve(strict=True) if len(sys.argv) > 2 else None
        main(Path(sys.argv[1]).resolve(strict=True), Path(fixture.name), bridge)
    finally:
        # capacity() deliberately kills the isolated desktop. Windows can
        # keep its background helper mapped briefly after the parent exits.
        # Allow for the update helper's 12-second request deadline and exit.
        deadline = time.monotonic() + 15
        while True:
            try:
                fixture.cleanup()
                break
            except PermissionError:
                if time.monotonic() >= deadline:
                    raise
                time.sleep(0.05)
