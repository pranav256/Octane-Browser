import gzip
import hashlib
import json
import tempfile
import unittest
from pathlib import Path
from zipfile import ZipFile

from stage_servoshell import archive, stage


class StageServoShellTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.release = self.root / "release"
        self.release.mkdir()
        self.executable = self.release / "servoshell.exe"
        self.executable.write_bytes(b"servo")
        (self.release / "msvcp140.dll").write_bytes(b"crt")
        self.servo = self.root / "servo-source"
        self.protocol = self.servo / "resources" / "resource_protocol"
        self.protocol.mkdir(parents=True)
        (self.protocol / "newtab.html").write_text("new tab", encoding="utf-8")
        (self.protocol / "license.html").write_bytes(b"license resource")
        defaults = self.servo / "components" / "default-resources" / "resources"
        defaults.mkdir(parents=True)
        (defaults / "badcert.html").write_text("certificate", encoding="utf-8")
        self.receipt = self.root / "build.json"
        self.receipt.write_text(
            json.dumps(
                {"servo": "4d4169d84", "sha256": hashlib.sha256(b"servo").hexdigest()}
            ),
            encoding="utf-8",
        )
        self.package = self.root / "output" / "servo"
        self.package.parent.mkdir()

    def test_stages_resources_manifest_and_reproducible_zip(self):
        stage(self.release, self.servo, self.package, "4d4169d84", self.receipt)
        manifest = json.loads(
            (self.package / "manifest.json").read_text(encoding="utf-8")
        )
        self.assertEqual(manifest["servo_revision"], "4d4169d84")
        self.assertEqual(
            manifest["build_receipt_sha256"],
            hashlib.sha256(self.receipt.read_bytes()).hexdigest(),
        )
        paths = {entry["path"] for entry in manifest["files"]}
        self.assertIn("servoshell.exe", paths)
        self.assertIn("msvcp140.dll", paths)
        self.assertIn("resources/resource_protocol/newtab.html", paths)
        self.assertIn("resources/named_resources/badcert.html", paths)
        license_gz = self.package / "resources/resource_protocol/license.html.gz"
        self.assertEqual(gzip.decompress(license_gz.read_bytes()), b"license resource")
        self.assertFalse(
            (self.package / "resources/resource_protocol/license.html").exists()
        )
        for entry in manifest["files"]:
            path = self.package / Path(entry["path"])
            self.assertEqual(path.stat().st_size, entry["size"])
            with path.open("rb") as source:
                self.assertEqual(
                    hashlib.file_digest(source, "sha256").hexdigest(), entry["sha256"]
                )

        first = self.root / "first.zip"
        second = self.root / "second.zip"
        archive(self.package, first)
        archive(self.package, second)
        self.assertEqual(first.read_bytes(), second.read_bytes())
        with ZipFile(first) as zipped:
            self.assertTrue(
                all(
                    info.date_time == (1980, 1, 1, 0, 0, 0)
                    for info in zipped.infolist()
                )
            )
            self.assertEqual(
                zipped.read("servo/resources/resource_protocol/license.html.gz"),
                license_gz.read_bytes(),
            )

    def test_existing_stage_is_preserved(self):
        self.package.mkdir()
        existing = self.package / "keep"
        existing.write_bytes(b"old")
        with self.assertRaises(FileExistsError):
            stage(self.release, self.servo, self.package, "revision", self.receipt)
        self.assertEqual(existing.read_bytes(), b"old")

    def test_missing_resource_source_leaves_no_partial_stage(self):
        with self.assertRaises(FileNotFoundError):
            stage(
                self.release,
                self.root / "missing",
                self.package,
                "revision",
                self.receipt,
            )
        self.assertFalse(self.package.exists())
        self.assertEqual(list(self.package.parent.iterdir()), [])

    def test_mismatched_build_receipt_leaves_no_stage(self):
        self.executable.write_bytes(b"changed")
        with self.assertRaisesRegex(ValueError, "does not match"):
            stage(self.release, self.servo, self.package, "4d4169d84", self.receipt)
        self.assertEqual(list(self.package.parent.iterdir()), [])
