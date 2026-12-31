"""Package the checked Gate 00 x64 form probes for a private Windows test."""

import argparse
import hashlib
import json
import re
import tempfile
from pathlib import Path
from zipfile import ZIP_DEFLATED, ZipFile

HERE = Path(__file__).resolve().parent
ARTIFACTS = HERE.parents[1] / "artifacts"
NATIVE = "volteia-entry-native.exe"
PROBE = "windows-form-probe.exe"
VERIFY = "verify-windows-form.ps1"


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def receipt(name):
    return json.loads((ARTIFACTS / name).read_text(encoding="utf-8-sig"))


def package(runtime, destination):
    staged = receipt("windows-crt-staged.json")
    native = receipt("windows-silent-parent-after.json")
    probe = receipt("windows-form-probe-build.json")
    if any(staged["cases"][case]["exit"] for case in ("form", "stale")) or any(
        step["exit"] for step in probe["commands"]
    ):
        raise ValueError("Form build or staging check failed")
    if staged["files"][NATIVE] != native["cases"]["form_link"]["binary_sha256"]:
        raise ValueError("Staged native probe differs from the tested build")
    (engine,) = (k for k in native["libs"] if k.startswith("libservo-"))
    if native["libs"][engine] != probe["sources"][engine]:
        raise ValueError("Probes were linked against different Servo builds")

    hashes = {k: v for k, v in staged["files"].items() if k.endswith(".dll")}
    hashes[NATIVE] = staged["files"][NATIVE]
    hashes[PROBE] = probe["sha256"]
    manifest = {
        "servo_rlib_sha256": native["libs"][engine],
        "files": [{"name": k, "sha256": v} for k, v in sorted(hashes.items())],
    }
    with tempfile.TemporaryDirectory(dir=destination.parent) as folder:
        archive = Path(folder) / destination.name
        with ZipFile(archive, "w", ZIP_DEFLATED, compresslevel=1) as kit:
            for name, expected in hashes.items():
                if not re.fullmatch(r"[a-zA-Z0-9_.+-]+[.](dll|exe)", name):
                    raise ValueError(f"Invalid runtime filename: {name}")
                source = (ARTIFACTS if name == PROBE else runtime) / name
                if sha256(source) != expected:
                    raise ValueError(f"Hash mismatch: {name}")
                kit.write(source, name)
            kit.write(HERE / VERIFY, VERIFY)
            kit.writestr("manifest.json", json.dumps(manifest, indent=2))
        archive.replace(destination)
    print(f"{destination.name}  SHA256 {sha256(destination)}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("runtime", type=Path, help="Checked Servo debug directory")
    args = parser.parse_args()
    package(args.runtime, ARTIFACTS / "windows-form-kit-x64.zip")
