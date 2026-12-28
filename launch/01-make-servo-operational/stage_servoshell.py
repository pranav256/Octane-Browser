"""Stage a relocatable Windows Servo release with deterministic resources and ZIP."""

import argparse
import gzip
import hashlib
import json
import shutil
import tempfile
from pathlib import Path
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo


def sha256(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def stage(release, servo_root, destination, revision, receipt):
    if destination.exists():
        raise FileExistsError(f"Choose a new staging directory: {destination}")

    executable = release / "servoshell.exe"
    resources = servo_root / "resources"
    defaults = servo_root / "components" / "default-resources" / "resources"
    if (
        not executable.is_file()
        or not resources.is_dir()
        or not defaults.is_dir()
        or not receipt.is_file()
    ):
        raise FileNotFoundError("Servo executable or resource sources are missing")
    build = json.loads(receipt.read_text(encoding="utf-8"))
    if build["servo"] != revision or build["sha256"] != sha256(executable):
        raise ValueError("Release binary does not match its build receipt")

    destination.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=destination.parent) as temporary:
        package = Path(temporary) / "servo"
        package.mkdir()
        shutil.copyfile(executable, package / executable.name)
        for library in sorted(release.glob("*.dll")):
            shutil.copyfile(library, package / library.name)

        shutil.copytree(resources, package / "resources")
        shutil.copytree(defaults, package / "resources" / "named_resources")
        license_html = package / "resources" / "resource_protocol" / "license.html"
        with (
            license_html.open("rb") as source,
            gzip.GzipFile(
                str(license_html) + ".gz", "wb", compresslevel=9, mtime=0
            ) as compressed,
        ):
            shutil.copyfileobj(source, compressed)
        license_html.unlink()

        files = [
            {
                "path": path.relative_to(package).as_posix(),
                "size": path.stat().st_size,
                "sha256": sha256(path),
            }
            for path in sorted(package.rglob("*"))
            if path.is_file()
        ]
        (package / "manifest.json").write_text(
            json.dumps(
                {
                    "format_version": 1,
                    "servo_revision": revision,
                    "build_receipt": receipt.as_posix(),
                    "build_receipt_sha256": sha256(receipt),
                    "files": files,
                },
                indent=2,
            )
            + "\n",
            encoding="utf-8",
        )
        package.rename(destination)


def archive(package, output):
    if output.exists():
        raise FileExistsError(f"Choose a new archive path: {output}")
    output.parent.mkdir(parents=True, exist_ok=True)
    with ZipFile(output, "x", ZIP_DEFLATED, compresslevel=6) as zipped:
        for path in sorted(package.rglob("*")):
            if path.is_file():
                entry = ZipInfo(
                    "servo/" + path.relative_to(package).as_posix(),
                    (1980, 1, 1, 0, 0, 0),
                )
                entry.compress_type = ZIP_DEFLATED
                entry.create_system = 0
                entry.external_attr = 0
                with (
                    path.open("rb") as source,
                    zipped.open(entry, "w", force_zip64=True) as target,
                ):
                    shutil.copyfileobj(source, target)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "release",
        type=Path,
        help="Servo release directory containing servoshell.exe and DLLs",
    )
    parser.add_argument(
        "servo_root", type=Path, help="Root of the pinned Servo checkout"
    )
    parser.add_argument("destination", type=Path, help="New staging directory")
    parser.add_argument("archive", type=Path, help="New deterministic ZIP path")
    parser.add_argument("--revision", required=True)
    parser.add_argument("--receipt", type=Path, required=True)
    args = parser.parse_args()
    stage(args.release, args.servo_root, args.destination, args.revision, args.receipt)
    archive(args.destination, args.archive)
    print(
        f"{args.archive}: {args.archive.stat().st_size} bytes, SHA256 {sha256(args.archive)}"
    )
