"""Validate a returned Windows form receipt against the local kit run offline."""

import argparse
import json
import re
from datetime import datetime
from pathlib import Path

KIT = Path(__file__).resolve().parents[2] / "artifacts/windows-form-kit-run.json"


def require(condition, field):
    if not condition:
        raise ValueError(f"invalid {field}")


def unique_object(pairs):
    obj = dict(pairs)
    require(len(obj) == len(pairs), "duplicate JSON key")
    return obj


def load(path):
    with path.open("rb") as stream:
        data = stream.read(65537)
    require(len(data) <= 65536, "record size")
    return json.loads(data.decode("utf-8-sig"), object_pairs_hook=unique_object)


def zero(value):
    return type(value) is int and value == 0


def outputs(receipt, manifest, entry):
    require(
        type(receipt) is dict
        and set(receipt)
        == {
            "passed",
            "started",
            "finished",
            "windows",
            "architecture",
            "manifest",
            "checks",
        },
        "receipt fields",
    )
    require(receipt["passed"] is True, "passed")
    require(receipt["manifest"] in (manifest.lower(), manifest.upper()), "manifest")
    require(receipt["architecture"] == "X64", "architecture")
    windows = receipt["windows"]
    require(
        isinstance(windows, str)
        and re.fullmatch(r"10\.0\.[1-9][0-9]{3,4}\.[0-9]+", windows),
        "Windows version",
    )
    for key in ("started", "finished"):
        stamp = receipt[key]
        pattern = (
            r"[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}\.[0-9]{7}\+00:00"
        )
        require(isinstance(stamp, str) and re.fullmatch(pattern, stamp), key)
        datetime.fromisoformat(stamp[:19])
    # Fixed-width UTC preserves the seventh fractional digit from .NET.
    require(receipt["started"] < receipt["finished"], "time order")
    checks = receipt["checks"]
    require(type(checks) is list and len(checks) == 3, "check count")
    result = []
    for check, name in zip(
        checks, [entry] * 2 + ["windows-form-probe.exe"]
    ):
        require(
            type(check) is dict and set(check) == {"name", "exit", "output"},
            "check fields",
        )
        require(check["name"] == name and zero(check["exit"]), f"{name} or exit status")
        require(isinstance(check["output"], str) and check["output"], "output")
        result.append(check["output"].replace("\r\n", "\n"))
    return result


def validate(receipt, kit):
    manifest = kit["manifest"]
    require(re.fullmatch("[0-9a-fA-F]{64}", manifest), "kit manifest")
    run = kit["verified"]
    require(zero(run["exit"]) and zero(run["leftovers"]), "kit run")
    entry = run["receipt"]["checks"][0]["name"]
    require(entry in ("volteia-entry-native.exe", "octane-entry-native.exe"), "kit entry")
    expected = outputs(run["receipt"], manifest, entry)
    actual = outputs(receipt, manifest, entry)
    lines = actual[2].split("\n")
    for line in (
        "container_expected=0 container_observed=0 token_measured=1 child_exit=0",
        "container_expected=1 container_observed=1 token_measured=1 child_exit=0",
        "profile_cleanup=0x00000000",
    ):
        require(lines.count(line) == 2, "token or cleanup count")
    require(actual == expected, "workflow output")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("receipt", type=Path)
    args = parser.parse_args()
    try:
        validate(load(args.receipt), load(KIT))
    except (OSError, ValueError, KeyError, TypeError, RecursionError) as error:
        parser.exit(1, f"Receipt rejected: {error}\n")
    print("Receipt matches the kit. Host cleanliness and provenance remain unverified.")
