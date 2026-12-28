//! Exercise broker-owned logical channels over two pre-created AppContainer pipes.
mod windows_frame;
#[cfg(any(namespace_provider, typed_channels))]
#[cfg_attr(typed_channels, allow(dead_code))] // The typed installer shares only the frame deadline.
mod windows_namespace_pipe;
#[cfg(process_wait)]
mod windows_process_wait;
#[cfg(all(servo_relay, not(typed_channels)))]
mod windows_relay;
#[cfg(startup_values)]
mod windows_startup;
#[cfg(typed_channels)]
mod windows_typed_channels;
use std::ffi::OsStr;
use std::fs::File;
#[cfg(not(namespace_provider))]
use std::io::{Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::FromRawHandle;
use std::process::ExitCode;
use windows_frame::{FRAME, MAX, OK, frame};
#[cfg(all(servo_relay, not(typed_channels)))]
use windows_relay::{broker, exercise};
#[cfg(typed_channels)]
use windows_typed_channels::exercise;

const UNKNOWN: u8 = 1;
#[cfg(not(servo_relay))]
const CLOSED: u8 = 2;
const TOO_LARGE: u8 = 3;
const BAD_ID: u8 = 4;

unsafe extern "C" {
    fn create_channel_pipes(
        child_rx: *mut isize,
        child_tx: *mut isize,
        parent_tx: *mut isize,
        parent_rx: *mut isize,
    ) -> i32;
    fn launch_channel_child(path: *const u16, rx: isize, tx: isize, sandboxed: bool) -> i32;
    #[cfg(endpoint_transfer)]
    fn receive_endpoints(pipe: usize, rx: *mut usize, tx: *mut usize) -> bool;
    #[cfg(endpoint_transfer)]
    fn reject_duplicate_endpoint(path: *const u16, sandboxed: bool) -> i32;
    fn check_child(parent: u32, path: *const u16, pipe: usize, reply: usize) -> i32;
    fn test_pipe(local: bool) -> u32;
}

fn wide(value: &OsStr) -> Vec<u16> {
    value.encode_wide().chain([0]).collect()
}

#[cfg(servo_relay)]
fn initialize() {
    servo_config::opts::initialize_options(servo_config::opts::Opts {
        multiprocess: true,
        ..Default::default()
    });
}

#[cfg(not(servo_relay))]
fn broker(mut input: File, mut output: File) -> Result<(), String> {
    let mut channels = std::collections::HashSet::new();
    let mut next_id = 1u32;
    loop {
        let mut request = [0; FRAME];
        input.read_exact(&mut request).map_err(|e| e.to_string())?;
        let op = request[0];
        let id = u32::from_le_bytes(request[1..5].try_into().unwrap());
        let len = u32::from_le_bytes(request[5..9].try_into().unwrap()) as usize;
        let mut response = [0; FRAME];
        let status = match op {
            1 if len == 0 && id == 0 => {
                if next_id == 0 {
                    BAD_ID
                } else {
                    response[1..5].copy_from_slice(&next_id.to_le_bytes());
                    channels.insert(next_id);
                    next_id += 1;
                    OK
                }
            }
            2 if len <= MAX => match channels.contains(&id) {
                false => UNKNOWN,
                true => {
                    response[9..9 + len].copy_from_slice(&request[9..9 + len]);
                    response[5..9].copy_from_slice(&(len as u32).to_le_bytes());
                    OK
                }
            },
            2 => TOO_LARGE,
            3 if len == 0 => {
                if channels.remove(&id) {
                    CLOSED
                } else {
                    UNKNOWN
                }
            }
            255 if id == 0 && len == 0 => {
                response[0] = OK;
                output.write_all(&response).map_err(|e| e.to_string())?;
                return Ok(());
            }
            _ => BAD_ID,
        };
        response[0] = status;
        output.write_all(&response).map_err(|e| e.to_string())?;
    }
}

#[cfg(not(namespace_provider))]
fn request(
    input: &mut File,
    output: &mut File,
    op: u8,
    id: u32,
    bytes: &[u8],
    claimed_len: usize,
) -> [u8; FRAME] {
    let mut request = frame(op, id, bytes);
    request[5..9].copy_from_slice(&(claimed_len as u32).to_le_bytes());
    input.write_all(&request).unwrap();
    let mut response = [0; FRAME];
    output.read_exact(&mut response).unwrap();
    response
}

fn child(args: &[std::ffi::OsString]) -> u8 {
    let parent = args[1].to_str().unwrap().parse().unwrap();
    let marker = wide(&args[2]);
    let pipe = args[3].to_str().unwrap().parse().unwrap();
    let reply = args[4].to_str().unwrap().parse().unwrap();
    // In transfer mode check_child leaves the control reader for receive_endpoints.
    let sandboxed = args[0] == "--sandbox-child";
    let expected_permissions = if sandboxed { 20 } else { 10 };
    let permissions = unsafe { check_child(parent, marker.as_ptr(), pipe, reply) };
    if permissions != expected_permissions {
        eprintln!("permissions={permissions} expected={expected_permissions}");
        return 11;
    }
    // SAFETY: test_pipe owns its process-local probe handles and returns only a Win32 status.
    let (normal, local) = unsafe { (test_pipe(false), test_pipe(true)) };
    if local != 0 || (!sandboxed && normal != 0) {
        return 12;
    }
    #[cfg(endpoint_transfer)]
    let (rx, tx) = {
        assert!(args[5] == "brokered" && (args[6] == "brokered" || args[6] == "malformed"));
        let (mut rx, mut tx) = (0, 0);
        // SAFETY: the control reader is consumed once. Only the parent writes
        // this pipe, and the outputs are initialized on success.
        if !unsafe { receive_endpoints(pipe, &mut rx, &mut tx) } {
            return 13;
        }
        (rx, tx)
    };
    #[cfg(not(endpoint_transfer))]
    let (rx, tx) = (
        args[5].to_str().unwrap().parse::<usize>().unwrap(),
        args[6].to_str().unwrap().parse::<usize>().unwrap(),
    );
    // SAFETY: the two distinct, owned pipe ends are each adopted once.
    let (input, output) = unsafe {
        (
            File::from_raw_handle(tx as _),
            File::from_raw_handle(rx as _),
        )
    };
    exercise(input, output)
}

#[cfg(not(servo_relay))]
fn exercise(mut input: File, mut output: File) -> u8 {
    let a = request(&mut input, &mut output, 1, 0, &[], 0);
    let first = u32::from_le_bytes(a[1..5].try_into().unwrap());
    if a[0] != OK || first == 0 {
        return 1;
    }
    let payload: Vec<_> = (0..MAX).map(|i| (i * 37 + i / 7) as u8).collect();
    let sent = request(&mut input, &mut output, 2, first, &payload, payload.len());
    if sent[0] != OK
        || u32::from_le_bytes(sent[5..9].try_into().unwrap()) as usize != MAX
        || sent[9..] != payload
    {
        return 2;
    }
    let oversized = request(&mut input, &mut output, 2, first, &[], MAX + 1);
    if oversized[0] != TOO_LARGE {
        return 3;
    }
    let still_open = request(&mut input, &mut output, 2, first, b"bounded", 7);
    if still_open[0] != OK || &still_open[9..16] != b"bounded" {
        return 4;
    }
    if request(&mut input, &mut output, 3, first, &[], 0)[0] != CLOSED {
        return 5;
    }
    if request(&mut input, &mut output, 2, first, b"replay", 6)[0] != UNKNOWN {
        return 6;
    }
    let b = request(&mut input, &mut output, 1, 0, &[], 0);
    let second = u32::from_le_bytes(b[1..5].try_into().unwrap());
    if b[0] != OK || second <= first {
        return 7;
    }
    if request(&mut input, &mut output, 2, first, b"stale", 5)[0] != UNKNOWN {
        return 8;
    }
    if request(&mut input, &mut output, 2, u32::MAX, b"unknown", 7)[0] != UNKNOWN {
        return 9;
    }
    let separate = request(&mut input, &mut output, 2, second, b"separate", 8);
    if separate[0] != OK || &separate[9..17] != b"separate" {
        return 10;
    }
    if request(&mut input, &mut output, 3, second, &[], 0)[0] != CLOSED {
        return 11;
    }
    if request(&mut input, &mut output, 255, 0, &[], 0)[0] != OK {
        return 12;
    }
    0
}

fn run(
    marker: &[u16],
    sandboxed: bool,
    broker: impl FnOnce(File, File) -> Result<(), String> + Send,
) -> Result<(), String> {
    run_expect(marker, sandboxed, 0, broker)
}

fn run_expect(
    marker: &[u16],
    sandboxed: bool,
    expected: i32,
    broker: impl FnOnce(File, File) -> Result<(), String> + Send,
) -> Result<(), String> {
    std::thread::scope(|scope| {
        let (mut rx, mut tx, mut parent_tx, mut parent_rx) = (0, 0, 0, 0);
        // SAFETY: C++ initializes four owned pipe handles or closes every partial handle on error.
        assert_eq!(
            unsafe { create_channel_pipes(&mut rx, &mut tx, &mut parent_tx, &mut parent_rx) },
            0
        );
        let broker = scope.spawn(move || {
            // SAFETY: these parent-side pipe handles are owned by the broker thread for its full loop.
            let input = unsafe { File::from_raw_handle(parent_rx as _) };
            // SAFETY: these parent-side pipe handles are owned by the broker thread for its full loop.
            let output = unsafe { File::from_raw_handle(parent_tx as _) };
            broker(input, output)
        });
        // SAFETY: the path is NUL-terminated; C++ owns the inherited handles until the bounded child wait ends.
        let result = unsafe { launch_channel_child(marker.as_ptr(), rx, tx, sandboxed) };
        println!("sandboxed={sandboxed} child_result={result}");
        assert_eq!(result, expected);
        broker.join().unwrap()?;
        #[cfg(endpoint_transfer)]
        if expected == 0 {
            println!(
                "sandboxed={sandboxed} endpoint_transfer=ok inherited_control=2 transferred_pipes=2 non_inheritable=true section_read_only=true"
            );
        }
        Ok(())
    })
}

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() == 7 && (args[0] == "--child" || args[0] == "--sandbox-child") {
        return ExitCode::from(child(&args));
    }
    assert_eq!(args[0], "--channels");
    let marker = wide(args[1].as_os_str());
    #[cfg(process_wait)]
    windows_process_wait::check_timeout();
    #[cfg(servo_relay)]
    initialize();
    for sandboxed in [false, true] {
        #[cfg(endpoint_transfer)]
        {
            // SAFETY: the launcher borrows this NUL-terminated path for its bounded child run.
            let code = unsafe { reject_duplicate_endpoint(marker.as_ptr(), sandboxed) };
            assert_eq!(
                code, 13,
                "duplicate pipe ends must be rejected before adoption"
            );
            println!("sandboxed={sandboxed} duplicate_endpoint_rejected=true");
        }
        #[cfg(startup_values)]
        windows_startup::reject_invalid(&marker, sandboxed);
        #[cfg(startup_failure)]
        windows_startup::check_missing_broker(&marker, sandboxed);
        #[cfg(typed_channels)]
        let broker_result = windows_typed_channels::reconnect(&marker, sandboxed);
        #[cfg(not(typed_channels))]
        let broker_result = run(&marker, sandboxed, broker);
        if sandboxed
            && cfg!(all(
                servo_relay,
                not(namespace_provider),
                not(typed_channels)
            ))
        {
            assert_eq!(
                broker_result.unwrap_err(),
                "child disconnected with 1 pending replies"
            );
            println!("child_disconnect=true pending_reply_drained=true broker_joined=true");
        } else {
            broker_result.unwrap();
        }
        #[cfg(typed_channels)]
        println!(
            "sandboxed={sandboxed} typed_replies=3 reversed=true cancelled=1 stale_rejected=true broker_joined=true"
        );
        #[cfg(all(servo_relay, not(typed_channels)))]
        println!("sandboxed={sandboxed} namespace_relay=ok broker_joined=true");
        #[cfg(not(servo_relay))]
        println!(
            "sandboxed={sandboxed} created=2 sent=3 bounded=256B oversize_rejected=true close=true replay_rejected=true unknown_id_rejected=true"
        );
    }
    ExitCode::SUCCESS
}
