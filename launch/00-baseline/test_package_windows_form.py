"""Isolated tests for package_windows_form.py using synthetic receipts."""

import hashlib
import json
import tempfile
import unittest
from pathlib import Path
from unittest import mock
from zipfile import ZipFile

import package_windows_form as form


def digest(data):
    return hashlib.sha256(data).hexdigest()


class PackageWindowsFormTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        root = Path(self.tmp.name)
        self.artifacts = root / "artifacts"
        self.artifacts.mkdir()
        self.enterContext(mock.patch.object(form, "ARTIFACTS", self.artifacts))
        self.runtime = root / "runtime"
        self.runtime.mkdir()
        self.destination = root / "out" / "kit.zip"
        self.destination.parent.mkdir()

        runtime_files = {"libfoo.dll": b"dll", form.NATIVE: b"native"}
        for name, data in runtime_files.items():
            (self.runtime / name).write_bytes(data)
        (self.artifacts / form.PROBE).write_bytes(b"probe")

        servo = digest(b"servo")
        self.staged = {
            "cases": {"form": {"exit": 0}, "stale": {"exit": 0}},
            "files": {name: digest(data) for name, data in runtime_files.items()},
        }
        self.native = {
            "cases": {
                "form_link": {"binary_sha256": digest(runtime_files[form.NATIVE])}
            },
            "libs": {"libservo-test.rlib": servo},
        }
        self.probe = {
            "commands": [{"exit": 0}],
            "sources": {"libservo-test.rlib": servo},
            "sha256": digest(b"probe"),
        }
        self._save_receipts()

    def _save_receipts(self):
        for name, data in (
            ("windows-crt-staged.json", self.staged),
            ("windows-silent-parent-after.json", self.native),
            ("windows-form-probe-build.json", self.probe),
        ):
            (self.artifacts / name).write_text(json.dumps(data), encoding="utf-8")

    def test_package_members_and_hashes(self):
        form.package(self.runtime, self.destination)

        with ZipFile(self.destination) as kit:
            manifest = json.loads(kit.read("manifest.json"))
            entries = {item["name"]: item["sha256"] for item in manifest["files"]}
            self.assertEqual(
                set(entries),
                {"libfoo.dll", form.NATIVE, form.PROBE},
            )
            self.assertEqual(
                set(kit.namelist()),
                set(entries) | {form.VERIFY, "manifest.json"},
            )
            for name, expected in entries.items():
                self.assertEqual(digest(kit.read(name)), expected, name)
            self.assertEqual(
                manifest["servo_rlib_sha256"],
                self.native["libs"]["libservo-test.rlib"],
            )
            self.assertEqual(
                kit.read(form.VERIFY), (form.HERE / form.VERIFY).read_bytes()
            )

    def test_mismatched_linked_library_rejected(self):
        self.probe["sources"]["libservo-test.rlib"] = digest(b"other")
        self._save_receipts()
        with self.assertRaisesRegex(ValueError, "different Servo builds"):
            form.package(self.runtime, self.destination)
        self.assertFalse(self.destination.exists())

    def test_bad_payload_preserves_previous_output(self):
        previous = b"previous kit"
        self.destination.write_bytes(previous)
        (self.runtime / "libfoo.dll").write_bytes(b"tampered")
        with self.assertRaisesRegex(ValueError, "Hash mismatch: libfoo.dll"):
            form.package(self.runtime, self.destination)
        self.assertEqual(self.destination.read_bytes(), previous)
        self.assertEqual(list(self.destination.parent.iterdir()), [self.destination])


if __name__ == "__main__":
    unittest.main()
