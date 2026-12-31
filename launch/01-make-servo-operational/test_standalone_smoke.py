import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch
from urllib.parse import unquote

import standalone_smoke as smoke

VERSION = subprocess.CompletedProcess([], 0, "Version: Servo 0.9.0-4f8ce633c\n\n", "")


class StandaloneSmokeTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.exe = Path(folder.name, "servoshell.exe").resolve()
        self.exe.touch()
        self.runner = self.enterContext(patch.object(subprocess, "run"))
        self.enterContext(patch("builtins.print"))

    def test_offline_load(self):
        def fixture(command, **options):
            self.assertEqual(command[0], str(self.exe))
            self.assertEqual(options["timeout"], 30)
            if command[1:] == ["--version"]:
                return VERSION
            self.assertEqual(
                command[1:5], ["--headless", "--exit", "--hard-fail", "--multiprocess"]
            )
            self.assertEqual(len(command), 8)
            self.assertEqual(command[5], "--temporary-storage")
            self.profile = Path(command[6].removeprefix("--config-dir="))
            self.assertTrue(self.profile.is_dir())
            self.assertTrue(command[7].startswith("data:text/html,"))
            self.assertIn(
                "onload=\"console.log('VOLTEIA_SERVO_LOADED')\"", unquote(command[7])
            )
            return subprocess.CompletedProcess(command, 0, "VOLTEIA_SERVO_LOADED\n", "")

        self.runner.side_effect = fixture
        smoke.smoke(self.exe)
        self.assertFalse(self.profile.exists())

    def test_wrong_version_stops_before_load(self):
        self.runner.return_value = subprocess.CompletedProcess(
            [], 0, "Other browser", ""
        )
        with self.assertRaisesRegex(RuntimeError, "version"):
            smoke.smoke(self.exe)
        self.runner.assert_called_once()

    def test_failed_load(self):
        for code, out, err in [
            (0, "", ""),
            (1, smoke.MARKER, ""),
            (0, smoke.MARKER, "thread panicked"),
            (0, smoke.MARKER, "ERROR IPC was disabled"),
        ]:
            with self.subTest(code=code, err=err), self.assertRaises(RuntimeError):
                self.runner.side_effect = [
                    VERSION,
                    subprocess.CompletedProcess([], code, out, err),
                ]
                smoke.smoke(self.exe)

    def test_timeout_cleans_profile(self):
        self.runner.side_effect = [VERSION, subprocess.TimeoutExpired("fixture", 30)]
        with self.assertRaises(subprocess.TimeoutExpired):
            smoke.smoke(self.exe)
        command = self.runner.call_args.args[0]
        profile = next(arg for arg in command if arg.startswith("--config-dir="))
        self.assertFalse(Path(profile.removeprefix("--config-dir=")).exists())


if __name__ == "__main__":
    unittest.main()
