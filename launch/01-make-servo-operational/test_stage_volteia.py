"""Exercise Volteia staging with synthetic Windows binaries."""

import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import stage_volteia


class StageVolteiaTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        self.exe = root / "input.exe"
        self.exe.write_bytes(b"volteia")
        self.crt = root / "crt"
        self.crt.mkdir()
        self.expected = {"volteia-browser.exe": b"volteia"}
        for name in ("msvcp140.dll", "vcruntime140.dll", "vcruntime140_1.dll"):
            self.expected[name] = name.encode()
            (self.crt / name).write_bytes(self.expected[name])
        (self.crt / "unrelated.dll").touch()
        self.destination = root / "output" / "package"
        self.destination.parent.mkdir()
        self.run = self.enterContext(patch.object(subprocess, "run"))

    def stage(self):
        stage_volteia.stage(self.exe, self.crt, self.destination, "custom-readobj")

    def test_stages_only_the_verified_executable_and_runtime(self):
        def verify(command, *, check):
            python, checker, binary, flag, reader = command
            self.assertEqual(python, sys.executable)
            self.assertEqual(checker, Path(__file__).with_name("windows_runtime.py"))
            self.assertEqual((flag, reader), ("--readobj", "custom-readobj"))
            self.assertTrue(check)
            self.assertFalse(self.destination.exists())
            self.assertEqual(binary.name, "volteia-browser.exe")
            self.assertEqual(binary.read_bytes(), b"volteia")

        self.run.side_effect = verify
        self.stage()
        self.run.assert_called_once()
        files = {p.name: p.read_bytes() for p in self.destination.iterdir()}
        self.assertEqual(files, self.expected)

    def test_missing_dll_leaves_no_partial_output(self):
        (self.crt / "vcruntime140_1.dll").unlink()
        with self.assertRaises(FileNotFoundError):
            self.stage()
        self.run.assert_not_called()
        self.assertEqual(list(self.destination.parent.iterdir()), [])

    def test_verifier_rejection_leaves_no_partial_output(self):
        self.run.side_effect = subprocess.CalledProcessError(1, "windows_runtime.py")
        with self.assertRaises(subprocess.CalledProcessError):
            self.stage()
        self.assertEqual(list(self.destination.parent.iterdir()), [])

    def test_preserves_existing_destination(self):
        self.destination.mkdir()
        original = self.destination / "volteia-browser.exe"
        original.write_bytes(b"previous build")
        with self.assertRaises(FileExistsError):
            self.stage()
        self.run.assert_not_called()
        self.assertEqual(list(self.destination.iterdir()), [original])
        self.assertEqual(original.read_bytes(), b"previous build")
