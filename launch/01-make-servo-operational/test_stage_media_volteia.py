"""Check the media package against its declared engine and runtime."""

import gzip
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch
from zipfile import ZipFile

import stage_media_volteia


class StageMediaVolteiaTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.exe = self.root / "input.exe"
        self.exe.write_bytes(b"Volteia")
        self.runtime = self.root / "runtime.zip"
        with ZipFile(self.runtime, "w") as archive:
            archive.writestr("servo/gstreamer-1.0-0.dll", b"media")
            archive.writestr("servo/resources/unrelated.dll", b"excluded")
            archive.writestr(
                "servo/resources/resource_protocol/license.html.gz",
                gzip.compress(b"<html>Third-party notices</html>"),
            )
        self.destination = self.root / "package"
        self.revision = "b2782a567d0d71d36429b9eb04b9695db75087c4"
        self.enterContext(patch.object(
            stage_media_volteia, "RUNTIME_SHA256",
            stage_media_volteia.sha256(self.runtime),
        ))
        self.run = self.enterContext(patch.object(
            subprocess, "run", return_value=subprocess.CompletedProcess(
                [], 0, stdout=f"Volteia 0.1.0 (Servo checkout {self.revision})\n",
            ),
        ))
        self.imports = self.enterContext(patch.object(
            subprocess, "check_output", return_value="gstreamer-1.0-0.dll",
        ))

    def stage(self):
        stage_media_volteia.stage(
            self.exe, self.runtime, self.destination, self.revision, "readobj.exe",
        )

    def test_stages_the_requested_engine_with_audited_media(self):
        self.stage()
        self.assertEqual(
            {p.name: p.read_bytes() for p in self.destination.iterdir()},
            {
                "volteia-browser.exe": b"Volteia",
                "gstreamer-1.0-0.dll": b"media",
                "THIRD-PARTY-NOTICES.html": b"<html>Third-party notices</html>",
            },
        )
        self.assertEqual(self.imports.call_args.args[0][0], "readobj.exe")

    def test_rejects_another_engine_revision(self):
        self.run.return_value.stdout = f"Volteia (Servo checkout {'0' * 40})"
        with self.assertRaisesRegex(ValueError, "do not match"):
            self.stage()
        self.assertFalse(self.destination.exists())

    def test_rejects_a_dummy_media_backend(self):
        self.imports.return_value = "kernel32.dll"
        with self.assertRaisesRegex(ValueError, "does not import GStreamer"):
            self.stage()
        self.assertFalse(self.destination.exists())

    def test_rejects_an_unexpected_runtime(self):
        self.runtime.write_bytes(b"untrusted")
        with self.assertRaisesRegex(ValueError, "audited"):
            self.stage()
        self.run.assert_not_called()
        self.assertFalse(self.destination.exists())

    def test_rejects_an_invalid_revision(self):
        self.revision = "short"
        with self.assertRaisesRegex(ValueError, "full Servo commit ID"):
            self.stage()
        self.run.assert_not_called()

    def test_preserves_an_existing_destination(self):
        self.destination.mkdir()
        original = self.destination / "owner.txt"
        original.write_bytes(b"keep")
        with self.assertRaises(FileExistsError):
            self.stage()
        self.assertEqual(original.read_bytes(), b"keep")
        self.run.assert_not_called()
