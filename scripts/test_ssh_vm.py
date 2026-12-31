"""Test real OpenSSH in a disposable Alpine guest. --desktop waits for a local stop file."""
import argparse
from contextlib import contextmanager
from concurrent.futures import ThreadPoolExecutor
import os
from pathlib import Path
import re
import shutil
import socket
import subprocess
import tempfile
import time

from ssh_vm_desktop import compile_tests, desktop
from ssh_vm_guest import build_image


HOST = "127.0.0.1"
REPO = Path(__file__).resolve().parents[1]
OPENSSH = Path(os.environ["SystemRoot"]) / "System32/OpenSSH"


def pin(guest, root, port, package_count):
    # Pin the guest key obtained through QEMU serial, never by scanning the port.
    for _ in range(180):
        if guest.poll() is not None:
            raise RuntimeError("Guest failed before OpenSSH startup")
        serial = root / "serial.log"
        data = serial.read_bytes() if serial.exists() else b""
        if b"Server listening on 10.0.2.15 port 22" in data:
            break
        time.sleep(.5)
    else:
        raise TimeoutError("OpenSSH did not start")
    keys = re.findall(rb"^(ssh-ed25519 [a-zA-Z0-9+/=]+) audit\r*$", data, re.M)
    if len(keys) != 1 or data.count(b".apk: OK") != package_count:
        raise RuntimeError("Missing guest host key or signed package verification")
    (root / "known_hosts").write_bytes(f"[{HOST}]:{port} ".encode() + keys[0] + b"\n")
    options = ["StrictHostKeyChecking=yes", "UpdateHostKeys=no", "ForwardAgent=no",
               "ClearAllForwardings=yes", "UserKnownHostsFile=known_hosts",
               "GlobalKnownHostsFile=NUL", "IdentitiesOnly=yes", "IdentityAgent=none",
               "BatchMode=yes", "ConnectTimeout=5"]
    # The emulated NIC can still be negotiating when sshd writes its banner.
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        try:
            with socket.create_connection((HOST, port), timeout=3) as link:
                if link.recv(255).startswith(b"SSH-2.0-OpenSSH_"):
                    break
        except OSError:
            time.sleep(.5)
    else:
        raise TimeoutError("OpenSSH did not return the initial banner")
    result = subprocess.run(
        [OPENSSH / "ssh.exe", "-F", "NUL", *["-o" + opt for opt in options],
         "-i", "identity", "-T", "-p", str(port), f"fixture@{HOST}", "id -u && pwd"],
        cwd=root, check=True, stdout=subprocess.PIPE, timeout=20,
    )
    if result.stdout.splitlines() != [b"1044", b"/home/fixture"]:
        raise RuntimeError("Incorrect test identity")
    print(f"Verified {package_count} packages and pinned Ed25519 login as UID 1044", flush=True)


def exercise(root, tests, app, minutes, python_packages=None, editor_packages=None, engine=False):
    with socket.socket() as reservation:
        reservation.bind((HOST, 0))
        port = reservation.getsockname()[1]
    expires = int(time.time()) + minutes * 60
    (root / "expires").write_text(str(expires), encoding="ascii")
    (root / "port").write_text(str(port), encoding="ascii")
    lab = Path(os.environ["LOCALAPPDATA"]) / "fdshell-test-services/docker"
    package_count = build_image(lab, root, python_packages, editor_packages, engine)
    args = [lab / "qemu/qemu-system-x86_64.exe", "-name", "fdshell-ssh-test",
            "-machine", "pc,accel=tcg", "-cpu", "max", "-smp", "2", "-m", "2048" if engine else "1024",
            "-display", "none", "-monitor", "none", "-no-reboot", "-serial", "file:serial.log",
            "-kernel", lab / "linux", "-initrd", "ssh.initrd",
            "-append", "console=ttyS0 quiet panic=1 random.trust_cpu=on",
            "-netdev", f"user,id=net0,restrict=on,hostfwd=tcp:{HOST}:{port}-:22",
            "-device", "e1000,netdev=net0", "-device", "virtio-rng-pci"]
    # A reused fixture can still contain the previous boot's ready marker and host key.
    (root / "serial.log").unlink(missing_ok=True)
    with subprocess.Popen(args, cwd=root, creationflags=subprocess.CREATE_NO_WINDOW) as guest:
        try:
            try:
                pin(guest, root, port, package_count)
            except (RuntimeError,TimeoutError):
                if engine and (root / "serial.log").is_file():
                    print((root / "serial.log").read_bytes()[-1300:].decode(errors="replace"))
                raise
            data = str(root / "test")
            env = dict(os.environ, LOCALAPPDATA=data, APPDATA=data, TEMP=data, TMP=data)
            env.pop("FDSHELL_SSH_VM_EXPECT_PROC", None)
            env.pop("FDSHELL_SSH_VM_VIM", None)
            cases = ["docker::transport::ssh_engine_roundtrip",
                     "ui::ssh::reconnect::vm::ssh_vm_real",
                     "ui::ssh::reconnect::vm::editor::editor_navigation"]
            if editor_packages is not None:
                env["FDSHELL_SSH_VM_VIM"] = "1"
            if python_packages is not None:
                env["FDSHELL_SSH_VM_EXPECT_PROC"] = "1"
                # The large sample deliberately fills the process list. Run
                # it last so it cannot obscure the single verified sleeper.
                cases.extend(["ui::viewer::log::tests::ssh_vm_log_windows",
                              "mcp::providers::ssh::tests::ssh_mcp_isolated_exec_and_sample"])
            if engine:
                serial = (root / "serial.log").read_bytes()
                if b"Engine fixture 29.10.2" not in serial:
                    raise RuntimeError("Unexpected Engine version")
                print("Verified isolated Docker Engine 29.10.2", flush=True)
                cases = ["docker::transport::ssh_engine_roundtrip"]
            for case in cases:
                result = subprocess.run(
                    [tests, case, "--exact", "--ignored", "--nocapture"],
                    env=env, cwd=root, timeout=180,
                    stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                )
                print(result.stdout.decode(errors="replace"), flush=True)
                if result.returncode or b"1 passed" not in result.stdout:
                    raise RuntimeError(f"SSH integration test failed or was not executed: {case}")
            if app:
                app = app.result()
                print(f"Ready {HOST}:{port}, user fixture, leave password empty", flush=True)
                print(f"LOCALAPPDATA={root / 'desk'}\nProgram {app}", flush=True)
                print(f"Close the app then create {root / 'stop'} before "
                      f"{time.strftime('%H:%M:%S', time.localtime(expires))}", flush=True)
                while time.time() < expires and not (root / "stop").exists():
                    if guest.poll() is not None:
                        raise RuntimeError("Guest exited")
                    time.sleep(1)
        except subprocess.CalledProcessError as failure:
            if failure.stdout:
                print(failure.stdout.decode(errors="replace"))
            raise
        finally:
            if guest.poll() is None:
                guest.terminate()
                guest.wait(timeout=12)
    print("Guest stopped", flush=True)


@contextmanager
def guest_directory():
    directory = tempfile.TemporaryDirectory(prefix="fdshell-ssh-")
    try:
        yield Path(directory.name)
    finally:
        # Windows sometimes holds a handle to the test or protocol helper after exit.
        for attempt in range(30):
            try:
                directory.cleanup()
                break
            except PermissionError:
                if attempt == 29:
                    raise
                time.sleep(.1)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--desktop", action="store_true")
    parser.add_argument("--docker", action="store_true", help="Run only the SSH transport test against an isolated Docker Engine 29.10.2")
    extras = parser.add_mutually_exclusive_group()
    extras.add_argument("--python-packages", type=Path, metavar="DIR",
                        help="signed Alpine APKINDEX.tar.gz plus OpenSSH, Python 3 and their APK dependencies")
    extras.add_argument("--editor-packages", type=Path, metavar="DIR",
                        help="signed Alpine APKINDEX.tar.gz plus OpenSSH, Vim, less and their APK dependencies")
    parser.add_argument("--minutes", type=int, default=120)
    args = parser.parse_args()
    if not 5 <= args.minutes <= 240:
        parser.error("Choose 5 to 240 minutes")
    with guest_directory() as root:
        records, built = compile_tests(REPO)
        # Another local job may relink the shared Cargo output while the VM boots.
        tests = root / "ssh-tests.exe"
        shutil.copyfile(built, tests)
        (root / "test").mkdir()
        (root / "desk").mkdir()
        subprocess.run([OPENSSH / "ssh-keygen.exe", "-q", "-t", "ed25519",
                        "-N", "", "-C", "fixture", "-f", "identity"], check=True, cwd=root)
        with ThreadPoolExecutor(max_workers=1) as worker:
            app = worker.submit(desktop, REPO, root, records) if args.desktop else None
            exercise(root, tests, app, args.minutes, args.python_packages, args.editor_packages, args.docker)


if __name__ == "__main__":
    main()
