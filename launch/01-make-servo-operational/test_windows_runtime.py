"""Exercise the Windows runtime checker without loading real DLLs."""

import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import windows_runtime


class RuntimeTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.binary = Path(tmp.name) / "servoshell.exe"
        self.binary.touch()
        self.enterContext(patch.object(sys, "argv", ["check", str(self.binary)]))
        self.read = self.enterContext(patch.object(subprocess, "check_output"))
        self.read.return_value = "  Name: MSVCP140.dll\n  Name: VCRUNTIME140_1.dll\n"

    def test_requires_local_imports_even_when_dll_is_on_path(self):
        local = self.binary.with_name("msvcp140.dll")
        local.touch()
        elsewhere = self.binary.parent / "other"
        elsewhere.mkdir()
        runtime = elsewhere / "vcruntime140_1.dll"
        runtime.touch()
        with (
            patch.dict("os.environ", PATH=str(elsewhere)),
            self.assertRaisesRegex(
                SystemExit, "Missing app-local runtime: vcruntime140_1"
            ),
        ):
            windows_runtime.main()
        self.assertEqual(self.read.call_args.args[0][2:], [self.binary, local])
        runtime.rename(self.binary.parent / runtime.name)
        with patch("builtins.print") as report:
            windows_runtime.main()
        report.assert_called_once_with(
            "servoshell.exe and 2 DLLs: msvcp140.dll, vcruntime140_1.dll"
        )

    def test_empty_import_report_is_inconclusive(self):
        self.read.return_value = "  Name: kernel32.dll\n"
        with self.assertRaisesRegex(SystemExit, "No MSVC imports"):
            windows_runtime.main()

    def test_reader_failure_propagates(self):
        self.read.side_effect = subprocess.CalledProcessError(1, "llvm-readobj")
        with self.assertRaises(subprocess.CalledProcessError):
            windows_runtime.main()
