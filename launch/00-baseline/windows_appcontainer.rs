//! Compare inherited pipe endpoints with Servo's current sender-transfer bootstrap.
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::process::ExitCode;
use std::time::Duration;

use ipc_channel::ipc::{self, IpcOneShotServer, IpcSender};

unsafe extern "C" {
    fn launch_child(path: *const u16, endpoint: *const u16, sandboxed: bool) -> i32;
    fn check_child(parent: u32, path: *const u16, pipe: usize, reply: usize) -> i32;
    fn test_pipe(local: bool) -> u32;
}

fn wide(value: &OsStr) -> Vec<u16> {
    value.encode_wide().chain([0]).collect()
}

fn child(args: &[std::ffi::OsString]) -> u8 {
    let parent = args[1].to_str().unwrap().parse().unwrap();
    let marker = wide(&args[2]);
    let pipe = args[3].to_str().unwrap().parse().unwrap();
    let reply = args[4].to_str().unwrap().parse().unwrap();
    let sandboxed = args[0] == "--sandbox-child";
    // SAFETY: the marker lives through the call; each inherited endpoint is consumed once.
    let permissions = unsafe { check_child(parent, marker.as_ptr(), pipe, reply) };
    let expected = if sandboxed { 20 } else { 10 };
    if permissions != expected {
        return 1;
    }
    // SAFETY: each test owns its process-local pipe handles and takes no pointers.
    let (normal, local) = unsafe { (test_pipe(false), test_pipe(true)) };
    if local != 0 || (!sandboxed && normal != 0) {
        return 2;
    }
    let Ok((sender, receiver)) = ipc::channel::<u8>() else {
        return if normal == 5 { 34 } else { 30 };
    };
    let Ok(bootstrap) = IpcSender::connect(args[5].to_str().unwrap().to_owned()) else {
        return 31;
    };
    if bootstrap.send(sender).is_err() {
        return 32;
    }
    if !matches!(receiver.try_recv_timeout(Duration::from_secs(2)), Ok(42)) {
        return 33;
    }
    0
}

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() == 6 && (args[0] == "--child" || args[0] == "--sandbox-child") {
        return ExitCode::from(child(&args));
    }
    assert_eq!(args.len(), 1, "expected the private marker path");
    let marker = wide(&args[0]);
    for sandboxed in [false, true] {
        let (server, name) = IpcOneShotServer::<IpcSender<u8>>::new().unwrap();
        let endpoint = wide(OsStr::new(&name));
        // accept() has no timeout. The parent exits after the bounded child wait, even on failure.
        std::thread::spawn(move || {
            if let Ok((_, reply)) = server.accept() {
                let _ = reply.send(42);
            }
        });
        // SAFETY: both UTF-16 strings are NUL-terminated and live until the child exits.
        let code = unsafe { launch_child(marker.as_ptr(), endpoint.as_ptr(), sandboxed) };
        let stage = match code {
            0 => "round_trip_complete",
            30 => "create_channel_failed",
            31 => "connect_failed",
            32 => "send_channel_failed",
            33 => "receive_failed",
            34 => "create_channel_failed ordinary_pipe=access_denied",
            _ => "fixture_failed",
        };
        println!("sandboxed={sandboxed} ipc={stage}");
        if matches!(code, 0 | 30..=34) {
            println!("inherited_round_trip=ok marker_and_broker_checks=ok local_pipe=ok");
        }
        if code != 0 {
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}
