"""Compare the pinned IPC backend with one disposable LOCAL namespace edit.

Pass the ipc-channel rlib, its exact source directory, the matching
servo_constellation rlib and native library directories from the same Servo build.
Prefix the arguments with --inherited to test an inherited parent pipe endpoint.
Use --brokered for parent-adopted sender and mapping probes without parent-process access.
"""

import csv
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import tomllib

from windows_appcontainer import run


def main() -> int:
    brokered = sys.argv[1:2] == ["--brokered"]
    inherited = brokered or sys.argv[1:2] == ["--inherited"]
    if inherited:
        del sys.argv[1]
    ipc, source, constellation = (Path(value).resolve(strict=True) for value in sys.argv[1:4])
    manifest = tomllib.loads((source / "Cargo.toml").read_text(encoding="utf-8"))
    if manifest["package"]["name"] != "ipc-channel" or manifest["package"]["version"] != "0.23.2":
        raise ValueError("Pass the pinned ipc-channel 0.23.2 source")
    if not ipc.match("libipc_channel-*.rlib") or constellation.parent != ipc.parent or not constellation.match("libservo_constellation-*.rlib"):
        raise ValueError("Pass matching IPC and constellation libraries from one build")
    deps = ipc.parent
    fingerprints = deps.parent / ".fingerprint"
    fingerprint = fingerprints / ("ipc-channel-" + ipc.stem.rsplit("-", 1)[1])
    metadata = json.loads((fingerprint / "lib-ipc_channel.json").read_text(encoding="utf-8"))
    if json.loads(metadata["features"]) != ["default"]:
        raise ValueError("This experiment requires the recorded default IPC feature set")
    dependencies = []
    for _, name, _, wanted in metadata["deps"]:
        matches = []
        for folder in fingerprints.iterdir():
            identity = folder / ("lib-" + name)
            library = deps / ("lib" + name + "-" + folder.name.rsplit("-", 1)[1] + ".rlib")
            if (identity.is_file() and library.is_file()
                    and identity.read_text(encoding="utf-8").strip() == wanted.to_bytes(8, "little").hex()):
                matches.append(library)
        if len(matches) != 1:
            raise ValueError(f"Expected one recorded {name} dependency, found {matches}")
        library = matches[0]
        print(library.name, hashlib.sha256(library.read_bytes()).hexdigest(), flush=True)
        dependencies.extend(["--extern", f"{name}={library}"])
    fixture = Path(__file__).with_suffix(".rs")
    launcher = fixture.with_name("windows_appcontainer.cpp")
    owner = next(csv.reader([run("whoami.exe", "/user", "/fo", "csv", "/nh")]))[1]
    if not owner.startswith("S-1-"):
        raise ValueError("Unexpected user SID")
    with tempfile.TemporaryDirectory(prefix="octane-ipc-namespace-") as folder:
        root = Path(folder)
        package = root / "ipc-channel"
        shutil.copytree(source, package)
        backend = package / "src/platform/windows/mod.rs"
        original = backend.read_bytes()
        old = json.dumps(r'\\.\pipe\rust-ipc-{}')
        new = json.dumps(r'\\.\pipe\LOCAL\rust-ipc-{}')
        old, new = old.encode(), new.encode()
        if original.count(old) != 1:
            raise ValueError("Expected exactly the pinned Windows pipe namespace")
        modified = original.replace(old, new)
        if inherited:
            newline = b"\r\n" if b"\r\n" in original else b"\n"
            entry = b"    pub fn connect(name: String) -> Result<OsIpcSender, WinError> {" + newline
            hook = '''
        // Test-only adoption of one identity-checked inherited endpoint.
        if let Some(value) = name.strip_prefix("octane-inherited:") {
            let (handle, parent) = value.split_once(':').unwrap_or(("", ""));
            extern "C" { fn take_inherited_ipc(handle: usize, parent: u32) -> usize; }
            let handle = unsafe { take_inherited_ipc(handle.parse().unwrap_or(0), parent.parse().unwrap_or(0)) };
            if handle == 0 { return Err(WinError::from_thread()); }
            return Ok(Self::from_handle(WinHandle::new(HANDLE(handle as _))));
        }
'''
            if modified.count(entry) != 1:
                raise ValueError("Expected exactly one pinned sender connect entry")
            modified = modified.replace(entry, entry + hook.replace("\n", newline.decode()).encode())
            if brokered:
                entry = b"            let raw_handle = OpenProcess(PROCESS_DUP_HANDLE, false, server_pid)?;"
                hook = '''            extern "C" { fn ipc_export_target(pipe: usize, parent: u32) -> bool; }
            if ipc_export_target(self.handle.as_raw().0 as usize, server_pid) {
                return Ok((WinHandle::new(HANDLE(-2isize as _)), server_pid));
            }

'''
                if modified.count(entry) != 1:
                    raise ValueError("Expected one pinned remote process lookup")
                modified = modified.replace(entry, hook.replace("\n", newline.decode()).encode() + entry)
                entry = b"        let mut new_handle: HANDLE = INVALID_HANDLE_VALUE;"
                hook = '''        // Test-only broker marker, distinct from the current-process pseudo-handle.
        if other_process.as_raw().0 as isize == -2 {
            extern "C" { fn export_ipc_handle(handle: usize, flags: u32) -> usize; }
            let remote = export_ipc_handle(handle.as_raw().0 as usize, flags.0);
            if remote == 0 { return Err(WinError::from_thread()); }
            return Ok(WinHandle::new(HANDLE(remote as _)));
        }

'''
                if modified.count(entry) != 1:
                    raise ValueError("Expected one pinned duplication function")
                modified = modified.replace(entry, hook.replace("\n", newline.decode()).encode() + entry)
                entry = b"            if self.is_valid() {"
                if modified.count(entry) != 1:
                    raise ValueError("Expected one pinned handle destructor")
                modified = modified.replace(entry, b"            if self.is_valid() && self.handle.0 as isize != -2 {")
        backend.write_bytes(modified)
        print("backend_original_sha256=" + hashlib.sha256(original).hexdigest(), flush=True)
        print("backend_local_sha256=" + hashlib.sha256(backend.read_bytes()).hexdigest(), flush=True)
        local = root / "libipc_channel_local.rlib"
        print(run("rustc", "-V"), flush=True)
        print(run("rustc", "--crate-name", "ipc_channel", "--crate-type=rlib", "--edition=2021",
                  package / "src/lib.rs", "--cfg", 'feature="default"', "-L", f"dependency={deps}",
                  *dependencies, "-C", "metadata=octane_local_namespace", "-o", local), flush=True)
        obj = root / "launcher.obj"
        run("clang-cl.exe", "/nologo", "/std:c++20", "/W4", "/WX", "/EHsc", "/MD",
            *(["/DINHERITED_IPC_PROBE"] if inherited else []),
            *(["/DBROKERED_IPC_PROBE"] if brokered else []),
            "/c", launcher, f"/Fo{obj}")
        broker_object = []
        if brokered:
            broker = root / "broker.obj"
            run("clang-cl.exe", "/nologo", "/std:c++20", "/W4", "/WX", "/EHsc", "/MD",
                "/c", fixture.with_name("windows_ipc_broker.cpp"), f"/Fo{broker}")
            broker_object = ["-C", f"link-arg={broker}"]
        marker = root / "private.txt"
        marker.write_text("private namespace fixture", encoding="utf-8")
        run("icacls.exe", marker, "/grant:r", f"*{owner}:(F)", "/inheritance:r")
        native = [arg for value in sys.argv[4:] for arg in ("-L", f"native={Path(value).resolve(strict=True)}")]
        modes = [("global", ipc), ("local", local)]
        if inherited:
            modes.append(("inherited", local))
        if brokered:
            modes.append(("brokered", local))
        for mode, library in modes:
            exe = root / (mode + ".exe")
            run("rustc", "--edition=2024", "-Dwarnings", fixture, "-L", f"dependency={deps}",
                *(["--cfg", "inherited_bootstrap"] if inherited else []),
                *(["--cfg", "brokered_bootstrap"] if brokered else []),
                "--extern", f"ipc_channel={library}", "--extern", f"servo_constellation={constellation}",
                *native, "-C", "linker=lld-link.exe", "-C", "link-arg=/DEBUG:NONE",
                "-C", f"link-arg={obj}", *broker_object, "-l", "userenv", "-l", "advapi32", "-o", exe, timeout=180)
            run("icacls.exe", exe, "/grant:r", "*S-1-15-2-1:(RX)")
            print(mode, "binary_sha256=" + hashlib.sha256(exe.read_bytes()).hexdigest(), flush=True)
            result = subprocess.run([exe, marker, mode], cwd=root, timeout=20)
            if result.returncode:
                return result.returncode
    return 0


if __name__ == "__main__":
    sys.exit(main())
