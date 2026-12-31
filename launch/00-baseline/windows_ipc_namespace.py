"""Compare the pinned IPC backend with one disposable LOCAL namespace edit.

Pass the ipc-channel rlib, its exact source directory, the matching
servo_constellation rlib and native library directories from the same Servo build.
Prefix the arguments with --inherited to test an inherited parent pipe endpoint.
Use --brokered for typed endpoint, mapping and fragmented-message probes.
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


def exercise(exe: Path, marker: Path, mode: str) -> int:
    with subprocess.Popen([exe, marker, mode], cwd=exe.parent) as process:
        try:
            # Brokered fault cases each retain their native five-second deadline.
            return process.wait(timeout=120 if mode == "brokered" else 20)
        except subprocess.TimeoutExpired:
            subprocess.run(["taskkill.exe", "/PID", str(process.pid), "/T", "/F"],
                           check=True, capture_output=True, timeout=10)
            process.wait(timeout=10)
            raise


def prepare_ipc_package(source: Path, package: Path, inherited: bool, brokered: bool) -> None:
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
        if let Some(value) = name.strip_prefix("volteia-inherited:") {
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
            entry = b"        assert!(data.len() <= u32::MAX as usize);"
            hook = '''
        extern "C" { fn capture_ipc_destination(pipe: usize) -> bool; }
        if !unsafe { capture_ipc_destination(self.handle.as_raw().0 as usize) } {
            return Err(WinError::from_thread().into());
        }
'''
            if modified.count(entry) != 1:
                raise ValueError("Expected one pinned sender size assertion")
            modified = modified.replace(entry, entry + hook.replace("\n", newline.decode()).encode())
            entry = b'            "receive_message is only valid before this OsIpcReceiver was added to a Set"' + newline + b"        );"
            hook = '''
        extern "C" { fn bind_ipc_runtime_receiver(receiver: usize) -> bool; }
        if !unsafe { bind_ipc_runtime_receiver(reader.handle.as_raw().0 as usize) } {
            return Err(WinError::from_thread().into());
        }
'''
            if modified.count(entry) != 1:
                raise ValueError("Expected one pinned ordinary receive assertion")
            modified = modified.replace(entry, entry + hook.replace("\n", newline.decode()).encode())
            entry = b"            let raw_handle = OpenProcess(PROCESS_DUP_HANDLE, false, server_pid)?;"
            hook = '''            extern "C" { fn ipc_export_target(pipe: usize, parent: u32) -> bool; }
            if ipc_export_target(self.handle.as_raw().0 as usize, server_pid) {
                return Ok((WinHandle { handle: HANDLE(-2isize as _), remote: true }, server_pid));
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
            let remote = WinHandle { handle: HANDLE(remote as _), remote: true };
            drop(WinHandle { handle: remote.handle, remote: true });
            return Ok(remote);
        }

'''
            if modified.count(entry) != 1:
                raise ValueError("Expected one pinned duplication function")
            modified = modified.replace(entry, hook.replace("\n", newline.decode()).encode() + entry)
            entry = b"            if self.is_valid() {"
            if modified.count(entry) != 1:
                raise ValueError("Expected one pinned handle destructor")
            modified = modified.replace(entry, b"            if self.is_valid() && !self.remote {")
            edits = [
                ("struct WinHandle {\n    handle: HANDLE,\n}",
                 "struct WinHandle {\n    handle: HANDLE,\n    remote: bool,\n}", 1),
                ("            handle: INVALID_HANDLE_VALUE,",
                 "            handle: INVALID_HANDLE_VALUE,\n            remote: false,", 2),
                ("        WinHandle { handle }", "        WinHandle { handle, remote: false }", 1),
                ("        WinHandle::new(self.take_raw())",
                 "        WinHandle { handle: self.take_raw(), remote: self.remote }", 1),
                ("                    if err == ERROR_IO_PENDING.to_hresult() {\n                        Ok(())",
                 '''                    if err == ERROR_IO_PENDING.to_hresult() {
                        extern "C" { fn observe_ipc_pending_read(receiver: usize, overlapped: usize, buffered: usize); }
                        let pending = self.r#async.as_ref().unwrap().alias();
                        observe_ipc_pending_read(pending.handle.as_raw().0 as usize,
                            std::ptr::addr_of!(pending.ov.0.deref().0) as usize, buf_len);
                        Ok(())''', 1),
                ("        self.read_buf = async_data.buf;\n\n        match io_result {",
                 '''        self.read_buf = async_data.buf;
        extern "C" { fn observe_ipc_read_completion(receiver: usize, overlapped: usize, aborted: bool); }
        observe_ipc_read_completion(self.handle.as_raw().0 as usize,
            std::ptr::addr_of!(ov.0.deref().0) as usize,
            io_result.as_ref().err().is_some_and(|error|
                error.code() == windows::Win32::Foundation::ERROR_OPERATION_ABORTED.to_hresult()));

        match io_result {''', 1),
                ("            write_buf(&self.handle, &full_message, AtomicMode::Atomic)?;\n        }",
                 '''            extern "C" { fn start_ipc_partial_write(pipe: usize) -> bool; }
            if unsafe { start_ipc_partial_write(self.handle.as_raw().0 as usize) } {
                write_buf(&self.handle, &full_message[..4], AtomicMode::Atomic)?;
                thread::sleep(Duration::from_secs(6));
                return Err(WinIpcError::ChannelClosed);
            }
            write_buf(&self.handle, &full_message, AtomicMode::Atomic)?;
        }''', 1),
            ]
            for old_text, new_text, count in edits:
                old_text = old_text.replace("\n", newline.decode()).encode()
                new_text = new_text.replace("\n", newline.decode()).encode()
                if modified.count(old_text) != count:
                    raise ValueError("Expected pinned Windows backend hook")
                modified = modified.replace(old_text, new_text)
            entry = b"        let receiver = self.receiver;"
            hook = '''        extern "C" { fn bind_ipc_receipt(receiver: usize) -> bool; }
        if !unsafe { bind_ipc_receipt(self.receiver.reader.borrow().handle.as_raw().0 as usize) } {
            return Err(WinError::from_thread().into());
        }
'''
            if modified.count(entry) != 1:
                raise ValueError("Expected one pinned one-shot accept")
            modified = modified.replace(entry, hook.replace("\n", newline.decode()).encode() + entry)
            entry = b"    fn recover_handles(&mut self) -> Result<(), WinError> {"
            hook = '''    fn recover_handles(&mut self, receiver: usize) -> Result<(), WinError> {
                extern "C" {
                    fn claim_ipc_exports(receiver: usize, target: u32, tickets: *mut usize,
                        operations: *const u32, lengths: *const u64, count: usize) -> i32;
                }
                let mut tickets: Vec<usize> = self.channel_handles.iter().map(|&h| h as usize).collect();
                let mut operations = vec![3u32; tickets.len()];
                let mut lengths = vec![0u64; tickets.len()];
                for &(handle, length) in &self.shmem_handles {
                    tickets.push(handle as usize); operations.push(2); lengths.push(length);
                }
                if let Some((handle, length)) = self.big_data_receiver_handle {
                    tickets.push(handle as usize); operations.push(3); lengths.push(length);
                }
                let claim = unsafe { claim_ipc_exports(receiver, self.target_process_id,
                    tickets.as_mut_ptr(), operations.as_ptr(), lengths.as_ptr(), tickets.len()) };
                if claim < 0 {
                    return Err(WinError::from_thread().into());
                }
                if claim > 0 {
                    let mut owned = tickets.into_iter();
                    for handle in &mut self.channel_handles { *handle = owned.next().unwrap() as isize; }
                    for (handle, _) in &mut self.shmem_handles { *handle = owned.next().unwrap() as isize; }
                    if let Some((handle, _)) = &mut self.big_data_receiver_handle {
                        *handle = owned.next().unwrap() as isize;
                    }
                    return Ok(());
                }
'''
            if modified.count(entry) != 1:
                raise ValueError("Expected one pinned out-of-band handle adoption")
            modified = modified.replace(entry, hook.replace("\n", newline.decode()).encode().rstrip(b"\r\n"))
            start = b"    fn oob_data(&self) -> Option<OutOfBandMessage> {"
            end = b"    fn size(&self) -> usize {"
            if modified.count(start) != 1 or modified.count(end) != 1:
                raise ValueError("Expected one pinned OOB parser")
            parser = '''    fn oob_data(&self, receiver: usize) -> Result<Option<OutOfBandMessage>, WinError> {
        if self.oob_len == 0 { return Ok(None); }
        let mut oob = postcard::from_bytes::<OutOfBandMessage>(self.oob_bytes())
            .map_err(|_| WinError::new(HRESULT(0x8007000du32 as i32), "Invalid OOB data"))?;
        oob.recover_handles(receiver)?;
        Ok(Some(oob))
    }

'''
            a, b = modified.index(start), modified.index(end)
            modified = modified[:a] + parser.replace("\n", newline.decode()).encode() + modified[b:]
            entry = b"message.oob_data()"
            if modified.count(entry) != 1:
                raise ValueError("Expected one pinned OOB recovery caller")
            modified = modified.replace(entry, b"message.oob_data(self.handle.as_raw().0 as usize)?")
    backend.write_bytes(modified)
    print("backend_original_sha256=" + hashlib.sha256(original).hexdigest(), flush=True)
    print("backend_local_sha256=" + hashlib.sha256(backend.read_bytes()).hexdigest(), flush=True)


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
    with tempfile.TemporaryDirectory(prefix="volteia-ipc-namespace-") as folder:
        root = Path(folder)
        package = root / "ipc-channel"
        prepare_ipc_package(source, package, inherited, brokered)
        local = root / "libipc_channel_local.rlib"
        print(run("rustc", "-V"), flush=True)
        print(run("rustc", "--crate-name", "ipc_channel", "--crate-type=rlib", "--edition=2021",
                  package / "src/lib.rs", "--cfg", 'feature="default"', "-L", f"dependency={deps}",
                  *dependencies, "-C", "metadata=volteia_local_namespace", "-o", local), flush=True)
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
            result = exercise(exe, marker, mode)
            if result:
                return result
    return 0


if __name__ == "__main__":
    sys.exit(main())
