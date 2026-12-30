from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import Mock, call, patch

from windows_ipc_namespace import exercise, prepare_ipc_package


class ExerciseTests(unittest.TestCase):
    def test_partial_frame_hooks_preserve_shutdown_repair(self):
        source = Path(__file__).resolve().parents[2] / "servo/third_party/ipc-channel"
        backend = Path("src/platform/windows/mod.rs")
        original = (source / backend).read_text(encoding="utf-8")
        start = original.index("    fn issue_async_cancel(")
        end = original.index("    fn start_read(", start)
        with tempfile.TemporaryDirectory() as folder:
            package = Path(folder) / "ipc-channel"
            prepare_ipc_package(source, package, True, True)
            patched = (package / backend).read_text(encoding="utf-8")
        self.assertIn(original[start:end], patched)
        for hook in ("observe_ipc_pending_read", "observe_ipc_read_completion", "start_ipc_partial_write"):
            self.assertEqual(patched.count("fn " + hook + "("), 1)
        self.assertIn("&full_message[..4]", patched)
        self.assertIn("ERROR_OPERATION_ABORTED.to_hresult()", patched)

    def test_mode_budget_and_exit_status(self):
        exe = Path("fixture") / "probe.exe"
        marker = exe.with_name("private.txt")
        for mode, seconds, status in [("brokered", 120, 0), ("inherited", 20, 41),
                                      ("global", 20, 0)]:
            with self.subTest(mode=mode), patch("windows_ipc_namespace.subprocess.Popen") as popen:
                process = popen.return_value.__enter__.return_value
                process.wait.return_value = status
                self.assertEqual(exercise(exe, marker, mode), status)
                popen.assert_called_once_with([exe, marker, mode], cwd=exe.parent)
                process.wait.assert_called_once_with(timeout=seconds)

    def test_timeout_reaps_its_tree_before_propagating(self):
        expired = subprocess.TimeoutExpired("probe.exe", 120)
        order = Mock()
        with patch("windows_ipc_namespace.subprocess.Popen") as popen, \
                patch("windows_ipc_namespace.subprocess.run") as terminate:
            process = popen.return_value.__enter__.return_value
            process.pid = 1234
            process.wait.side_effect = [expired, 255]
            order.attach_mock(process.wait, "wait")
            order.attach_mock(terminate, "terminate")
            with self.assertRaises(subprocess.TimeoutExpired) as raised:
                exercise(Path("probe.exe"), Path("private.txt"), "brokered")
            self.assertIs(raised.exception, expired)
        self.assertEqual(order.mock_calls, [
            call.wait(timeout=120),
            call.terminate(["taskkill.exe", "/PID", "1234", "/T", "/F"],
                           check=True, capture_output=True, timeout=10),
            call.wait(timeout=10),
        ])


if __name__ == "__main__":
    unittest.main()
