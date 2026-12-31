import hashlib
import unittest
from io import BytesIO
from zipfile import ZipFile

from check_volteia_release import TOOLS, load, validate


def digest(data):
    return hashlib.sha256(data).hexdigest()


def package(files):
    stream = BytesIO()
    with ZipFile(stream, "w") as archive:
        for name, content in files.items():
            archive.writestr(name, content)
    return stream.getvalue()


class ReleaseReceiptTests(unittest.TestCase):
    def setUp(self):
        self.files = {
            "volteia-browser.exe": b"app",
            "msvcp140.dll": b"cpp",
            "vcruntime140.dll": b"runtime",
            "vcruntime140_1.dll": b"runtime1",
        }
        self.archive = package(self.files)
        hashes = {name: digest(content) for name, content in self.files.items()}
        self.stage = {
            "file_hashes": hashes,
            "binary_sha256": hashes["volteia-browser.exe"],
            "zip_sha256": digest(self.archive),
            "version": "Volteia 0.1.0 (Servo checkout test)",
        }
        self.receipt = {
            "schema": 1,
            "environment": "DisposableClean",
            "run_id": "run-01",
            "windows_version": "10.0.26100.0",
            "architecture": "AMD64",
            "archive_sha256": digest(self.archive),
            "files": hashes.copy(),
            "version": self.stage["version"],
            "tools": TOOLS.copy(),
            "profile_created": False,
            "version_exit": 0,
            "mcp_exit": 0,
            "runner_sha256": digest(b"runner"),
            "completed_utc": "2026-12-28T16:00:00.1234567Z",
        }

    def check(self, **kwargs):
        validate(
            self.receipt,
            self.stage,
            BytesIO(self.archive),
            BytesIO(b"runner"),
            "run-01",
            **kwargs,
        )

    def test_development_requires_explicit_mode(self):
        self.check()
        self.receipt["environment"] = "Development"
        with self.assertRaisesRegex(ValueError, "environment"):
            self.check()
        self.check(mode="Development")

    def test_historical_package_identity(self):
        self.files["octane-browser.exe"] = self.files.pop("volteia-browser.exe")
        self.archive = package(self.files)
        self.stage["file_hashes"] = {
            name: digest(content) for name, content in self.files.items()
        }
        self.stage["zip_sha256"] = digest(self.archive)
        self.stage["version"] = "Octane 0.1.0 (Servo checkout test)"
        self.receipt.update(
            files=self.stage["file_hashes"].copy(),
            archive_sha256=self.stage["zip_sha256"],
            version=self.stage["version"],
        )
        self.check()

    def test_stage_executable_names(self):
        for name in ("octane-browser.exe", "unknown.exe"):
            with self.subTest(name=name):
                self.stage["file_hashes"][name] = digest(b"app")
                with self.assertRaisesRegex(ValueError, "stage files"):
                    self.check()
                del self.stage["file_hashes"][name]
        self.stage["file_hashes"]["unknown.exe"] = self.stage["file_hashes"].pop(
            "volteia-browser.exe"
        )
        with self.assertRaisesRegex(ValueError, "stage files"):
            self.check()

    def test_stage_binary_hash(self):
        self.stage["binary_sha256"] = digest(b"different")
        with self.assertRaisesRegex(ValueError, "staged binary"):
            self.check()

    def test_changed_fields(self):
        mutations = {
            "schema": [True, 1.0, 2],
            "run_id": ["run-02", ""],
            "windows_version": [10, "10..0", "Windows 11"],
            "architecture": ["ARM64"],
            "archive_sha256": [digest(b"other")],
            "runner_sha256": [digest(b"old runner")],
            "version": [self.stage["version"] + " "],
            "tools": [
                TOOLS[:-1],
                TOOLS[::-1],
                TOOLS[:-1] + [TOOLS[0]],
                TOOLS + ["extra"],
            ],
            "profile_created": [0, True],
            "version_exit": [False, 1],
            "mcp_exit": [0.0, 1],
            "completed_utc": ["2026-02-30T00:00:00Z", "2026-12-28T16:00:00+00:00"],
            "files": [
                {},
                self.receipt["files"] | {"extra.dll": digest(b"extra")},
                self.receipt["files"] | {"msvcp140.dll": digest(b"different")},
            ],
        }
        for field, values in mutations.items():
            original = self.receipt[field]
            for value in values:
                with (
                    self.subTest(field=field, value=value),
                    self.assertRaises(ValueError),
                ):
                    self.receipt[field] = value
                    self.check()
            self.receipt[field] = original

    def test_missing_and_extra_fields(self):
        self.receipt["clean_proven"] = True
        with self.assertRaisesRegex(ValueError, "fields"):
            self.check()
        del self.receipt["clean_proven"], self.receipt["mcp_exit"]
        with self.assertRaisesRegex(ValueError, "fields"):
            self.check()

    def test_local_zip_and_member_bindings(self):
        self.archive += b"changed"
        with self.assertRaisesRegex(ValueError, "local release ZIP"):
            self.check()
        for changes, error in [
            ({"other.dll": b"extra"}, "ZIP names"),
            ({"msvcp140.dll": b"changed"}, "msvcp140.dll"),
        ]:
            self.archive = package(self.files | changes)
            self.stage["zip_sha256"] = self.receipt["archive_sha256"] = digest(
                self.archive
            )
            with self.subTest(error=error), self.assertRaisesRegex(ValueError, error):
                self.check()

    def test_json_input(self):
        self.assertEqual(load(BytesIO(b'\xef\xbb\xbf{"schema":1}')), {"schema": 1})
        for data in [b"[]", b'{"files":{"x":1,"x":2}}', b" " * 65536 + b"{}"]:
            with self.assertRaises(ValueError):
                load(BytesIO(data))


if __name__ == "__main__":
    unittest.main()
