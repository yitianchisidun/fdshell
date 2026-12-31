"""Exercise the external MCP companion and a desktop endpoint with disposable services.

Supply an fdshell-app test binary, the fdshell-mcp executable, a PostgreSQL
bin directory and a Mosquitto executable. Never uses a configured connection.
"""

import argparse
from contextlib import closing, contextmanager
import os
from pathlib import Path
import socket
import subprocess
from tempfile import TemporaryDirectory
import time


def reserve():
    sock = socket.socket()
    sock.bind(("127.0.0.1", 0))
    return sock


@contextmanager
def services(root, postgres, mosquitto):
    cluster = root / "postgres"
    ctl = [postgres / "pg_ctl.exe", "-D", cluster]
    with closing(reserve()) as pg, closing(reserve()) as mq:
        pg_port, mq_port = pg.getsockname()[1], mq.getsockname()[1]
        config = root / "mosquitto.conf"
        config.write_text(
            f"listener {mq_port} 127.0.0.1\nallow_anonymous true\npersistence false\n",
            encoding="ascii",
        )
        subprocess.run([
            postgres / "initdb.exe", "-D", cluster, "-U", "fixture",
            "--encoding=UTF8", "--locale=C", "-A", "trust", "-N",
        ], check=True, stdout=subprocess.DEVNULL)
        pg.close()
        try:
            subprocess.run(ctl + [
                "-o", f"-h 127.0.0.1 -p {pg_port}",
                "-l", root / "pg.log", "-w", "start",
            ], check=True, stdout=subprocess.DEVNULL)
            mq.close()
            with subprocess.Popen(
                [mosquitto, "-c", config], cwd=root, stdout=subprocess.DEVNULL
            ) as broker:
                try:
                    deadline = time.monotonic() + 10
                    while broker.poll() is None and time.monotonic() < deadline:
                        try:
                            with socket.create_connection(("127.0.0.1", mq_port), timeout=0.2):
                                break
                        except OSError:
                            time.sleep(0.05)
                    else:
                        raise RuntimeError("Temporary Mosquitto listener failed to start")
                    yield str(pg_port), str(mq_port)
                finally:
                    broker.terminate()
        finally:
            if (cluster / "postmaster.pid").exists():
                subprocess.run(ctl + ["-m", "fast", "-w", "stop"], check=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("tests", "bridge", "postgres", "mosquitto"):
        parser.add_argument("--" + name, required=True, type=lambda s: Path(s).resolve(strict=True))
    args = parser.parse_args()
    with TemporaryDirectory() as temp:
        root = Path(temp)
        with services(root, args.postgres, args.mosquitto) as (pg, mq):
            env = dict(
                os.environ, LOCALAPPDATA=str(root), FDSHELL_PIPE_FIXTURE=str(root),
                FDSHELL_PIPE_PG=pg, FDSHELL_PIPE_MQTT=mq, FDSHELL_PIPE_BRIDGE=str(args.bridge),
            )
            result = subprocess.run([
                args.tests, "mcp::transport::lab::loopback_concurrent_stdio",
                "--ignored", "--exact", "--nocapture",
            ], env=env, cwd=root, timeout=55, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
            print(result.stdout.decode("utf-8", "replace"))
            if result.returncode or b"1 passed" not in result.stdout:
                raise SystemExit("External MCP test failed or test binary is missing this case.")


if __name__ == "__main__":
    main()
