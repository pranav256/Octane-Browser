"""Stage the media-enabled Windows build with the audited standalone runtime."""

import argparse
import os
import shutil
import subprocess
import tempfile
from pathlib import Path
from zipfile import ZipFile

from stage_servoshell import sha256

# The reviewed Windows x64 runtime from production-servo-package-08.json.
RUNTIME_SHA256 = "29eb15ab29faa0dbf6d7eac748e33aea72c66be9e894bfe01004f83a52d87d88"


def stage(exe, runtime, destination):
    if destination.exists():
        raise FileExistsError(destination)
    if sha256(runtime) != RUNTIME_SHA256:
        raise ValueError("Expected the audited Servo 4d4169d84 Windows archive")
    with tempfile.TemporaryDirectory(dir=destination.parent) as temporary:
        folder = Path(temporary) / "Octane"
        folder.mkdir()
        binary = folder / "octane-browser.exe"
        shutil.copyfile(exe, binary)
        with ZipFile(runtime) as archive:
            for item in archive.infolist():
                path = Path(item.filename)
                if path.parent == Path("servo") and path.suffix.lower() == ".dll":
                    with (
                        archive.open(item) as source,
                        (folder / path.name).open("xb") as target,
                    ):
                        shutil.copyfileobj(source, target)
        system = os.environ["SystemRoot"]
        result = subprocess.run(
            [binary, "--version"],
            cwd=folder,
            env={**os.environ, "PATH": system + "\\System32;" + system},
            check=True,
            capture_output=True,
            text=True,
            timeout=15,
        )
        if (
            "Servo checkout 4d4169d84d9ca1c19f6b915b41fc451aa44b5dda"
            not in result.stdout
        ):
            raise ValueError("Octane and the pinned Servo runtime do not match")
        imports = subprocess.check_output(
            ["llvm-readobj", "--coff-imports", binary], text=True
        )
        if "gstreamer-1.0-0.dll" not in imports.lower():
            raise ValueError("This Octane build does not import GStreamer")
        folder.rename(destination)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("exe", type=Path)
    parser.add_argument("runtime", type=Path)
    parser.add_argument("destination", type=Path)
    args = parser.parse_args()
    stage(args.exe, args.runtime, args.destination.resolve())
