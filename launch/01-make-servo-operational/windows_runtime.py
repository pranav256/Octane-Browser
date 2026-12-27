"""Check app-local MSVC imports without resolving DLLs through the host PATH."""

import argparse
from pathlib import Path
import subprocess


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--readobj", default="llvm-readobj")
    args = parser.parse_args()
    dlls = list(args.binary.parent.glob("*.dll"))
    output = subprocess.check_output(
        [args.readobj, "--coff-imports", args.binary, *dlls], encoding="utf-8"
    )
    imports = {
        line.strip().removeprefix("name: ")
        for line in output.lower().splitlines()
        if line.strip().startswith(("name: vcruntime", "name: msvcp", "name: concrt"))
    }
    if not imports:
        raise SystemExit("No MSVC imports found. Check the binary and llvm-readobj output.")
    missing = imports - {dll.name.lower() for dll in dlls}
    if missing:
        raise SystemExit(f"Missing app-local runtime: {', '.join(sorted(missing))}")
    print(f"{args.binary.name} and {len(dlls)} DLLs: {', '.join(sorted(imports))}")


if __name__ == "__main__":
    main()
