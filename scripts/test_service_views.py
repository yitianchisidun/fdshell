"""Isolated egui redis and mqtt tests. Pass the extracted service and Rust test executables."""
import argparse
import mmap
import os
from pathlib import Path
import secrets
import socket
import subprocess
import tempfile
import time

from test_redis_mcp import executable

PREFIX = "ui::broker::queues::lab::visual::"


def exercise(server, tests, shots, root):
    driver = {"mosquitto.exe": "mqtt", "redis-server.exe": "redis"}[server.name.lower()]
    name = PREFIX + driver + "_service_views"
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    password = secrets.token_hex(24)
    env = dict(os.environ, TEMP=str(root), TMP=str(root), APPDATA=str(root), LOCALAPPDATA=str(root),
               FDSHELL_SERVICE_SHOTS=str(shots), FDSHELL_SERVICE_FIXTURE="lab-" + secrets.token_hex(8))
    if driver == "redis":
        config = (f"bind 127.0.0.1\nport {port}\nrequirepass {password}\n"
                  'save ""\nappendonly no\ndaemonize no\n')
        env.update(LOOP_PORT=str(port), LOOP_PASS=password)
        args = [server, "test.conf"]
    else:
        config = f"listener {port} 127.0.0.1\nallow_anonymous true\npersistence false\n"
        env.update(FDSHELL_MQTT_PORTS=str(port))
        args = [server, "-c", "test.conf"]
    (root / "test.conf").write_text(config, encoding="ascii")
    with subprocess.Popen(args, cwd=root, env=env, creationflags=subprocess.CREATE_NO_WINDOW,
                          stderr=subprocess.DEVNULL, stdout=subprocess.DEVNULL) as process:
        try:
            for _ in range(100):
                if process.poll() is not None:
                    raise RuntimeError("Test service failed during startup")
                try:
                    with socket.create_connection(("127.0.0.1", port), timeout=1):
                        break
                except ConnectionRefusedError:
                    time.sleep(.05)
            else:
                raise TimeoutError("Startup timed out")
            time.sleep(.2)
            if process.poll() is not None:
                raise RuntimeError("Service exited, check port availability")
            result = subprocess.run(
                [tests, name, "--exact", "--ignored", "--nocapture"], cwd=root,
                env=env, timeout=90, creationflags=subprocess.CREATE_NO_WINDOW,
                stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
            )
            print(result.stdout.decode(errors="replace").replace(password, "[redacted]"))
            result.check_returncode()
            if b"1 passed" not in result.stdout:
                raise RuntimeError("Expected a single test")
        finally:
            if process.poll() is None:
                process.terminate()
                process.wait(timeout=5)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("service", type=executable)
    parser.add_argument("tests", type=executable)
    parser.add_argument("shots", type=Path)
    args = parser.parse_args()
    if args.service.name.lower() not in ("mosquitto.exe", "redis-server.exe"):
        parser.error("Pass mosquitto.exe or redis-server.exe")
    with args.tests.open("rb") as stream, mmap.mmap(stream.fileno(), 0, access=mmap.ACCESS_READ) as binary:
        if binary.find(PREFIX.encode()) < 0:
            parser.error("Not a service-view test executable")
    root = args.shots.resolve()
    root.mkdir(parents=True, exist_ok=False)
    with tempfile.TemporaryDirectory(prefix="fdshell-service-views-") as tmp:
        exercise(args.service, args.tests, root, Path(tmp))


if __name__ == "__main__":
    main()
