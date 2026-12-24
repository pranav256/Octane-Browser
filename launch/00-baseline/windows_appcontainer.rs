//! Compare Servo's IPC bootstrap and a whole single-process engine under AppContainer.
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::process::ExitCode;
#[cfg(not(any(content_channel, servo_engine)))]
use std::time::Duration;

#[cfg(not(servo_engine))]
use ipc_channel::ipc;
#[cfg(not(any(content_channel, servo_engine)))]
use ipc_channel::ipc::{IpcOneShotServer, IpcSender};

#[cfg(servo_engine)]
#[allow(dead_code)] // The standalone multiprocess probe has its own entry point.
mod native_accessibility;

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
    // The parent requires check_child's pipe reply, even if Servo exits early with code 0.
    #[cfg(servo_engine)]
    match args[5].to_str().unwrap() {
        "engine" => native_accessibility::verify_stale_link(false),
        "form" => native_accessibility::verify_text_entry(false),
        _ => panic!("unknown engine fixture"),
    }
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
    #[cfg(content_channel)]
    {
        // The first operation in run_content_process, before connecting to the parent.
        return match ipc::channel::<servo_constellation::UnprivilegedContent>() {
            Ok(_) => 0,
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => 35,
            // The Windows binding can surface E_ACCESSDENIED instead of Win32 error 5.
            Err(error) if error.raw_os_error() == Some(0x80070005_u32 as i32) => 36,
            Err(_) => 30,
        };
    }
    #[cfg(servo_engine)]
    return 0;
    #[cfg(not(any(content_channel, servo_engine)))]
    bootstrap(args, normal)
}

#[cfg(not(any(content_channel, servo_engine)))]
fn bootstrap(args: &[std::ffi::OsString], normal: u32) -> u8 {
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
    #[cfg(servo_engine)]
    let cases = [
        ("engine", false),
        ("engine", true),
        ("form", false),
        ("form", true),
    ];
    #[cfg(not(servo_engine))]
    let cases = [("ipc", false), ("ipc", true)];
    for (_case, sandboxed) in cases {
        #[cfg(not(any(content_channel, servo_engine)))]
        let (server, name) = IpcOneShotServer::<IpcSender<u8>>::new().unwrap();
        #[cfg(servo_engine)]
        let name = _case;
        #[cfg(content_channel)]
        let name = "create-only";
        let endpoint = wide(OsStr::new(&name));
        // accept() has no timeout. The parent exits after the bounded child wait, even on failure.
        #[cfg(not(any(content_channel, servo_engine)))]
        std::thread::spawn(move || {
            if let Ok((_, reply)) = server.accept() {
                let _ = reply.send(42);
            }
        });
        // SAFETY: both UTF-16 strings are NUL-terminated and live until the child exits.
        let code = unsafe { launch_child(marker.as_ptr(), endpoint.as_ptr(), sandboxed) };
        let stage = match code {
            #[cfg(content_channel)]
            0 => "unprivileged_content_channel_created",
            #[cfg(servo_engine)]
            0 if name == "form" => "single_process_servo_offline_form_confirmed_and_dropped",
            #[cfg(servo_engine)]
            0 => "single_process_servo_stale_rejected_fresh_confirmed_and_dropped",
            #[cfg(not(any(content_channel, servo_engine)))]
            0 => "round_trip_complete",
            30 => "create_channel_failed",
            31 => "connect_failed",
            32 => "send_channel_failed",
            33 => "receive_failed",
            34 => "create_channel_failed ordinary_pipe=access_denied",
            35 => "unprivileged_content_channel_failed permission_denied",
            36 => "unprivileged_content_channel_failed hresult=0x80070005",
            _ => "fixture_failed",
        };
        println!("sandboxed={sandboxed} ipc={stage}");
        if matches!(code, 0 | 30..=36) {
            println!("inherited_round_trip=ok marker_and_broker_checks=ok local_pipe=ok");
        }
        if code != 0 {
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}
