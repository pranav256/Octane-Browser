"""Run from an x64 VS developer prompt: python windows_appcontainer.py <fork debug/deps/libipc_channel-*.rlib>.

Use the same Rust toolchain as the fork build. Exit 1 means the IPC round trip
failed, even if the separate inherited pipe and containment checks passed.
"""

import csv
import hashlib
from pathlib import Path
import subprocess
import sys
import tempfile


def run(*args: str | Path) -> str:
    return subprocess.check_output(args, text=True, timeout=60).strip()


def main() -> int:
    source = Path(__file__).resolve()
    ipc = Path(sys.argv[1]).resolve(strict=True)
    if not ipc.match("libipc_channel-*.rlib"):
        raise ValueError("Pass the exact ipc-channel rlib from the Servo build")
    owner = next(csv.reader([run("whoami.exe", "/user", "/fo", "csv", "/nh")]))[1]
    if not owner.startswith("S-1-"):
        raise ValueError("Unexpected user SID")
    print(run("rustc", "-V"), ipc.name, flush=True)
    with tempfile.TemporaryDirectory(prefix="octane-appcontainer-") as folder:
        root = Path(folder)
        obj = root / "launcher.obj"
        exe = root / "probe.exe"
        marker = root / "broker-marker.txt"
        marker.write_text("private fixture", encoding="utf-8")
        run("clang-cl.exe", "/nologo", "/std:c++20", "/W4", "/WX", "/EHsc", "/MD",
            "/c", source.with_suffix(".cpp"), f"/Fo{obj}")
        run("rustc", "--edition=2024", "-Dwarnings", source.with_suffix(".rs"),
            "-L", f"dependency={ipc.parent}", "--extern", f"ipc_channel={ipc}",
            "-C", "linker=lld-link.exe", "-C", f"link-arg={obj}",
            "-l", "userenv", "-l", "advapi32", "-o", exe)
        print("binary_sha256=" + hashlib.sha256(exe.read_bytes()).hexdigest(), flush=True)
        # Only the disposable executable is readable by the container, not the marker.
        run("icacls.exe", exe, "/grant:r", "*S-1-15-2-1:(RX)")
        run("icacls.exe", marker, "/grant:r", f"*{owner}:(F)", "/inheritance:r")
        return subprocess.run([exe, marker], cwd=root, timeout=30).returncode


if __name__ == "__main__":
    sys.exit(main())
