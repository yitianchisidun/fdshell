"""Fixed Linux SSH helper. Its source is passed as one single-quoted literal."""

import itertools
import json
import os
import signal
import sys
import time

LIMIT = 128
PROTECTED = {"sshd", "sshd-session", "sshd-auth", "ssh", "sftp-server", "systemd", "login",
             "sh", "ash", "bash", "dash", "zsh", "fish", "ksh", "csh", "tcsh"}


def stat(pid):
    with open("/proc/%d/stat" % pid, "rb") as f:
        data = f.read(4096)
    prefix, rest = data.rsplit(b") ", 1)
    number, name = prefix.split(b" (", 1)
    name = name.decode("utf-8")
    cols = rest.split()
    if (int(number) != pid or len(cols) < 22 or cols[0] in (b"Z", b"X")
            or not name.strip() or not name.isprintable() or len(name) > 64):
        raise ValueError
    # Fields 4, 14, 15, 22, 24. Never read command arguments or environment.
    return (name, int(cols[19])), int(cols[1]), int(cols[11]) + int(cols[12]), int(cols[21])


def owned(pid):
    # A direct read never extends to a different account, even as root.
    uid = os.getuid()
    if pid <= 1 or uid != os.geteuid() or pid == os.getpid():
        return False
    with open("/proc/%d/status" % pid, "rb") as f:
        for line in f.read(4096).splitlines():
            if line.startswith(b"Uid:"):
                return line.split()[1:] == [str(uid).encode()] * 4
    return False


def sample(only=None, counts=None):
    if only is None:
        with os.scandir("/proc") as entries:
            pids = [int(e.name) for e in itertools.islice(entries, 4096)
                    if e.name.isdecimal() and int(e.name) != os.getpid()]
            if counts is not None:
                counts.append(next(entries, None) is not None)
    else:
        pids = [only]
        counts.append(False)
    previous = {}
    for pid in pids:
        try:
            if only is not None and not owned(pid):
                continue
            identity, _, ticks, _ = stat(pid)
            previous[pid] = identity, ticks, time.monotonic()
        except (OSError, ValueError):
            continue
    time.sleep(0.3)
    hz = os.sysconf("SC_CLK_TCK")
    page = os.sysconf("SC_PAGESIZE")
    rows = {}
    for pid, (identity, before, at) in previous.items():
        try:
            current, _, ticks, rss = stat(pid)
            if only is not None and not owned(pid):
                continue
        except (OSError, ValueError):
            continue
        if current == identity and ticks >= before and rss >= 0:
            cpu = round((ticks - before) * 1000 / ((time.monotonic() - at) * hz))
            rows[pid] = (identity, cpu, rss * page)
    if counts is not None:
        counts.append(len(rows))
    # Interleave both rankings so a local sort always has both sets of leaders.
    cpu_order = sorted(rows, key=lambda p: rows[p][1], reverse=True)
    mem_order = sorted(rows, key=lambda p: rows[p][2], reverse=True)
    order = dict.fromkeys(itertools.chain.from_iterable(zip(cpu_order, mem_order)))
    return {p: rows[p] for p in itertools.islice(order, LIMIT)}


def ancestors():
    protected = {0, 1}
    pid = os.getpid()
    try:
        if (not hasattr(os, "pidfd_open") or not hasattr(signal, "pidfd_send_signal")
                or os.getuid() != os.geteuid()
                or os.readlink("/proc/self") != str(pid)):
            return None
    except OSError:
        return None
    for _ in range(64):
        if pid in protected:
            return protected
        protected.add(pid)
        try:
            pid = stat(pid)[1]
        except (OSError, ValueError):
            return None
    return None


def permitted(pid, identity, protected):
    if (not protected or pid <= 1 or pid in protected or identity[0] in PROTECTED
            or identity[1] <= 0
            or stat(pid)[0] != identity
            or not os.readlink("/proc/%d/exe" % pid).startswith("/")):
        return False
    with open("/proc/%d/status" % pid, "rb") as f:
        for line in f.read(4096).splitlines():
            if line.startswith(b"Uid:"):
                ids = line.split()[1:]
                # Reject credential transitions and kernel tasks even as root.
                return (len(ids) == 4 and ids[0].isdigit() and len(set(ids)) == 1
                        and os.getuid() in (0, int(ids[0])))
    return False


def pin(pid, identity, protected):
    if not protected or pid <= 1 or pid in protected:
        return None
    try:
        fd = os.pidfd_open(pid)
    except OSError:
        return None
    try:
        if permitted(pid, identity, protected):
            signal.pidfd_send_signal(fd, 0)
            return fd
    except (OSError, ValueError):
        pass
    os.close(fd)
    return None


def submit(handles, request):
    # Accept one opaque row index from this snapshot. Never signal by PID.
    entry = handles.get(request)
    if not entry:
        return "denied"
    pid, identity, fd = entry
    try:
        if permitted(pid, identity, ancestors()):
            signal.pidfd_send_signal(fd, signal.SIGTERM)
            return "sent"
    except (OSError, ValueError):
        pass
    return "denied"


def desktop_pidfds():
    # Python 3.8 can run on a kernel with pidfd support. Use the Linux LP64
    # ABI only when the bindings are missing. A failed native call never
    # falls back to another mechanism, especially not a signal by numeric PID.
    try:
        if not hasattr(os, "pidfd_open") or not hasattr(signal, "pidfd_send_signal"):
            if (sys.platform != "linux" or sys.maxsize != 2**63 - 1
                    or os.uname().machine not in ("x86_64", "aarch64")):
                return False
            import ctypes
            call = ctypes.CDLL(None, use_errno=True).syscall
            call.restype = ctypes.c_long

            def checked(*args):
                value = call(*(ctypes.c_long(arg) for arg in args))
                if value < 0:
                    raise OSError(ctypes.get_errno(), "pidfd")
                return value

            if not hasattr(os, "pidfd_open"):
                os.pidfd_open = lambda pid: checked(434, pid, 0)
            if not hasattr(signal, "pidfd_send_signal"):
                signal.pidfd_send_signal = lambda fd, sig: checked(424, fd, sig, 0, 0)

        fd = os.pidfd_open(os.getpid())
        try:
            signal.pidfd_send_signal(fd, 0)
        finally:
            os.close(fd)
        return True
    except (AttributeError, ImportError, OSError, ValueError):
        return False


def blocked(pid, identity, protected, supported):
    if not supported:
        return "unsupported"
    if protected is None:
        return "unverified"
    if pid <= 1 or pid in protected or identity[0] in PROTECTED:
        return "protected"
    return "denied"


def main(desktop=False):
    supported = not desktop or desktop_pidfds()
    while True:
        signal.alarm(15)
        rows = []
        handles = {}
        protected = ancestors() if supported else None
        for i, (pid, (identity, cpu, rss)) in enumerate(sample().items()):
            fd = pin(pid, identity, protected)
            if fd is not None:
                handles[b"TERM %d\n" % i] = (pid, identity, fd)
            access = fd is not None
            if desktop and not access:
                access = blocked(pid, identity, protected, supported)
            rows.append([pid, identity[0], cpu, rss, access, identity[1]])
        print(json.dumps(rows, separators=(",", ":")))
        signal.alarm(60)
        request = sys.stdin.buffer.readline(16)
        if request != b"NEXT\n":
            if request:
                print(submit(handles, request))
            return
        for _, _, fd in handles.values():
            os.close(fd)


def inspect():
    # Read-only, single reply. No terminal or signal request accepted here.
    signal.alarm(15)
    request = sys.stdin.buffer.readline(16)
    only = None
    if request != b"SAMPLE\n":
        if not request.startswith(b"FIND ") or not request.endswith(b"\n"):
            return
        text = request[5:-1]
        if not text.isdigit() or not 2 <= int(text) <= 4194304:
            return
        only = int(text)
    counts, rows = [], []
    protected = ancestors() if only is None else None
    for pid, (identity, cpu, rss) in sample(only, counts).items():
        fd = pin(pid, identity, protected) if protected else None
        rows.append([pid, identity[0], cpu, rss, fd is not None, identity[1]])
        if fd is not None:
            os.close(fd)
    print(json.dumps([rows, *counts], separators=(",", ":")))


if __name__ == "__main__":
    if sys.argv[1:] == ["mcp"]:
        inspect()
    else:
        main(sys.argv[1:] == ["desktop"])
