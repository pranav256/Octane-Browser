"""Check a Windows Volteia receipt offline against the local release and runner."""

import argparse
import hashlib
import json
import re
from datetime import datetime
from pathlib import Path, PureWindowsPath
from zipfile import BadZipFile, ZipFile

HERE = Path(__file__).resolve().parent
STAGE = HERE.parents[1] / "artifacts/production-app-release-stage-02.json"
RUNNER = HERE / "run_volteia_release.ps1"
MODES = ("DisposableClean", "Development")
FILES = {"volteia-browser.exe", "msvcp140.dll", "vcruntime140.dll", "vcruntime140_1.dll"}
LEGACY_FILES = FILES - {"volteia-browser.exe"} | {"octane-browser.exe"}
# src/agent.rs::tools for the staged release.
TOOLS = [
    "browser_tabs",
    "browser_read",
    "browser_switch_tab",
    "browser_navigate",
    "browser_new_tab",
    "browser_click",
    "browser_fill",
    "browser_select",
    "browser_scroll",
    "browser_wait",
    "browser_close_tab",
]


def require(condition, field):
    if not condition:
        raise ValueError(f"invalid {field}")


def unique_object(pairs):
    obj = dict(pairs)
    require(len(obj) == len(pairs), "duplicate JSON key")
    return obj


def load(stream):
    data = stream.read(65537)
    require(len(data) <= 65536, "record size")
    obj = json.loads(data.decode("utf-8-sig"), object_pairs_hook=unique_object)
    require(isinstance(obj, dict), "JSON object")
    return obj


def sha256(stream):
    return hashlib.file_digest(stream, "sha256").hexdigest()


def validate(receipt, stage, archive, runner, run_id, mode="DisposableClean"):
    require(
        mode in MODES and isinstance(run_id, str) and run_id.strip(), "run parameters"
    )
    files = stage["file_hashes"]
    require(
        isinstance(files, dict) and files.keys() in (FILES, LEGACY_FILES), "stage files"
    )
    binary = "volteia-browser.exe" if "volteia-browser.exe" in files else "octane-browser.exe"
    require(files[binary] == stage["binary_sha256"], "staged binary")
    require(sha256(archive) == stage["zip_sha256"], "local release ZIP")
    archive.seek(0)
    with ZipFile(archive) as package:
        require(sorted(package.namelist()) == sorted(files), "ZIP names")
        for name, digest in files.items():
            with package.open(name) as member:
                require(sha256(member) == digest, name)

    expected = {
        "schema": 1,
        "environment": mode,
        "run_id": run_id,
        "architecture": "AMD64",
        "archive_sha256": stage["zip_sha256"],
        "files": files,
        "version": stage["version"],
        "tools": TOOLS,
        "profile_created": False,
        "version_exit": 0,
        "mcp_exit": 0,
        "runner_sha256": sha256(runner),
    }
    require(
        receipt.keys() == expected.keys() | {"windows_version", "completed_utc"},
        "fields",
    )
    for key, value in expected.items():
        actual = receipt[key]
        require(type(actual) is type(value) and actual == value, key)
    version = receipt["windows_version"]
    require(
        isinstance(version, str) and re.fullmatch(r"[0-9]+(?:\.[0-9]+)*", version),
        "windows_version",
    )
    completed = receipt["completed_utc"]
    require(
        isinstance(completed, str)
        and re.fullmatch(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?Z", completed),
        "completed_utc",
    )
    datetime.fromisoformat(completed)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("receipt", type=Path)
    parser.add_argument("--run-id", required=True)
    parser.add_argument("--mode", choices=MODES, default="DisposableClean")
    args = parser.parse_args()
    try:
        with STAGE.open("rb") as stream:
            stage = load(stream)
        with args.receipt.open("rb") as stream:
            receipt = load(stream)
        path = STAGE.parent / PureWindowsPath(stage["zip"]).name
        with path.open("rb") as archive, RUNNER.open("rb") as runner:
            validate(receipt, stage, archive, runner, args.run_id, args.mode)
    except (
        OSError,
        ValueError,
        KeyError,
        TypeError,
        RecursionError,
        BadZipFile,
    ) as error:
        parser.exit(1, f"Receipt rejected: {error}\n")
    print(
        f"Receipt matches. {args.mode} is operator-declared; host provenance is unverified."
    )
