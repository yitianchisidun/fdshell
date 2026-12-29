"""Opt-in SSH smoke test. Requires paramiko and Windows OpenSSH. No shell is run."""

import io
import hashlib
import json
import sys
import os
import queue
from pathlib import Path
import socket
import subprocess
import tempfile
import threading
import time


def main():
    import paramiko

    host = paramiko.RSAKey.generate(2048)
    ready = threading.Event()
    completed = threading.Event()
    disconnected = threading.Event()
    resized = threading.Event()
    copy_data = os.environ.get("FDSHELL_TEST_COPY_DATA") == "1"
    check_file = os.environ.get("FDSHELL_TEST_CHECK_FILE")
    digest_requests = 0
    copied = 0
    shift = os.environ.get('FDSHELL_TEST_SHIFT') == '1'
    measure = os.environ.get("FDSHELL_TEST_LATENCY") == "1"
    cycles = int(os.environ.get("FDSHELL_TEST_PTY_CYCLES", "1"))
    if not 1 <= cycles <= 64:
        raise ValueError("Choose 1 to 64 interactive shell cycles")
    eof_first = os.environ.get("FDSHELL_TEST_EOF_FIRST") == "1"
    document = os.environ.get("FDSHELL_TEST_DOCUMENT") == "1"
    document_mib = int(os.environ.get("FDSHELL_TEST_DOCUMENT_MIB", "17"))
    if document and document_mib not in (17, 32, 64):
        raise ValueError("Choose a 17, 32 or 64 MiB loopback sample")
    no_delay = os.environ.get("FDSHELL_TEST_NODELAY") == "1"
    slow_save = os.environ.get("FDSHELL_TEST_SLOW_SAVE") == "1"
    delayed = threading.Event()

    class Fixture(paramiko.ServerInterface):
        def get_allowed_auths(self, username):
            return "publickey"

        def check_auth_publickey(self, username, key):
            if username == "fixture" and key == client:
                return paramiko.AUTH_SUCCESSFUL
            return paramiko.AUTH_FAILED

        def check_channel_request(self, kind, chanid):
            if kind == "session":
                return paramiko.OPEN_SUCCEEDED
            return paramiko.OPEN_FAILED_ADMINISTRATIVELY_PROHIBITED

        def check_channel_window_change_request(self, channel, width, height, *args):
            if (width, height) == (105, 40):
                resized.set()
            return True

        def check_channel_pty_request(self, channel, term, width, height, *args):
            # A resize during login can reach OpenSSH before it requests
            # its PTY. In that case there is no subsequent window-change.
            if (width, height) == (105, 40):
                print("PTY initial request already 105x40", flush=True)
            return self.check_channel_window_change_request(channel, width, height)

        def check_channel_exec_request(self, channel, command):
            return command == b"sh -s"

        def check_channel_shell_request(self, channel):
            ready.set()
            return True

    # More than one full send queue and a partial final packet.
    upload_sample = bytes(range(256)) * 12289
    uploaded = {}
    simultaneous = threading.Barrier(2, timeout=8)
    remote_dirs = set()

    class Sink(paramiko.SFTPHandle):
        def __init__(self, path):
            super().__init__(os.O_WRONLY)
            self.path = path
            uploaded[path] = bytearray()

        def write(self, offset, data):
            buf = uploaded[self.path]
            if (
                offset != len(buf)
                or len(data) > 32768
                or len(buf) + len(data) > len(upload_sample)
            ):
                return paramiko.SFTP_FAILURE
            buf.extend(data)
            return paramiko.SFTP_OK

    modes = {"/srv/README.md": 0o100644}
    operations = []
    binary = "/srv/data.bin"
    payload = bytes(range(256)) * 2051 + b"end"
    sparse = "/srv/large.log"
    reads = []

    def attributes(path):
        a = paramiko.SFTPAttributes()
        a.st_mode = 0o100644 if path in (sparse, binary) else modes[path]
        a.st_size = 3054 if path == "/srv/README.md" else 0
        if path == binary:
            a.st_size = len(payload)
        if path == sparse:
            a.st_size = (1 << 40) + 3
        a.st_uid = a.st_gid = 1000
        a.st_atime = a.st_mtime = 123456
        return a

    class Access(paramiko.SFTPHandle):
        def __init__(self, path):
            super().__init__(os.O_RDONLY)
            self.path = path

        def read(self, offset, length):
            if self.path == binary:
                return payload[offset : offset + min(length, 16381)]
            if self.path == sparse:
                reads.append((offset, length))
                if offset == 1 << 40:
                    return b"end"
                return (
                    ("a" * 16383 + "🌏").encode()
                    if offset == 0
                    else "🌏".encode()[1:] + b"b" * (length - 3)
                )
            data = b"# fdshell\n".ljust(3054, b"X")
            return data[offset : offset + min(339, length)]

        def stat(self):
            return attributes(self.path)

        def chattr(self, attr):
            if (
                attr.st_mode is None
                or attr.st_mode > 0o777
                or attr.st_size is not None
                or attr.st_uid is not None
            ):
                return paramiko.SFTP_PERMISSION_DENIED
            modes[self.path] = (modes[self.path] & 0o170000) | attr.st_mode
            operations.append("chmod")
            return paramiko.SFTP_OK

    documents = {"/edits/edit.txt": bytearray(b"before")}
    doc_modes = {"/edits/edit.txt": 0o100644}
    prefix = b"a" * 16383 + "🌏".encode()
    suffix = b"end of file\r\n" * 490000
    documents["/edits/paged.txt"] = bytearray(prefix + b"b" * 16381 + suffix)
    doc_modes["/edits/paged.txt"] = 0o100644
    if document:
        print(f"SFTP fixture {document_mib} MiB", flush=True)
        wide = b"first-target\r\n" + b"abcd1234567890\r\n" * (document_mib * 65536) + "last-target🌏".encode()
        documents["/edits/whole.log"] = bytearray(wide)
        doc_modes["/edits/whole.log"] = 0o100644
    for name in ("upload.txt","tree/sub/item.txt","tree/zero.txt"):
        documents["/edits/"+name] = bytearray(b"" if name=="tree/zero.txt" else b"original")
        doc_modes["/edits/"+name] = 0o100644
    tree_dirs = {"/edits/tree", "/edits/tree/sub","/edits/tree/empty"}
    replacements = []

    disk_requests = []

    class FileServer(paramiko.SFTPServer):
        # Delay replies rather than blocking the request reader. Requests sent
        # together share a wait. Never record packet contents or target names.
        pending = None

        def _deliver(self):
            while True:
                item = self.pending.get()
                if item is None:
                    return
                deadline, kind, packet = item
                time.sleep(max(0, deadline - time.perf_counter()))
                try:
                    super()._send_packet(kind, packet)
                except (EOFError, OSError):
                    return

        def _send_packet(self, kind, packet):
            if self.pending is None:
                super()._send_packet(kind, packet)
            else:
                self.pending.put((time.perf_counter() + 0.020, kind, packet))

        def finish_subsystem(self):
            if self.pending is not None:
                self.pending.put(None)
            super().finish_subsystem()

        def _send_server_version(self):
            kind, data = self._read_packet()
            if kind != 1 or data[:4] != b"\0\0\0\3":
                raise RuntimeError("SFTP version")
            msg = paramiko.Message()
            msg.add_int(3)
            msg.add_string("posix-rename@openssh.com")
            msg.add_string("1")
            msg.add_string("statvfs@openssh.com")
            msg.add_string("2")
            if check_file:
                msg.add_string("check-file")
                msg.add_string("sha256")
            if copy_data:
                msg.add_string("copy-data")
                msg.add_string("1")
            self._send_packet(2, msg)
            return 3

        def _process(self, t, request_number, msg):
            nonlocal copied, digest_requests
            if check_file and t == 200 and msg.get_remainder().startswith(b"\0\0\0\x0acheck-file"):
                msg.get_string()
                handle = self.file_table[msg.get_binary()]
                alg = msg.get_binary()
                offset, size, block = msg.get_int64(), msg.get_int64(), msg.get_int()
                digest_requests += 1
                if check_file == "unsupported":
                    self._send_status(request_number, paramiko.SFTP_OP_UNSUPPORTED)
                    return
                if (alg != b"sha256" or offset or msg.get_remainder() or block not in (0, 1024**2)
                        or not 0 < size <= len(documents[handle.path])):
                    self._send_status(request_number, paramiko.SFTP_FAILURE)
                    return
                result = paramiko.Message()
                result.add_int(request_number)
                result.add_string("check-file")
                result.add_string(alg)
                data = memoryview(documents[handle.path])[:size]
                for at in range(0, size, block or size):
                    result.add_bytes(hashlib.sha256(data[at:at + (block or size)]).digest())
                self._send_packet(201, result)
                return
            if copy_data and t == 200 and msg.get_remainder().startswith(b"\0\0\0\x09copy-data"):
                msg.get_string()
                src = self.file_table[msg.get_binary()]
                start, size = msg.get_int64(), msg.get_int64()
                dst = self.file_table[msg.get_binary()]
                offset = msg.get_int64()
                if (msg.get_remainder() or src.path not in ("/edits/whole.log", "/edits/paged.txt")
                        or not 0 < size <= 1024**2 or start + size > len(documents[src.path])):
                    self._send_status(request_number, paramiko.SFTP_FAILURE)
                    return
                status = dst.write(offset, documents[src.path][start:start + size])
                if status == paramiko.SFTP_OK and src.path == "/edits/whole.log":
                    copied += size
                self._send_status(request_number, status)
                return
            if measure and self.pending is None and (
                (t == 7 and msg.get_remainder().endswith(b"/edits/edit.txt"))
                or (t == 16 and msg.get_remainder().endswith((b"/many", b"/srv", b"/srv/removed")))
            ):
                self.pending = queue.Queue()
                threading.Thread(target=self._deliver, daemon=True).start()
            if t == 200 and msg.get_remainder().startswith(
                b"\0\0\0\x13statvfs@openssh.com"
            ):
                msg.get_string()
                path = msg.get_text()
                disk_requests.append(path)
                sizes = {"/": (100, 58), "/home": (50, 41)}
                if path not in sizes or msg.get_remainder():
                    self._send_status(request_number, paramiko.SFTP_PERMISSION_DENIED)
                    return
                total, free = sizes[path]
                result = paramiko.Message()
                result.add_int(request_number)
                for n in (
                    8192,
                    4096,
                    total << 18,
                    free << 18,
                    free << 18,
                    0,
                    0,
                    0,
                    0,
                    0,
                    255,
                ):
                    result.add_int64(n)
                self._send_packet(201, result)
                return
            return super()._process(t, request_number, msg)

    def doc_attr(path):
        a = paramiko.SFTPAttributes()
        a.st_mode = 0o40755 if path == "/edits" or path in tree_dirs else doc_modes[path]
        a.st_uid = a.st_gid = 1000
        a.st_mtime = a.st_atime = 123456
        a.st_size = 0 if path == "/edits" or path in tree_dirs else len(documents[path])
        return a

    race = threading.Event()

    class Doc(paramiko.SFTPHandle):
        def __init__(self, path, flags):
            super().__init__(flags)
            self.path = path
            self.flags = flags
            self.opened = time.monotonic()

        def close(self):
            n = len(documents[self.path])
            if n > 16 * 1024 * 1024:
                op = "write" if self.flags & os.O_WRONLY else "read"
                print(f"SFTP handle {op} {n} bytes {1000*(time.monotonic()-self.opened):.0f} ms", flush=True)
            super().close()

        def stat(self):
            return doc_attr(self.path)

        def chattr(self, attr):
            if not self.path.endswith(".part") or attr.st_mode != 0o644:
                return paramiko.SFTP_PERMISSION_DENIED
            doc_modes[self.path] = 0o100000 | attr.st_mode
            return paramiko.SFTP_OK

        def read(self, offset, length):
            if slow_save and self.path == "/edits/paged.txt" and not delayed.is_set():
                # Exercise active transfers that outlive the old 5 s server cutoff.
                delayed.set()
                time.sleep(5.1)
            if self.path == "/edits/edit.txt" and race.is_set():
                race.clear()
                return b"change"
            if self.path.endswith(".part") and len(documents[self.path]) == 65536:
                length = min(length, 8192)
            return bytes(documents[self.path][offset : offset + length])

        def write(self, offset, data):
            if (
                not self.path.endswith(".part")
                or offset != len(documents[self.path])
                or not self.flags & os.O_WRONLY
            ):
                return paramiko.SFTP_PERMISSION_DENIED
            if data == b"racing":
                race.set()
            documents[self.path].extend(b"damage" if data == b"broken" else data)
            return paramiko.SFTP_OK

    class Dir(paramiko.SFTPServerInterface):
        def posix_rename(self, old, new):
            if (
                not old.endswith(".part")
                or new not in ("/edits/edit.txt", "/edits/paged.txt","/edits/upload.txt", "/edits/whole.log")
                or doc_modes.get(old) != 0o100644
                or documents[old] == b"refused"
            ):
                return paramiko.SFTP_FAILURE
            if new == "/edits/edit.txt":
                replacements.append(bytes(documents[old]))
            doc_modes[new] = doc_modes.pop(old)
            documents[new] = documents.pop(old)
            return paramiko.SFTP_OK

        def remove(self, path):
            if path != "/srv/data.txt" or path not in modes:
                return paramiko.SFTP_PERMISSION_DENIED
            del modes[path]
            operations.append("remove")
            return paramiko.SFTP_OK

        def rmdir(self, path):
            if path != "/srv/空目录" or path not in modes:
                return paramiko.SFTP_PERMISSION_DENIED
            del modes[path]
            operations.append("rmdir")
            return paramiko.SFTP_OK

        special = {"cwd": 0o120777, "doc": 0o120777, "missing": 0o120777,
                   "pipe": 0o10600, "socket": 0o140600, "tty": 0o20600, "disk": 0o60600}

        def stat(self, path):
            return self.lstat(self.canonicalize(path))

        def lstat(self, path):
            if path.startswith("/links/") and path[7:] in self.special:
                a = paramiko.SFTPAttributes()
                a.filename = path[7:]
                a.st_mode = self.special[a.filename]
                return a
            if path in documents or path == "/edits" or path in tree_dirs:
                return doc_attr(path)
            if path in modes or path in (sparse, binary):
                return attributes(path)
            if path in remote_dirs or path in uploaded or path == "/srv/README.md":
                a = paramiko.SFTPAttributes()
                a.st_mode = 0o40700 if path in remote_dirs else 0o100600
                return a
            return paramiko.SFTP_NO_SUCH_FILE

        def mkdir(self, path, attr):
            if path == "/srv/空目录" and attr.st_mode == 0o700 and path not in modes:
                modes[path] = 0o40700
                operations.append("mkdir")
                return paramiko.SFTP_OK
            if (
                not path.startswith("/srv/")
                or path in remote_dirs
                or attr.st_mode != 0o700
            ):
                return paramiko.SFTP_PERMISSION_DENIED
            remote_dirs.add(path)
            return paramiko.SFTP_OK

        def rename(self, oldpath, newpath):
            if (
                oldpath == "/srv/test.txt"
                and newpath == "/srv/data.txt"
                and newpath not in modes
            ):
                modes[newpath] = modes.pop(oldpath)
                operations.append("rename")
                return paramiko.SFTP_OK
            if (
                oldpath not in uploaded
                or newpath in uploaded
                or not newpath.startswith("/srv/")
                or newpath.endswith("denied.txt")
            ):
                return paramiko.SFTP_FAILURE
            if newpath in ("/srv/lane1.txt", "/srv/lane2.txt"):
                simultaneous.wait()
            uploaded[newpath] = uploaded.pop(oldpath)
            return paramiko.SFTP_OK

        tick = 0

        def open(self, path, flags, attr):
            if path in documents and flags in (os.O_RDONLY, os.O_WRONLY, os.O_RDWR):
                return Doc(path, flags)
            if (
                path.startswith("/edits/.fdshell-")
                and path.endswith(".part")
                and flags & os.O_CREAT
                and flags & os.O_EXCL
                and flags & os.O_WRONLY
                and attr.st_mode == 0o600
                and path not in documents
            ):
                documents[path] = bytearray()
                doc_modes[path] = 0o100600
                return Doc(path, flags)

            if flags == os.O_RDONLY and (path in modes or path in (sparse, binary)):
                return Access(path)
            if (
                path == "/srv/test.txt"
                and flags & os.O_CREAT
                and flags & os.O_EXCL
                and flags & os.O_WRONLY
                and attr.st_mode == 0o600
                and path not in modes
            ):
                modes[path] = 0o100600
                operations.append("create")
                return Access(path)
            if flags & os.O_WRONLY:
                if (
                    flags & os.O_EXCL
                    and flags & os.O_CREAT
                    and path.startswith("/srv/")
                    and "/.fdshell-" in path
                    and path.endswith(".part")
                    and path not in uploaded
                    and attr.st_mode == 0o600
                ):
                    return Sink(path)
                return paramiko.SFTP_PERMISSION_DENIED
            if flags != os.O_RDONLY:
                return paramiko.SFTP_PERMISSION_DENIED
            if path == "/proc/stat":
                self.tick += 1
            i = self.tick
            fields = f"{12 * i} 0 {5 * i} {81 * i} {i} 0 0 {i} 0 0\n"
            contents = {
                "/etc/os-release": 'PRETTY_NAME="Ubuntu 22.04 LTS"\n',
                "/proc/self/mountinfo": "1 1 1:1 / / rw - ext4 /dev/vda1 rw\n2 1 1:2 / /home rw - xfs /dev/vdb1 rw\n3 1 1:3 / /data rw - xfs /dev/vdc1 rw\n",
                "/proc/stat": "cpu "
                + fields
                + "".join(f"cpu{core} " + fields for core in range(4)),
                "/proc/meminfo": "MemTotal: 8388608 kB\nMemAvailable: 3670016 kB\nSwapTotal: 2097152 kB\nSwapFree: 2097152 kB\n",
                "/proc/uptime": "1059900.00 0.0\n",
                "/proc/loadavg": "0.38 0.41 0.32 1/75 46\n",
                "/proc/net/if_inet6": "20010db8000000000000000000000001 02 40 00 80 eth0\n",
                "/proc/net/dev": f"eth0: {2000000 + 20000 * i} 0 0 0 0 0 0 0 {1000000 + 35000 * i} 0 0 0 0 0 0 0\n",
            }
            if path not in contents:
                return paramiko.SFTP_PERMISSION_DENIED
            handle = paramiko.SFTPHandle(flags)
            handle.readfile = io.BytesIO(contents[path].encode())
            return handle

        def canonicalize(self, path):
            return {".": "/srv", "/links/cwd": "/edits", "/links/doc": "/srv/README.md",
                    "/links/missing": "/missing"}.get(path, path)

        removed = False

        def list_folder(self, path):
            if path == "/srv/removed":
                if self.removed:
                    return paramiko.SFTP_NO_SUCH_FILE
                self.removed = True
            if path.startswith("/srv/removed/"):
                return paramiko.SFTP_NO_SUCH_FILE
            if path in tree_dirs:
                rows = []
                for entry in sorted(tree_dirs | documents.keys()):
                    if entry.rsplit("/",1)[0] == path:
                        a=doc_attr(entry)
                        a.filename=entry.rsplit("/",1)[1]
                        rows.append(a)
                if path=="/edits/tree":
                    rows.append(self.lstat("/links/cwd"))
                return rows
            if path == "/links":
                return [self.lstat("/links/" + k) for k in self.special]
            if path == "/denied":
                return paramiko.SFTP_PERMISSION_DENIED
            result = []
            for name, size in [
                ("app", None),
                ("assets", None),
                ("config", None),
                ("README.md", 3054),
                ("部署说明.txt", 185),
            ]:
                a = paramiko.SFTPAttributes()
                a.filename = name
                a.st_size = size
                a.st_mode = 0o40755 if size is None else 0o100644
                a.st_uid = a.st_gid = 1000
                a.st_mtime = a.st_atime = 123456
                result.append(a)
            if path == "/many":
                items = []
                for i in range(1001):
                    a = paramiko.SFTPAttributes()
                    a.filename = f"文件-{i:04}.txt"
                    a.st_size = i
                    a.st_mode = 0o100644
                    items.append(a)
                return items
            return result

    def serve_files():
        conn, _ = listener.accept()
        with conn, paramiko.Transport(conn) as ssh:
            ssh.add_server_key(host)
            ssh.set_subsystem_handler("sftp", FileServer, Dir)
            ssh.start_server(server=Fixture())
            channel = ssh.accept(10)
            if channel is None:
                raise RuntimeError("No SFTP channel")
            # The client bounds each stage (up to 15 s). Keep serving until
            # the client closes the transport, including during read-back.
            ssh.join(20)
            if ssh.is_alive():
                raise RuntimeError("SFTP client did not release its transport")

    # Build once, before opening the listener. A second cargo invocation
    # could wait for a build lock while the server times out in accept().
    build = subprocess.run(
        ["cargo", "test", "--locked", *(["--release"] if document else []),
         "-p", "fdshell-app", "--bin", "fdshell-app", "--no-run",
         "--message-format=json-render-diagnostics"],
        check=True,
        cwd=Path(__file__).resolve().parents[1],
        stdout=subprocess.PIPE,
        timeout=900,
    )
    executable, = [
        record["executable"] for record in map(json.loads, build.stdout.splitlines())
        if record["reason"] == "compiler-artifact" and record["executable"]
        and record["target"]["name"] == "fdshell-app" and record["profile"]["test"]
    ]
    with tempfile.TemporaryDirectory() as root, socket.socket() as listener:
        keygen = (
            Path(os.environ["SystemRoot"]) / "System32" / "OpenSSH" / "ssh-keygen.exe"
        )
        subprocess.run(
            [str(keygen), "-q", "-t", "ed25519", "-N", "", "-f", "identity"],
            cwd=root,
            check=True,
        )
        client = paramiko.Ed25519Key.from_private_key_file(str(Path(root) / "identity"))
        fixture = Path(root) / "batch"
        (fixture / "empty").mkdir(parents=True)
        (fixture / "子目录").mkdir()
        (fixture / "子目录" / "说明.bin").write_bytes(upload_sample)
        (fixture / "blank.txt").write_bytes(b"")
        (Path(root) / "denied.txt").write_bytes(b"testing")
        (Path(root) / "README.md").write_bytes(b"do not replace")
        listener.bind(("127.0.0.1", 0))
        listener.listen(2)
        listener.settimeout(30)
        port = listener.getsockname()[1]
        (Path(root) / "known_hosts").write_text(
            f"[127.0.0.1]:{port} {host.get_name()} {host.get_base64()}\n",
            encoding="ascii",
        )

        def serve():
            # A login probe must close after authentication without ever
            # allocating a PTY, requesting a command or opening a subsystem.
            conn, _ = listener.accept()
            with conn, paramiko.Transport(conn) as probe:
                probe.add_server_key(host)
                probe.start_server(server=Fixture())
                if probe.accept(10) is not None or probe.is_active():
                    raise RuntimeError("Unexpected channel or leaked SSH probe")
            for trusted, disconnect in [(False, False)] + [(True, False)] * cycles + [(True, True)]:
                resized.clear()
                ready.clear()
                conn, _ = listener.accept()
                with conn, paramiko.Transport(conn) as ssh:
                    ssh.add_server_key(host)
                    try:
                        ssh.start_server(server=Fixture())
                        channel = ssh.accept(10)
                    except (EOFError, paramiko.SSHException, OSError):
                        if trusted:
                            raise
                        continue
                    if not trusted:
                        if channel is not None or ssh.is_authenticated():
                            raise RuntimeError("Untrusted session was accepted")
                        continue
                    if channel is None or not ready.wait(5):
                        raise RuntimeError("No SSH shell request")
                    channel.settimeout(5)
                    if not disconnect:
                        channel.sendall(b"".join(f"line-{i:02}\r\n".encode() for i in range(46)))
                    if disconnect:
                        # A short Bash prompt only identifies the directory
                        # when paired with the matching xterm window title.
                        channel.sendall(
                            "\x1b]0;fixture@server:/srv/测试 目录\x07"
                            "[\x1b[32mfixture@server\x1b[0m 测试 目录]$ ".encode()
                        )
                        if channel.recv(1) != b"":
                            raise RuntimeError("Closing the session injected input")
                        disconnected.set()
                        continue
                    channel.sendall(b"\x1b[32mfixture\x1b[0m$ ")
                    expected = (
                        b"\x1b[2~\x1b[5~\x1b[6~\x1bOP\x1bOQ\x1bOR\x1bOS"
                        b"\x1b[15~\x1b[17~\x1b[18~\x1b[19~\x1b[20~\x1b[21~\x1b[23~\x1b[24~pwd\r"
                    )
                    data = b""
                    while len(data) < len(expected):
                        chunk = channel.recv(len(expected) - len(data))
                        if not chunk:
                            break
                        data += chunk
                    if not resized.wait(2):
                        raise RuntimeError("Remote PTY did not receive 105x40")
                    if data != expected:
                        raise RuntimeError("Input mismatch")
                    channel.sendall(b"\x1b[?1049h\x1b[2J\x1b[40;1H-- INSERT --")
                    if channel.recv(1) != b"\x1b":
                        raise RuntimeError("Full screen escape mismatch")
                    channel.sendall(b"\x1b[?1049l\r\n/srv/fixture\r\n")
                    if no_delay:
                        conn.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
                    if eof_first:
                        channel.shutdown_write()
                        channel.send_exit_status(0)
                    else:
                        channel.send_exit_status(0)
                        channel.shutdown_write()
                    channel.close()
                    completed.set()
                    ssh.join(2)
                    if ssh.is_alive():
                        print("PTY transport still open 2 s after remote exit", flush=True)
            for _ in range(8 + int(document)):
                serve_files()
            from concurrent.futures import ThreadPoolExecutor
            with ThreadPoolExecutor(max_workers=2) as pool:
                lanes = [pool.submit(serve_files) for _ in range(2)]
                for lane in lanes:
                    lane.result()
            conn, _ = listener.accept()
            with conn, paramiko.Transport(conn) as ssh:
                ssh.add_server_key(host)
                ssh.start_server(server=Fixture())
                channel=ssh.accept(8)
                channel.settimeout(5)
                line=b""
                while not line.endswith(b"\n"):
                    data=channel.recv(40)
                    if not data:break
                    line+=data
                if line!=b"pwd\n":
                    raise RuntimeError("unexpected approved action bytes")
                channel.sendall(b"/fixture\n")
                channel.send_exit_status(0)
                channel.shutdown_write()
                channel.close()
                ssh.join(1)

        worker = threading.Thread(target=serve, daemon=True)
        worker.start()
        subprocess.run(
            [executable, "terminal::tests::local_session", "--ignored",
             *(["--nocapture"] if measure or document or cycles > 1 else []), "--exact"],
            check=True,
            cwd=Path(__file__).resolve().parents[1],
            stdout=sys.stdout,
            stderr=sys.stderr,
            env=dict(os.environ, FDSHELL_LOOP_PORT=str(port), FDSHELL_LOOP_DIR=root),
            timeout=180,
        )
        if slow_save and not delayed.is_set():
            raise RuntimeError("Slow save path was not exercised")
        if disk_requests != ["/", "/home", "/data"]:
            raise RuntimeError("Unexpected mount target or duplicate disk sample")
        if not disconnected.wait(3):
            raise RuntimeError("Client did not disconnect the active SSH session")
        if not completed.wait(3):
            raise RuntimeError("SSH round trip incomplete")
        if (
            uploaded.get("/srv/batch/子目录/说明.bin") != upload_sample
            or uploaded.get("/srv/batch/blank.txt") != b""
            or "/srv/batch/empty" not in remote_dirs
        ):
            raise RuntimeError("upload round trip incomplete")
        if (
            "/srv/denied.txt" in uploaded
            or "/srv/README.md" in uploaded
            or len(uploaded) != 6
            or any(uploaded.get(f"/srv/lane{i}.txt") != bytes([i]) * i for i in range(1, 4))
        ):
            raise RuntimeError("rename failure or overwrite")
        if reads != [(0, 16387), (16384, 16387), (1 << 40, 3)]:
            raise RuntimeError("Unexpected sparse file read volume")
        if (
            documents["/edits/paged.txt"] != prefix + "修改后的段落\r\n".encode() + suffix
            or replacements != ["更新\r\n".encode(), b"", "🚀".encode() * 16384]
            or documents["/edits/upload.txt"] != b"new bytes"
            or documents["/edits/edit.txt"] != "🚀".encode() * 16384
        ):
            raise RuntimeError("unexpected atomic save")
        if check_file and document:
            print(f"SFTP checksum requests {digest_requests}", flush=True)
            if digest_requests < (1 if check_file == "unsupported" else 5):
                raise RuntimeError("Checksum path not exercised")
        if copy_data and document:
            print(f"SFTP server copy {copied} bytes", flush=True)
            if not len(wide) - 8192 <= copied <= len(wide) - 12:
                raise RuntimeError("Unexpected unchanged range reuse")
        if document and documents["/edits/whole.log"] != wide.replace(b"target", ("结果\r\n增加一行" if shift else "结果").encode()):
            raise RuntimeError("large document round trip changed unrelated bytes")
        if operations != [
            "chmod",
            "create",
            "mkdir",
            "rename",
            "remove",
            "rmdir",
        ] or modes != {"/srv/README.md": 0o100640}:
            raise RuntimeError("unexpected metadata operations")
        print(
            "PASS approved command via stdin, directory tree, link exclusion, skip + overwrite, download (short reads, multi-window binary, zone, no-clobber, cancel), atomic replacement + refused rename + concurrent change + corrupt stage + short reads + stale text, 6 MiB paged edit with UTF-8 split, symlinks and special files, 1 TiB virtual file, short reads, stale preview, permissions, stale guard, create, rename, delete, upload folders, content, collision and failed rename; OpenSSH version and sessionless login probe, unknown host rejected, pinned host authenticated, PTY I/O, SFTP directory, access denial, 1001 unique files across 6 pages with cached back/forward, and Linux SFTP metrics with cached statvfs and a denied mount"
        )


if __name__ == "__main__":
    main()
