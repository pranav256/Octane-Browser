//! Separate process-local IPC from the parent bootstrap under each measured token.
use std::ffi::{OsStr, OsString};
use std::os::windows::ffi::OsStrExt;
use std::process::ExitCode;
use std::time::Duration;

use ipc_channel::IpcError;
use ipc_channel::ipc::{self, IpcOneShotServer, IpcSender, IpcSharedMemory};

unsafe extern "C" {
    fn check_child(parent: u32, path: *const u16, pipe: usize, reply: usize) -> i32;
    fn launch_child(path: *const u16, endpoint: *const u16, sandboxed: bool) -> i32;
}

fn wide(value: &OsStr) -> Vec<u16> {
    value.encode_wide().chain(Some(0)).collect()
}

fn child(args: &[OsString]) -> u8 {
    let sandboxed = args[0] == "--sandbox-child";
    let parent = args[1].to_str().unwrap().parse().unwrap();
    let marker = wide(&args[2]);
    let pipe = args[3].to_str().unwrap().parse().unwrap();
    let reply = args[4].to_str().unwrap().parse().unwrap();
    // SAFETY: the launcher owns these handles and supplies a live NUL-terminated marker path.
    let permissions = unsafe { check_child(parent, marker.as_ptr(), pipe, reply) };
    assert_eq!(permissions, if sandboxed { 20 } else { 10 });
    let initial = ipc::channel::<servo_constellation::UnprivilegedContent>();
    match initial {
        Ok(channel) => drop(channel),
        Err(error) if error.raw_os_error() == Some(0x80070005_u32 as i32) => return 36,
        Err(error) => panic!("initial content channel: {error}"),
    }
    const BYTES: usize = 262_529;
    let (sender, receiver) = ipc::channel::<(Vec<u8>, IpcSender<u8>, IpcSharedMemory)>().unwrap();
    let (reply, replied) = ipc::channel::<u8>().unwrap();
    let memory = IpcSharedMemory::from_bytes(b"namespace mapping");
    let sending = std::thread::spawn(move || sender.send((vec![71; BYTES], reply, memory)));
    let (data, reply, memory) = receiver.try_recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(data, vec![71; BYTES]);
    assert_eq!(&*memory, b"namespace mapping");
    reply.send(42).unwrap();
    assert_eq!(
        replied.try_recv_timeout(Duration::from_secs(1)).unwrap(),
        42
    );
    sending.join().unwrap().unwrap();
    println!(
        "ipc_namespace={} process_local=true content_channel=true sender=true shared_memory=true fragmented_bytes={BYTES}",
        args[5].to_str().unwrap()
    );
    let bootstrap = match IpcSender::<IpcSender<u8>>::connect(args[6].to_str().unwrap().to_owned())
    {
        Ok(sender) => sender,
        Err(error) if denied(&error) => {
            println!("parent_bootstrap=connect_denied error={error:?}");
            return 37;
        }
        Err(error) => panic!("parent bootstrap connect: {error:?}"),
    };
    let (reply, receiver) = ipc::channel::<u8>().unwrap();
    match bootstrap.send(reply) {
        Ok(()) => (),
        Err(IpcError::Io(error)) if denied(&error) => {
            println!("parent_bootstrap=send_denied error={error:?}");
            return 38;
        }
        Err(IpcError::Io(error)) if error.raw_os_error() == Some(0x80070218_u32 as i32) => {
            println!("parent_bootstrap=unconnected_pipe error={error:?}");
            return 39;
        }
        Err(error) => panic!("parent bootstrap send: {error:?}"),
    }
    assert_eq!(
        receiver.try_recv_timeout(Duration::from_secs(1)).unwrap(),
        42
    );
    println!("parent_bootstrap=verified");
    0
}

fn denied(error: &std::io::Error) -> bool {
    matches!(error.raw_os_error(), Some(5) | Some(-2147024891))
}

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() == 7 && (args[0] == "--child" || args[0] == "--sandbox-child") {
        return ExitCode::from(child(&args));
    }
    assert_eq!(args.len(), 2);
    assert!(args[1] == "global" || args[1] == "local");
    let marker = wide(&args[0]);
    for sandboxed in [false, true] {
        let (server, name) = IpcOneShotServer::<IpcSender<u8>>::new().unwrap();
        let (notify, reported) = std::sync::mpsc::channel();
        // accept() has no timeout. This isolated probe bounds children and never joins this thread.
        std::thread::spawn(move || {
            if let Ok((_, reply)) = server.accept() {
                let _ = notify.send(reply.send(42).is_ok());
            }
        });
        let endpoint = wide(OsStr::new(&format!("{} {name}", args[1].to_string_lossy())));
        // SAFETY: both borrowed UTF-16 strings remain live until the bounded child wait ends.
        let code = unsafe { launch_child(marker.as_ptr(), endpoint.as_ptr(), sandboxed) };
        let expected = if sandboxed {
            if args[1] == "global" { 36 } else { 39 }
        } else {
            0
        };
        assert_eq!(
            code,
            expected,
            "{} sandboxed={sandboxed}",
            args[1].to_string_lossy()
        );
        if code == 0 {
            assert!(reported.recv_timeout(Duration::from_secs(1)).unwrap());
        } else {
            assert!(reported.try_recv().is_err());
        }
    }
    ExitCode::SUCCESS
}
