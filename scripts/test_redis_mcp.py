"""Run the Redis MCP test with an extracted Redis and a Rust test executable."""
import argparse
import mmap
import os
from pathlib import Path
import secrets
import socket
import ssl
import subprocess
import tempfile
import time

from test_mqtt import certificates


TEST = "mcp::operation::redis_lab::redis_mcp_tls"
HOST = "127.0.0.1"


def executable(value):
    path = Path(value)
    if path.drive.startswith("\\\\") or path.suffix.lower() != ".exe":
        raise argparse.ArgumentTypeError("Expected a local Windows executable")
    try:
        path = path.resolve(strict=True)
    except (OSError, ValueError) as exc:
        raise argparse.ArgumentTypeError("Cannot resolve executable") from exc
    if path.drive.startswith("\\\\") or not path.is_file() or not path.stat().st_size:
        raise argparse.ArgumentTypeError("Expected a local Windows executable")
    return path


def exercise(server, tests, root):
    password = secrets.token_hex(24)
    certificates(root)
    context = ssl.create_default_context(cafile=str(root / "ca.pem"))
    env = dict(os.environ, LOCALAPPDATA=str(root), APPDATA=str(root),
               TEMP=str(root), TMP=str(root))
    with socket.socket() as reserved:
        reserved.bind((HOST, 0))
        port = reserved.getsockname()[1]
        (root / "redis.conf").write_text(
            f"bind {HOST}\nport 0\ntls-port {port}\n"
            "tls-cert-file server.pem\ntls-key-file key.pem\ntls-ca-cert-file ca.pem\n"
            'tls-auth-clients no\nsave ""\nappendonly no\ndaemonize no\n'
            f"requirepass {password}\n", encoding="ascii"
        )
    with subprocess.Popen(
        [server, "redis.conf"], cwd=root, env=env,
        creationflags=subprocess.CREATE_NO_WINDOW,
        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL
    ) as process:
        try:
            for _ in range(100):
                if process.poll() is not None:
                    raise RuntimeError("Redis did not start, check TLS support and port availability")
                try:
                    tcp = socket.create_connection((HOST, port), timeout=3)
                    break
                except ConnectionRefusedError:
                    time.sleep(.05)
            else:
                raise TimeoutError("Redis did not start")
            # A racing listener cannot present the per-run certificate.
            with tcp, context.wrap_socket(tcp, server_hostname=HOST) as conn:
                with conn.makefile("rb") as replies:
                    conn.sendall(f"AUTH {password}\r\n".encode())
                    if replies.readline(64) != b"+OK\r\n":
                        raise RuntimeError("Fixture authentication failed")
                    print("Redis control connection", conn.version(), port, flush=True)
                    env.update(FDSHELL_REDIS_TLS_CA=str(root / "ca.pem"),
                               FDSHELL_REDIS_TLS_PORT=str(port), FDSHELL_REDIS_TLS_PASS=password)
                    result = subprocess.run(
                        [tests, TEST, "--exact", "--ignored", "--nocapture"],
                        cwd=root, env=env, timeout=45,
                        creationflags=subprocess.CREATE_NO_WINDOW,
                        stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                    )
                    print(result.stdout.decode(errors="replace").replace(password, "[redacted]"))
                    result.check_returncode()
                    if b"1 passed" not in result.stdout:
                        raise RuntimeError("Redis test did not run")
                    conn.sendall(b"SELECT 4\r\nDBSIZE\r\n")
                    if replies.readline(64) != b"+OK\r\n" or replies.readline(64) != b":0\r\n":
                        raise RuntimeError("Fixture keys remain in DB 4")
                    conn.sendall(b"SHUTDOWN NOSAVE\r\n")
                    process.wait(timeout=5)
        finally:
            if process.poll() is None:
                process.terminate()
                process.wait(timeout=5)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("redis_server", type=executable)
    parser.add_argument("rust_tests", type=executable)
    args = parser.parse_args()
    if args.redis_server.name.lower() != "redis-server.exe":
        parser.error("Pass an extracted redis-server.exe")
    with args.rust_tests.open("rb") as source:
        with mmap.mmap(source.fileno(), 0, access=mmap.ACCESS_READ) as binary:
            if binary.find(TEST.encode()) == -1:
                parser.error("Pass a Rust test executable containing " + TEST)
    with tempfile.TemporaryDirectory(prefix="fdshell-redis-mcp-") as tmp:
        exercise(args.redis_server, args.rust_tests, Path(tmp))


if __name__ == "__main__":
    main()
