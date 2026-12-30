"""Test in-app host review with Windows OpenSSH and disposable loopback keys.

Pass the app's libtest executable and a normal fdshell-app.exe for askpass.
Requires the same Paramiko environment as test_ssh_loopback.py.
"""

import argparse
import base64
import hashlib
import os
import secrets
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import threading

import paramiko


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("tests", type=Path)
    parser.add_argument("app", type=Path)
    args = parser.parse_args()
    for algorithm in ("ed25519", "ecdsa", "rsa"):
        with tempfile.TemporaryDirectory(prefix="fdshell-review-") as root, socket.socket() as listener:
            print(f"Checking {algorithm} host key rotation on one fixed endpoint", flush=True)
            run(Path(root), listener, args.tests.resolve(strict=True), args.app.resolve(strict=True), algorithm)


def run(root, listener, tests, app, algorithm):
    keygen = Path(os.environ["SystemRoot"]) / "System32" / "OpenSSH" / "ssh-keygen.exe"
    subprocess.run(
        [keygen, "-q", "-t", "ed25519", "-N", "", "-f", "identity"], cwd=root, check=True
    )
    client = paramiko.Ed25519Key.from_private_key_file(str(root / "identity"))

    def host_key(name):
        if algorithm == "rsa":
            return paramiko.RSAKey.generate(2048)
        if algorithm == "ecdsa":
            return paramiko.ECDSAKey.generate()
        subprocess.run(
            [keygen, "-q", "-t", "ed25519", "-N", "", "-f", name], cwd=root, check=True
        )
        return paramiko.Ed25519Key.from_private_key_file(str(root / name))

    stable, changed = host_key("host-a"), host_key("host-b")
    digest = hashlib.sha256(stable.asbytes()).digest()
    key = "SHA256:" + base64.b64encode(digest).decode("ascii").rstrip("=")
    listener.bind(("127.0.0.1", 0))
    listener.listen(4)
    listener.settimeout(25)
    password = secrets.token_urlsafe(20)
    offered_at = []
    accepted = set()
    stages = []

    class Fixture(paramiko.ServerInterface):
        def get_allowed_auths(self, username):
            return "password" if len(stages) >= 17 else "publickey"

        def check_auth_password(self, username, supplied):
            offered_at.append(len(stages))
            if username == "fixture" and supplied == password:
                accepted.add(len(stages))
                return paramiko.AUTH_SUCCESSFUL
            return paramiko.AUTH_FAILED

        def check_auth_publickey(self, username, offered):
            if username == "fixture" and offered == client:
                accepted.add(len(stages))
                return paramiko.AUTH_SUCCESSFUL
            return paramiko.AUTH_FAILED

        def check_channel_request(self, kind, chanid):
            if kind == "session":
                return paramiko.OPEN_SUCCEEDED
            return paramiko.OPEN_FAILED_ADMINISTRATIVELY_PROHIBITED

        def check_channel_pty_request(self, *args):
            return True

        def check_channel_shell_request(self, channel):
            return True  # No actual shell or command is executed.

    def serve():
        # Each first-use attempt starts with a strict refusal and a probe.
        # Rotate before confirmation, then again after the successful reconnect.
        # A new draft cancels once, then verifies and tests without saving.
        for n in range(1, 23):
            try:
                conn, _ = listener.accept()
            except OSError:
                return
            stages.append(n)
            with conn, paramiko.Transport(conn) as ssh:
                ssh.add_server_key(changed if n >= 17 or n in (3, 4, 9, 10, 12, 13, 14) else stable)
                try:
                    ssh.start_server(server=Fixture())
                    channel = ssh.accept(5)
                    if channel is not None:
                        ssh.join(3)
                except (EOFError, OSError, paramiko.SSHException):
                    if n in (7, 8, 14, 16, 22) and n not in accepted:
                        raise

    threading.Thread(target=serve, daemon=True).start()
    subprocess.run(
        [tests, "terminal::trust::lab::host_review_loopback", "--ignored", "--exact", "--nocapture"],
        env=dict(
            os.environ,
            FDSHELL_LOOP_DIR=str(root),
            FDSHELL_LOOP_PORT=str(listener.getsockname()[1]),
            FDSHELL_FIXTURE_SECRET=password,
            FDSHELL_TRUST_APP=str(app),
            FDSHELL_TRUST_KEY=key,
            FDSHELL_CHANGED_KEY="SHA256:" + base64.b64encode(hashlib.sha256(changed.asbytes()).digest()).decode("ascii").rstrip("="),
        ),
        stdout=sys.stdout,
        stderr=sys.stderr,
        timeout=85,
        check=True,
    )
    if offered_at != [22]:
        raise RuntimeError(f"Unexpected password submissions at stages {offered_at}")
    if accepted != {7, 8, 14, 16, 22} or len(stages) != 22:
        raise RuntimeError(f"Unexpected auth attempts {accepted} across {len(stages)} handshakes")
    print("Verified 22 SSH handshakes, authentication only after approval and on pinned reconnect")


if __name__ == "__main__":
    main()
