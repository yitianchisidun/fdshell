"""Entirely synthetic tests for the SSH helper. No local or remote process I/O."""

import importlib.util
import io
import unittest
from pathlib import Path
from unittest.mock import Mock, patch


SOURCE = Path(__file__).resolve().parents[1] / "crates/app/src/files/processes.py"
SPEC = importlib.util.spec_from_file_location("monitor", SOURCE)
monitor = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(monitor)


class Processes(unittest.TestCase):
    def setUp(self):
        self.identity = ("worker", 123)
        self.handles = {b"TERM 5\n": (81, self.identity, 101)}
        self.os = Mock()
        self.os.getpid.return_value = 80
        self.os.getuid.return_value = self.os.geteuid.return_value = 1001
        self.os.readlink.side_effect = lambda path: "80" if path == "/proc/self" else "/usr/bin/worker"
        self.os.pidfd_open.return_value = 101
        self.signal = Mock()
        for name, value in (("os", self.os), ("signal", self.signal)):
            stub = patch.object(monitor, name, value)
            stub.start()
            self.addCleanup(stub.stop)
        self.uids = b"1001 1001 1001 1001"
        self.start = 123
        stub = patch.object(monitor, "open", self.read, create=True)
        stub.start()
        self.addCleanup(stub.stop)

    def read(self, path, mode):
        self.assertEqual(mode, "rb")
        if path == "/proc/81/status":
            return io.BytesIO(b"Uid: " + self.uids + b"\n")
        self.assertIn(path, ("/proc/80/stat", "/proc/81/stat"))
        pid = int(path.split("/")[2])
        tail = "0 " * 9 + "2 3 " + "0 " * 6 + f"{self.start} 100 30"
        return io.BytesIO(f"{pid} (worker) S 1 {tail}\n".encode())

    def test_next_snapshot_closes_old_handles(self):
        incoming=io.BytesIO(b"NEXT\nTERM 0\n")
        with patch.object(monitor.sys,"stdin",Mock(buffer=incoming)), patch.object(monitor,"sample",side_effect=[{81:(self.identity,2,100)},{}]), patch("builtins.print") as output:
            monitor.main()
        self.assertEqual(output.call_args_list[0].args[0], '[[81,"worker",2,100,true,123]]')
        self.assertEqual(output.call_args.args[0], "denied")
        self.os.close.assert_called_once_with(101)
        self.signal.pidfd_send_signal.assert_called_once_with(101,0)

    def test_owner_and_identity(self):
        self.assertEqual(monitor.stat(81), (self.identity, 1, 5, 30))
        protected = monitor.ancestors()
        self.assertIsNone(monitor.pin(1, self.identity, protected))
        self.assertIsNone(monitor.pin(80, self.identity, protected))
        self.assertIsNone(monitor.pin(81, ("sshd", 123), protected))
        self.assertEqual(monitor.pin(81, self.identity, protected), 101)
        self.assertEqual(monitor.submit(self.handles, b"TERM 5\n"), "sent")
        self.signal.pidfd_send_signal.assert_called_with(101, self.signal.SIGTERM)

    def test_ssh_helpers_and_shells_are_protected_even_on_matching_pid(self):
        for name in ("sshd", "sshd-auth", "sshd-session", "ash", "bash", "sftp-server"):
            with patch.object(monitor, "stat", return_value=((name, 123), 1, 5, 30)):
                self.assertIsNone(monitor.pin(81, (name, 123), {1}))
        self.start = 0
        self.assertIsNone(monitor.pin(81, ("worker", 0), {1}))
        self.signal.pidfd_send_signal.assert_not_called()

    def test_reused_pid_changed_permissions_and_unknown_requests(self):
        for request in [b"", b"TERM 81\n", b"TERM 5 extra\n", b"TERM -1\n"]:
            self.assertEqual(monitor.submit(self.handles, request), "denied")
        self.start = 124
        self.assertEqual(monitor.submit(self.handles, b"TERM 5\n"), "denied")
        self.start = 123
        self.uids = b"1001 1001 0 1001"
        self.assertEqual(monitor.submit(self.handles, b"TERM 5\n"), "denied")
        self.signal.pidfd_send_signal.assert_not_called()

    def test_root_can_review_normal_process_but_not_kernel_or_session(self):
        self.os.getuid.return_value = self.os.geteuid.return_value = 0
        protected = monitor.ancestors()
        self.assertIsNone(monitor.pin(1, self.identity, protected))
        self.assertIsNone(monitor.pin(80, self.identity, protected))
        self.assertEqual(monitor.pin(81, self.identity, protected), 101)
        self.signal.pidfd_send_signal.assert_called_once_with(101, 0)
        self.os.readlink.side_effect = FileNotFoundError()
        self.assertIsNone(monitor.pin(81, self.identity, protected))

    def test_read_only_without_capability_or_stable_namespace(self):
        self.os.readlink.side_effect = None
        self.os.getuid.return_value = self.os.geteuid.return_value = 1001
        self.os.readlink.return_value = "2222"
        self.assertIsNone(monitor.ancestors())
        self.os.readlink.return_value = "80"
        del self.signal.pidfd_send_signal
        self.assertIsNone(monitor.ancestors())


if __name__ == "__main__":
    unittest.main()
