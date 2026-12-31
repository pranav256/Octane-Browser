"""Stage the Windows x64 Volteia executable with its app-local MSVC runtime."""

import argparse
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path


def stage(exe, crt, destination, readobj):
    if destination.exists():
        raise FileExistsError(f"Choose a new staging directory: {destination}")
    with tempfile.TemporaryDirectory(dir=destination.parent) as temp:
        folder = Path(temp) / "Volteia"
        folder.mkdir()
        binary = folder / "volteia-browser.exe"
        shutil.copyfile(exe, binary)
        for name in ("msvcp140.dll", "vcruntime140.dll", "vcruntime140_1.dll"):
            shutil.copyfile(crt / name, folder / name)
        checker = Path(__file__).with_name("windows_runtime.py")
        subprocess.run(
            [sys.executable, checker, binary, "--readobj", readobj], check=True
        )
        folder.rename(destination)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("exe", type=Path)
    parser.add_argument(
        "crt", type=Path, help="Visual Studio x64 Microsoft.VC*.CRT directory"
    )
    parser.add_argument("destination", type=Path, help="New local directory")
    parser.add_argument("--readobj", default="llvm-readobj")
    args = parser.parse_args()
    stage(args.exe, args.crt, args.destination, args.readobj)
