from pathlib import Path
import shutil
import tempfile
import tomllib
import unittest
from unittest.mock import call, patch

import prepare_startup_graph as probe


class PrepareStartupGraphTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.workspace = Path(self.temporary.name).resolve() / "workspace with spaces"
        self.workspace.mkdir()
        self.destination = self.workspace / "artifacts/new/startup-graph"
        files = {
            "Cargo.lock": b"version = 4\n",
            "scripts/servo.cmd": b"@echo fixture\n",
            "launch/00-baseline/windows_worker_startup.rs": b"fn main() {}\n",
            "launch/00-baseline/windows_appcontainer.cpp": b"// launcher\n",
            "launch/00-baseline/windows_ipc_broker.cpp": b"// broker\n",
            "servo/third_party/ipc-channel/Cargo.toml":
                b'[package]\nname = "ipc-channel"\nversion = "0.23.2"\n',
        }
        files.update({f"servo/{path}/Cargo.toml":
                      f'[package]\nname = "{name}"\nversion = "0.10.0"\n'.encode()
                      for name, path in probe.LOCAL_PACKAGES.items()})
        for name, content in files.items():
            path = self.workspace / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(content)

        def overlay(source, package, inherited, brokered):
            self.assertEqual((inherited, brokered), (True, True))
            shutil.copytree(source, package)

        self.overlay = self.enterContext(
            patch.object(probe, "prepare_ipc_package", side_effect=overlay))

    def test_manifest_paths_lock_and_build_recipe(self):
        self.assertEqual(probe.prepare(self.workspace, self.destination), self.destination)
        manifest = tomllib.loads((self.destination / "Cargo.toml").read_text(encoding="utf-8"))
        for name, source in probe.LOCAL_PACKAGES.items():
            dependency = manifest["dependencies"][name]
            self.assertEqual(dependency["version"], "=0.10.0")
            self.assertEqual((self.destination / dependency["path"]).resolve(),
                             self.workspace / "servo" / source)
        self.assertEqual(manifest["dependencies"]["ipc-channel"], "=0.23.2")
        self.assertEqual(manifest["features"]["default"], ["brokered-graph"])
        source = self.destination / manifest["bin"][0]["path"]
        self.assertEqual(source.resolve(), self.workspace / "launch/00-baseline/windows_worker_startup.rs")
        overlay = self.destination / manifest["patch"]["crates-io"]["ipc-channel"]["path"]
        self.assertTrue((overlay / "Cargo.toml").is_file())
        self.assertEqual((self.destination / "Cargo.lock").read_bytes(),
                         (self.workspace / "Cargo.lock").read_bytes())
        build = (self.destination / "build.cmd").read_text(encoding="utf-8")
        self.assertIn('for %%I in ("%~dp0..\\..\\..")', build)
        self.assertIn('pushd "%VOLTEIA_ROOT%" || exit /b 1', build)
        self.assertIn('fetch --offline --target x86_64-pc-windows-msvc --manifest-path "%~dp0Cargo.toml"', build)
        self.assertIn("--offline --locked --jobs 1", build)
        self.assertLess(build.index(" fetch "), build.index("clang-cl.exe /nologo"))
        self.assertLess(build.index("clang-cl.exe /nologo"), build.index(" rustc "))
        self.assertIn('/Fo"%~dp0launcher.obj"', build)
        self.assertIn('-C "link-arg=%~dp0broker.obj"', build)
        self.assertIn('set "RESULT=%errorlevel%"\npopd\nexit /b %RESULT%', build)
        self.assertNotIn(str(self.workspace), build)
        self.assertIn(b"\r\n", (self.destination / "build.cmd").read_bytes())
        self.assertIn("cargo::rerun-if-changed=launcher.obj",
                      (self.destination / "build.rs").read_text(encoding="utf-8"))

    def test_generated_paths_survive_workspace_move(self):
        probe.prepare(self.workspace, self.destination)
        moved = self.workspace.with_name("moved workspace")
        self.workspace.rename(moved)
        destination = moved / self.destination.relative_to(self.workspace)
        manifest = tomllib.loads((destination / "Cargo.toml").read_text(encoding="utf-8"))
        self.assertEqual((destination / manifest["dependencies"]["servo-fonts-traits"]["path"]).resolve(),
                         moved / "servo/components/shared/fonts")
        self.assertTrue((destination / manifest["bin"][0]["path"]).is_file())

    def test_existing_destination_is_untouched(self):
        self.destination.mkdir(parents=True)
        marker = self.destination / "Cargo.toml"
        marker.write_bytes(b"existing work")
        with self.assertRaises(FileExistsError):
            probe.prepare(self.workspace, self.destination)
        self.assertEqual(marker.read_bytes(), b"existing work")
        self.overlay.assert_not_called()

    def test_wrong_ipc_version_is_rejected_before_writing(self):
        source = self.workspace / "servo/third_party/ipc-channel/Cargo.toml"
        source.write_text('[package]\nname = "ipc-channel"\nversion = "0.24.0"\n', encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "pinned ipc-channel"):
            probe.prepare(self.workspace, self.destination)
        self.assertFalse(self.destination.parent.exists())
        self.overlay.assert_not_called()

    def test_windows_rename_recovers_after_permission_error(self):
        rename = Path.rename
        attempts = 0

        def transient(source, destination):
            nonlocal attempts
            attempts += 1
            if attempts == 1:
                raise PermissionError("temporary reader")
            return rename(source, destination)

        with patch.object(probe.sys, "platform", "win32"), \
                patch.object(Path, "rename", transient), \
                patch.object(probe.time, "sleep") as sleep:
            probe.prepare(self.workspace, self.destination)
        self.assertEqual(attempts, 2)
        sleep.assert_called_once_with(0.02)
        self.assertTrue((self.destination / "Cargo.toml").is_file())

    def test_windows_rename_exhaustion_cleans_stage(self):
        with patch.object(probe.sys, "platform", "win32"), \
                patch.object(Path, "rename", side_effect=PermissionError("reader held")) as rename, \
                patch.object(probe.time, "sleep") as sleep:
            with self.assertRaisesRegex(PermissionError, "reader held"):
                probe.prepare(self.workspace, self.destination)
        self.assertEqual(rename.call_count, 6)
        self.assertEqual(sleep.call_args_list, [call(value) for value in (0.02, 0.04, 0.08, 0.16, 0.32)])
        self.assertFalse(self.destination.exists())
        self.assertEqual(list(self.destination.parent.iterdir()), [])

    def test_other_platform_permission_error_is_not_retried(self):
        with patch.object(probe.sys, "platform", "linux"), \
                patch.object(Path, "rename", side_effect=PermissionError("denied")) as rename, \
                patch.object(probe.time, "sleep") as sleep:
            with self.assertRaisesRegex(PermissionError, "denied"):
                probe.prepare(self.workspace, self.destination)
        rename.assert_called_once()
        sleep.assert_not_called()
        self.assertFalse(self.destination.exists())

    def test_destination_created_during_retry_is_preserved(self):
        def create_destination(destination):
            destination.mkdir()
            (destination / "marker").write_bytes(b"other work")
            raise PermissionError("temporary reader")

        with patch.object(probe.sys, "platform", "win32"), \
                patch.object(Path, "rename", side_effect=create_destination) as rename, \
                patch.object(probe.time, "sleep"):
            with self.assertRaises(FileExistsError):
                probe.prepare(self.workspace, self.destination)
        rename.assert_called_once()
        self.assertEqual((self.destination / "marker").read_bytes(), b"other work")
        self.assertEqual(list(self.destination.parent.iterdir()), [self.destination])

    def test_missing_native_source_is_rejected_before_writing(self):
        (self.workspace / "launch/00-baseline/windows_ipc_broker.cpp").unlink()
        with self.assertRaises(FileNotFoundError):
            probe.prepare(self.workspace, self.destination)
        self.assertFalse(self.destination.parent.exists())
        self.overlay.assert_not_called()

    def test_overlay_failure_leaves_no_partial_probe(self):
        self.overlay.side_effect = ValueError("unexpected pinned backend")
        with self.assertRaisesRegex(ValueError, "unexpected pinned backend"):
            probe.prepare(self.workspace, self.destination)
        self.assertFalse(self.destination.exists())
        self.assertEqual(list(self.destination.parent.iterdir()), [])

    def test_cli_uses_workspace_as_the_destination_root(self):
        with patch.object(probe, "WORKSPACE", self.workspace), \
                patch("sys.argv", ["prepare_startup_graph.py", "artifacts/new/startup-graph"]), \
                patch("builtins.print"):
            probe.main()
        self.assertTrue((self.destination / "Cargo.toml").is_file())


if __name__ == "__main__":
    unittest.main()
