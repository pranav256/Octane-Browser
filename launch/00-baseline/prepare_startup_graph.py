"""Prepare the Windows startup graph probe without compiling or replacing files."""

import argparse
import json
import os
from pathlib import Path
import shutil
import sys
import tempfile
import time
import tomllib

from windows_ipc_namespace import prepare_ipc_package

WORKSPACE = Path(__file__).resolve().parents[2]
LOCAL_PACKAGES = {
    "servo": "components/servo",
    "servo-base": "components/shared/base",
    "servo-fonts-traits": "components/shared/fonts",
    "servo-constellation": "components/constellation",
    "servo-constellation-traits": "components/shared/constellation",
    "servo-net-traits": "components/shared/net",
    "servo-profile": "components/profile",
    "servo-script-traits": "components/shared/script",
    "servo-url": "components/url",
}


def prepare(workspace, destination):
    workspace, destination = workspace.resolve(), destination.resolve()
    if destination.exists():
        raise FileExistsError(f"Probe destination already exists: {destination}")
    source = workspace / "servo/third_party/ipc-channel"
    ipc = tomllib.loads((source / "Cargo.toml").read_text(encoding="utf-8"))
    if (ipc["package"]["name"], ipc["package"]["version"]) != ("ipc-channel", "0.23.2"):
        raise ValueError("Expected the pinned ipc-channel 0.23.2 source")
    required = ["Cargo.lock", "scripts/servo.cmd",
                "launch/00-baseline/windows_worker_startup.rs",
                "launch/00-baseline/windows_appcontainer.cpp",
                "launch/00-baseline/windows_ipc_broker.cpp"]
    required += [f"servo/{path}/Cargo.toml" for path in LOCAL_PACKAGES.values()]
    for name in required:
        if not (workspace / name).is_file():
            raise FileNotFoundError(workspace / name)

    def relative(path):
        return Path(os.path.relpath(workspace / path, destination)).as_posix()

    dependencies = "\n".join(
        f'{name} = {{ path = {json.dumps(relative("servo/" + path))}, version = "=0.10.0" }}'
        for name, path in LOCAL_PACKAGES.items()
    )
    manifest = f'''[package]
name = "octane-startup-graph-probe"
version = "0.0.0"
edition = "2024"

[workspace]
resolver = "3"

[[bin]]
name = "octane-startup-graph-probe"
path = {json.dumps(relative("launch/00-baseline/windows_worker_startup.rs"))}

[features]
default = ["brokered-graph"]
brokered-graph = []

[dependencies]
dpi = "0.1"
ipc-channel = "=0.23.2"
rustls = {{ version = "0.23", default-features = false, features = ["aws_lc_rs"] }}
{dependencies}
url = "2"
serde_json = "1"

[patch.crates-io]
ipc-channel = {{ path = "ipc-channel-shutdown-fixed" }}

[profile.dev]
debug = 0
incremental = false

[profile.dev.package.servo-script]
codegen-units = 16
'''
    root = relative(".").replace("/", "\\")
    build = rf'''@echo off
setlocal
for %%I in ("%~dp0{root}") do set "VOLTEIA_ROOT=%%~fI"
pushd "%VOLTEIA_ROOT%" || exit /b 1
if not defined VSINSTALLDIR call "C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat" >nul
if errorlevel 1 goto finished
if not defined VOLTEIA_LLVM if defined OCTANE_LLVM set "VOLTEIA_LLVM=%OCTANE_LLVM%"
if not defined VOLTEIA_LLVM set "VOLTEIA_LLVM=%VOLTEIA_ROOT%\.runtime\llvm\bin"
set "PATH=%VOLTEIA_LLVM%;%PATH%"
call scripts\servo.cmd fetch --offline --target x86_64-pc-windows-msvc --manifest-path "%~dp0Cargo.toml"
if errorlevel 1 goto finished
clang-cl.exe /nologo /std:c++20 /W4 /WX /EHsc /MD /DINHERITED_IPC_PROBE /DBROKERED_IPC_PROBE /c launch/00-baseline/windows_appcontainer.cpp /Fo"%~dp0launcher.obj"
if errorlevel 1 goto finished
clang-cl.exe /nologo /std:c++20 /W4 /WX /EHsc /MD /c launch/00-baseline/windows_ipc_broker.cpp /Fo"%~dp0broker.obj"
if errorlevel 1 goto finished
call scripts\servo.cmd rustc --manifest-path "%~dp0Cargo.toml" --offline --locked --jobs 1 --bin octane-startup-graph-probe -- -Dwarnings -C "link-arg=%~dp0launcher.obj" -C "link-arg=%~dp0broker.obj" -l userenv -l advapi32 -C link-arg=/DEBUG:NONE
:finished
set "RESULT=%errorlevel%"
popd
exit /b %RESULT%
'''
    destination.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="startup-graph-", dir=destination.parent) as folder:
        staged = Path(folder) / "probe"
        staged.mkdir()
        prepare_ipc_package(source, staged / "ipc-channel-shutdown-fixed", True, True)
        (staged / "Cargo.toml").write_text(manifest, encoding="utf-8")
        shutil.copyfile(workspace / "Cargo.lock", staged / "Cargo.lock")
        (staged / "build.rs").write_text(
            'fn main() {\n    println!("cargo::rerun-if-changed=launcher.obj");\n'
            '    println!("cargo::rerun-if-changed=broker.obj");\n}\n', encoding="utf-8")
        (staged / "build.cmd").write_text(build, encoding="utf-8", newline="\r\n")
        # Windows readers can briefly hold the completed overlay open.
        for delay in (0.02, 0.04, 0.08, 0.16, 0.32, None):
            if destination.exists():
                raise FileExistsError(f"Probe destination already exists: {destination}")
            try:
                staged.rename(destination)
                break
            except PermissionError:
                if sys.platform != "win32" or delay is None:
                    raise
                time.sleep(delay)
    return destination


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("destination", nargs="?", type=Path,
                        default=Path("artifacts/live-isolation-01/startup-graph"),
                        help="new probe directory, relative to the workspace")
    args = parser.parse_args()
    try:
        destination = prepare(WORKSPACE, WORKSPACE / args.destination)
    except (OSError, ValueError) as error:
        parser.exit(1, f"{error}\n")
    print(f"Prepared {destination}. Run its build.cmd to resolve offline and compile.")


if __name__ == "__main__":
    main()
