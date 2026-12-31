"""Run Docker MCP tests on an isolated mutual TLS stub. Requires Python cryptography."""

import argparse
import json
import os
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import ssl
import subprocess
import tempfile
import threading
from urllib.parse import urlsplit

from ssh_vm_desktop import compile_tests
from test_mqtt import certificates


REPO = Path(__file__).resolve().parents[1]
CID = "c" * 64
TEST = "mcp::providers::data::docker_ops::tests::"
RENAME = f"/containers/{CID}/rename"
WRITES = ["/networks/create", "/volumes/create", RENAME]


class Engine(ThreadingHTTPServer):
    """Synthetic data only. Bind an ephemeral loopback socket and require client auth."""

    def __init__(self, context):
        self.container = "sample"
        self.networks = [dict(Name="bridge", Driver="bridge", ID=CID)]
        self.volumes = [dict(Name="empty", Driver="local", Mountpoint="PRIVATE")]
        self.reads = []
        self.writes = []
        super().__init__(("127.0.0.1", 0), Handler)
        self.socket = context.wrap_socket(self.socket, server_side=True)


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def reply(self, data):
        body = json.dumps(data).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        url = urlsplit(self.path)
        path = url.path.removeprefix("/v1.51")
        self.server.reads.append(path)
        if path == "/containers/json" and url.query == "all=1":
            return self.reply([dict(
                Id=CID, Names=["/" + self.server.container], Image="lab/probe:latest",
                State="running", Labels={"PRIVATE": "PRIVATE", "com.docker.compose.project": "workbench",
                                         "com.docker.compose.service": "worker"},
            )])
        if path == "/images/json":
            # Interleave matches so a cursor into the unfiltered list will fail.
            return self.reply([
                dict(Id=f"sha256:{i:064x}", Size=2048, Created=1,
                     RepoTags=[f"repo/{i // 2:03}-{'match' if i % 2 else 'other'}-image:latest"])
                for i in range(120)
            ])
        routes = {
            "/version": dict(ApiVersion="1.51", MinAPIVersion="1.41", Version="mock"),
            "/volumes": dict(Volumes=self.server.volumes),
            "/networks": self.server.networks,
            "/info": dict(ServerVersion="mock", RegistryConfig="PRIVATE"),
            "/system/df": dict(LayersSize=200, Volumes=[]),
            "/events": dict(Time=123, Type="container", Action="exec_create: PRIVATE", Actor=dict(ID=CID)),
            f"/images/sha256:{CID}/history": [dict(Id="layer", CreatedBy="PRIVATE", Size=20)],
            "/volumes/empty": dict(Name="empty", Driver="local", Mountpoint="PRIVATE"),
            f"/networks/{CID}": dict(Name="bridge", Id=CID, Driver="bridge", Options=dict(path="PRIVATE")),
            f"/containers/{CID}/changes": [dict(Path="PRIVATE", Kind=2)],
            f"/containers/{CID}/top": dict(Titles=["PID", "CMD"], Processes=[["123", "PRIVATE"]]),
        }
        if path in routes:
            return self.reply(routes[path])
        self.send_error(404)

    def do_POST(self):
        url = urlsplit(self.path)
        path = url.path.removeprefix("/v1.51")
        data = json.loads(self.rfile.read(int(self.headers.get("Content-Length", "0"))) or b"{}")
        self.server.writes.append(path)
        if path == "/networks/create" and data == dict(Name="lab", Driver="bridge"):
            self.server.networks.append(dict(Name="lab", Driver="bridge", ID="a" * 64))
        elif path == "/volumes/create" and data == dict(Name="lab", Driver="local"):
            self.server.volumes.append(data)
        elif path == RENAME and url.query == "name=lab":
            self.server.container = "lab"
        else:
            return self.send_error(403)
        self.reply({})


def exercise(exe, test, context, root):
    with Engine(context) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        env = dict(os.environ, FDSHELL_STUB_PORT=str(server.server_port),
                   FDSHELL_STUB_PEM=str(root / "engine.pem"), LOCALAPPDATA=str(root))
        try:
            result = subprocess.run(
                [exe, TEST + test, "--exact", "--ignored", "--test-threads=1"],
                env=env, capture_output=True, timeout=120,
            )
        finally:
            server.shutdown()
            thread.join(timeout=5)
        if result.returncode or b"1 passed" not in result.stdout:
            raise SystemExit(f"{test} failed or missing. Rebuild the fdshell-app test binary.")
        if server.writes != WRITES:
            raise SystemExit(f"{test} sent unexpected write requests.")
        pages = server.reads.count("/images/json")
        if test == "docker_mtls_rpc" and pages < 2:
            raise SystemExit("Filtered images did not span multiple pages.")
        print(f"{test} passed with {len(server.reads)} GETs, {pages} image pages and 3 verified POSTs.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--tests", type=Path, help="Use an existing fdshell-app test executable.")
    tests = parser.parse_args().tests
    if tests is None:
        _, tests = compile_tests(REPO)
    if not tests.is_file():
        parser.error("The test executable was not found.")
    with tempfile.TemporaryDirectory(prefix="fdshell-docker-") as tmp:
        root = Path(tmp)
        certificates(root)
        ca = root / "ca.pem"
        (root / "engine.pem").write_bytes((root / "identity.pem").read_bytes() + ca.read_bytes())
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.verify_mode = ssl.CERT_REQUIRED
        context.load_verify_locations(cafile=ca)
        context.load_cert_chain(root / "server.pem", root / "key.pem")
        for test in ("docker_mtls_stub", "docker_mtls_rpc"):
            exercise(tests.resolve(), test, context, root)


if __name__ == "__main__":
    try:
        main()
    except (OSError, subprocess.SubprocessError) as error:
        raise SystemExit(f"Docker fixture failed ({type(error).__name__}).") from None
