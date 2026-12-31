"""Check standalone Servo with an offline page and a fresh profile."""

import argparse
import re
import subprocess
import sys
import tempfile
from pathlib import Path
from urllib.parse import quote

MARKER = "VOLTEIA_SERVO_LOADED"
PAGE = "data:text/html," + quote(
    f"<!doctype html><title>Volteia</title><body onload=\"console.log('{MARKER}')\">Control"
)


def run(exe, *args):
    result = subprocess.run(
        [str(exe), *args],
        cwd=exe.parent,
        timeout=30,
        capture_output=True,
        check=False,
        encoding="utf-8",
        errors="replace",
    )
    output = result.stdout + "\n" + result.stderr
    if result.returncode or re.search(
        r"\b(error|fatal|panic(?:ked)?|crash(?:ed)?)\b", output, re.IGNORECASE
    ):
        raise RuntimeError(f"{args[0]}: exit {result.returncode}: {output.strip()}")
    if result.stderr:
        print(result.stderr, file=sys.stderr, end="")
    return result.stdout.strip()


def smoke(exe):
    exe = exe.resolve(strict=True)
    version = run(exe, "--version")
    if not re.fullmatch(r"Version: Servo \d+\.\d+\.\d+\S*", version):
        raise RuntimeError(f"Unexpected Servo version: {version!r}")
    print(version)
    with tempfile.TemporaryDirectory(prefix="volteia-servo-") as profile:
        output = run(
            exe,
            "--headless",
            "--exit",
            "--hard-fail",
            "--multiprocess",
            "--temporary-storage",
            f"--config-dir={profile}",
            PAGE,
        )
        if MARKER not in output.splitlines():
            raise RuntimeError(f"Missing page load marker: {output!r}")
    print("Offline page loaded and Servo exited with --multiprocess requested.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("exe", type=Path, help="Path to servoshell.exe")
    try:
        smoke(parser.parse_args().exe)
    except (OSError, RuntimeError, subprocess.TimeoutExpired) as error:
        parser.exit(1, f"Standalone smoke failed: {error}\n")
