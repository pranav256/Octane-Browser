"""Run from an x64 VS developer prompt: python windows_appcontainer.py <fork debug/deps/libipc_channel-*.rlib>.

Use the same Rust toolchain as the fork build. Exit 1 means the IPC round trip
failed, even if the separate inherited pipe and containment checks passed.
Use --channels instead of an rlib to test the standalone broker ID protocol.
Use --process-wait <fork debug/deps> [crossbeam_channel.rlib] [windows_sys.rlib]
to select child exits with a windows_sys build that includes Win32_System_Threading.
Use --preferences with the four --engine libraries followed by servo_config and
postcard rlibs, then native directories, to verify mapped options, preferences and icon bytes.
Use --relay or --provider <fork debug/deps> [servo_config.rlib] [servo_base.rlib]
for the local-channel relay or multiprocess broker provider, respectively.
Use --silent with the same libraries to hold a worker reply past its deadline.
Use --typed-channels with those libraries to route independent namespace replies by ID.
Use --endpoints with the --typed-channels libraries for post-launch pipe and
read-only mapping transfer from the parent into a measured child.
Use --startup with the --endpoints libraries followed by optional postcard,
embedder_traits, background_hang_monitor_api and servo_background_hang_monitor
rlibs for typed script startup and parent-owned monitor shutdown.
Use --startup-failure with all six --startup libraries followed by servo_constellation,
servo_constellation_traits and native library directories to test failure reporting.
Use --script-control with the same libraries plus script_traits before native
directories for live preference updates and script exit over the transferred pipes.
Use --live-engine with the four --engine libraries, then servo_base, servo_config,
postcard and crossbeam_channel for parent-owned title callbacks and native link activation.
Use --child-endpoints without libraries for child-created local pipes adopted by the parent.
Use --content-channel <ipc_channel.rlib> <servo_constellation.rlib> [native-lib-dir ...]
to isolate creation of Servo's initial typed channel, without starting a renderer.
Use --engine <servo.rlib> <dpi.rlib> <url.rlib> <rustls.rlib> [native-lib-dir ...]
to run a whole single-process engine in a child, independently of the IPC bootstrap.
Use --bootstrap with the same libraries to check which step fails without a parent.
Use --paint with the same libraries to stream two 1280x720 software frames and
check partial sender disconnects and stalls in normal and restricted children.
Use --paint-ack to check live frame acknowledgements, paused readers and missing or stale replies.
Pass exact hashed rlib paths when the build directory contains multiple versions.
"""

import csv
import hashlib
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


def run(*args: str | Path, timeout: int = 60) -> str:
    try:
        return subprocess.check_output(args, text=True, stderr=subprocess.STDOUT, timeout=timeout).strip()
    except subprocess.CalledProcessError as error:
        raise RuntimeError(error.output) from error


def main() -> int:
    source = Path(__file__).resolve()
    child_endpoints = sys.argv[1] == "--child-endpoints"
    live = sys.argv[1] == "--live-engine"
    engine = live or sys.argv[1] in ("--engine", "--paint", "--paint-ack", "--preferences", "--bootstrap")
    process_wait = sys.argv[1] == "--process-wait"
    control = sys.argv[1] == "--script-control"
    failure = control or sys.argv[1] == "--startup-failure"
    startup = failure or sys.argv[1] == "--startup"
    transfer = live or startup or sys.argv[1] == "--endpoints"
    channels = not live and (process_wait or transfer or sys.argv[1] in ("--channels", "--relay", "--provider", "--silent", "--typed-channels"))
    preferences = sys.argv[1] == "--preferences"
    if child_endpoints:
        probe = source.with_name("windows_child_endpoints.cpp")
    elif engine:
        probe = source.with_name("windows_live_engine.rs") if live else source.with_name("windows_preferences.rs") if preferences else source.with_suffix(".rs")
        deps = Path(sys.argv[2]).resolve(strict=True).parent
        dependencies = ["--cfg", "servo_engine", "-L", f"dependency={deps}", "-C", "link-arg=/DEBUG:NONE"]
        libraries = ("servo", "dpi", "url", "rustls")
        if preferences:
            libraries += ("servo_config", "postcard")
        if live:
            libraries += ("servo_base", "servo_config", "postcard", "crossbeam_channel")
        for index, name in enumerate(libraries, start=2):
            lib = Path(sys.argv[index]).resolve(strict=True)
            if lib.parent != deps or not lib.match(f"lib{name}-*.rlib"):
                raise ValueError(f"Expected a {name} rlib from {deps}")
            dependencies.extend(["--extern", f"{name}={lib}"])
        for folder in sys.argv[2 + len(libraries):]:
            dependencies.extend(["-L", f"native={Path(folder).resolve(strict=True)}"])
    elif channels:
        probe = source.with_name("windows_channels.rs")
        dependencies = []
        if sys.argv[1] != "--channels":
            deps = Path(sys.argv[2]).resolve(strict=True)
            dependencies = ["--cfg", "process_wait" if process_wait else "servo_relay", "-L", f"dependency={deps}"]
            if transfer:
                dependencies.extend(["--cfg", "endpoint_transfer"])
            if transfer or sys.argv[1] == "--typed-channels":
                dependencies.extend(["--cfg", "typed_channels"])
            if sys.argv[1] in ("--provider", "--silent"):
                dependencies.extend(["--cfg", "namespace_provider"])
            if sys.argv[1] == "--silent":
                dependencies.extend(["--cfg", "silent_broker"])
            libraries = ("crossbeam_channel", "windows_sys") if process_wait else ("servo_config", "servo_base")
            if startup:
                dependencies.extend(["--cfg", "startup_values"])
                libraries += ("postcard", "embedder_traits", "background_hang_monitor_api", "servo_background_hang_monitor")
            if failure:
                dependencies.extend(["--cfg", "startup_failure", "-C", "link-arg=/DEBUG:NONE"])
                libraries += ("servo_constellation", "servo_constellation_traits")
            if control:
                dependencies.extend(["--cfg", "script_control"])
                libraries += ("script_traits",)
            for index, name in enumerate(libraries, start=3):
                matches = list(deps.glob(f"lib{name}-*.rlib"))
                if len(sys.argv) > index:
                    lib = Path(sys.argv[index]).resolve(strict=True)
                elif len(matches) == 1:
                    lib = matches[0]
                else:
                    raise ValueError(f"Pass the exact {name} rlib from {deps}")
                if lib not in matches or not lib.is_file():
                    raise ValueError(f"Expected a {name} rlib from {deps}")
                print(lib.name, hashlib.sha256(lib.read_bytes()).hexdigest(), flush=True)
                dependencies.extend(["--extern", f"{name}={lib}"])
            if failure:
                for folder in sys.argv[3 + len(libraries):]:
                    dependencies.extend(["-L", f"native={Path(folder).resolve(strict=True)}"])
    else:
        probe = source.with_suffix(".rs")
        content = sys.argv[1] == "--content-channel"
        ipc = Path(sys.argv[2 if content else 1]).resolve(strict=True)
        if not ipc.match("libipc_channel-*.rlib"):
            raise ValueError("Pass the exact ipc-channel rlib from the Servo build")
        dependencies = ["-L", f"dependency={ipc.parent}", "--extern", f"ipc_channel={ipc}"]
        if content:
            constellation = Path(sys.argv[3]).resolve(strict=True)
            if constellation.parent != ipc.parent or not constellation.match("libservo_constellation-*.rlib"):
                raise ValueError("Pass the matching servo_constellation rlib from the same build")
            dependencies.extend(["--cfg", "content_channel", "--extern", f"servo_constellation={constellation}"])
            for folder in sys.argv[4:]:
                dependencies.extend(["-L", f"native={Path(folder).resolve(strict=True)}"])
    owner = next(csv.reader([run("whoami.exe", "/user", "/fo", "csv", "/nh")]))[1]
    if not owner.startswith("S-1-"):
        raise ValueError("Unexpected user SID")
    print(run("rustc", "-V"), probe.name if child_endpoints or channels or engine else ipc.name, flush=True)
    with tempfile.TemporaryDirectory(prefix="volteia-appcontainer-") as folder:
        root = Path(folder)
        obj = root / "launcher.obj"
        exe = root / "probe.exe"
        marker = root / "broker-marker.txt"
        marker.write_text("private fixture", encoding="utf-8")
        run("clang-cl.exe", "/nologo", "/std:c++20", "/W4", "/WX", "/EHsc", "/MD",
            *(["/DPROCESS_WAIT_PROBE"] if process_wait else []),
            *(["/DENDPOINT_TRANSFER_PROBE"] if transfer else []),
            *(["/DCHILD_ENDPOINT_PROBE"] if child_endpoints else []),
            "/c", source.with_suffix(".cpp"), f"/Fo{obj}")
        if child_endpoints:
            child_obj = root / "child.obj"
            run("clang-cl.exe", "/nologo", "/std:c++20", "/W4", "/WX", "/EHsc", "/MD",
                "/c", probe, f"/Fo{child_obj}")
            run("lld-link.exe", obj, child_obj, "userenv.lib", "advapi32.lib", f"/out:{exe}")
        else:
            run("rustc", "--edition=2024", "-Dwarnings", probe, *dependencies,
                "-C", "linker=lld-link.exe", "-C", f"link-arg={obj}",
                "-l", "userenv", "-l", "advapi32", "-o", exe, timeout=180 if engine or failure else 60)
        print("binary_sha256=" + hashlib.sha256(exe.read_bytes()).hexdigest(), flush=True)
        # Grant read/execute only on disposable runtime copies, never the build or marker.
        if engine and (dlls := list(deps.parent.glob("*.dll"))):
            for dll in dlls:
                shutil.copyfile(dll, root / dll.name)
            run("icacls.exe", root / "*.dll", "/grant:r", "*S-1-15-2-1:(RX)")
        run("icacls.exe", exe, "/grant:r", "*S-1-15-2-1:(RX)")
        run("icacls.exe", marker, "/grant:r", f"*{owner}:(F)", "/inheritance:r")
        args = [exe, "--channels", marker] if channels else [exe, marker]
        if sys.argv[1] in ("--paint", "--paint-ack", "--bootstrap"):
            args.append(sys.argv[1])
        return subprocess.run(args, cwd=root, timeout=50 if sys.argv[1] == "--paint-ack" else 30).returncode


if __name__ == "__main__":
    sys.exit(main())
