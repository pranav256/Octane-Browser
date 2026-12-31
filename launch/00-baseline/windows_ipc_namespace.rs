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
    #[cfg(inherited_bootstrap)]
    fn launch_inherited_ipc(
        path: *const u16,
        name: *const u16,
        mode: *const u16,
        sandboxed: bool,
    ) -> i32;
    #[cfg(brokered_bootstrap)]
    fn initialize_ipc_export(
        input: usize,
        output: usize,
        parent: u32,
        combined: bool,
        invalid: bool,
    );
    #[cfg(brokered_bootstrap)]
    fn check_ipc_export_refusals() -> bool;
    #[cfg(brokered_bootstrap)]
    fn finish_ipc_export(sandboxed: bool) -> bool;
    #[cfg(brokered_bootstrap)]
    fn begin_ipc_receipt(required: u32) -> usize;
    #[cfg(brokered_bootstrap)]
    fn expect_ipc_receipt(id: usize);
    #[cfg(brokered_bootstrap)]
    fn end_ipc_receipt(id: usize) -> u32;
    #[cfg(brokered_bootstrap)]
    fn check_ipc_receipts();
    #[cfg(brokered_bootstrap)]
    fn abort_ipc_export(fault: u32) -> bool;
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
    #[cfg(inherited_bootstrap)]
    if args[5].to_str().unwrap().starts_with("inherited-")
        || args[5].to_str().unwrap().starts_with("brokered-")
    {
        return inherited_child(args);
    }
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

#[cfg(inherited_bootstrap)]
type Bootstrap = (
    Vec<u8>,
    Option<IpcSender<u8>>,
    Option<IpcSharedMemory>,
    Option<ipc::IpcReceiver<u8>>,
);

#[cfg(inherited_bootstrap)]
fn invalid_handle(error: &std::io::Error) -> bool {
    matches!(error.raw_os_error(), Some(6) | Some(-2147024890))
}

#[cfg(inherited_bootstrap)]
fn inherited_child(args: &[OsString]) -> u8 {
    let mode = args[5].to_str().unwrap();
    let combined = mode == "brokered-combined";
    let invalid = mode == "brokered-stale-memory";
    let endpoint = args[6].to_str().unwrap();
    if matches!(mode, "inherited-event" | "inherited-server") {
        assert!(invalid_handle(
            &IpcSender::<Bootstrap>::connect(endpoint.to_owned()).unwrap_err()
        ));
        println!("inherited_endpoint=wrong_type_rejected case={mode}");
        return 40;
    }
    let parent: u32 = args[1].to_str().unwrap().parse().unwrap();
    for handle in [0, usize::MAX] {
        assert!(invalid_handle(
            &IpcSender::<Bootstrap>::connect(format!("volteia-inherited:{handle}:{parent}"))
                .unwrap_err()
        ));
    }
    for malformed in ["volteia-inherited:broken", "volteia-inherited:overflow:0"] {
        assert!(invalid_handle(
            &IpcSender::<Bootstrap>::connect(malformed.to_owned()).unwrap_err()
        ));
    }
    let handle = endpoint.split(':').nth(1).unwrap();
    assert!(denied(
        &IpcSender::<Bootstrap>::connect(format!("volteia-inherited:{handle}:{}", parent + 1))
            .unwrap_err()
    ));
    let bootstrap = IpcSender::<Bootstrap>::connect(endpoint.to_owned()).unwrap();
    assert!(invalid_handle(
        &IpcSender::<Bootstrap>::connect(endpoint.to_owned()).unwrap_err()
    ));
    println!("inherited_endpoint_rejections=6 case={mode}");
    #[cfg(brokered_bootstrap)]
    if mode.starts_with("brokered-") {
        let input = args[3].to_str().unwrap().parse().unwrap();
        let output = args[4].to_str().unwrap().parse().unwrap();
        // SAFETY: the launcher retained these two control handles for this child.
        unsafe {
            initialize_ipc_export(input, output, parent, combined, invalid);
            assert!(check_ipc_export_refusals());
        }
        let fault = match mode {
            "brokered-abort-disconnect" => 1,
            "brokered-abort-malformed" => 2,
            "brokered-abort-timeout" => 3,
            _ => 0,
        };
        if fault != 0 {
            // SAFETY: this child owns the pending export and control handles.
            assert!(unsafe { abort_ipc_export(fault) });
            return 41;
        }
    }
    let bytes = if mode.ends_with("-fragment") || combined {
        262_529
    } else {
        16
    };
    let (reply, receiver) = ipc::channel::<u8>().unwrap();
    let (origin, incoming) = if mode.ends_with("-receiver") || combined {
        let (sender, receiver) = ipc::channel::<u8>().unwrap();
        (Some(sender), Some(receiver))
    } else {
        (None, None)
    };
    let message = (
        vec![71; bytes],
        (mode.ends_with("-sender") || combined).then_some(reply),
        (mode.ends_with("-memory") || combined)
            .then(|| IpcSharedMemory::from_bytes(b"parent mapping")),
        incoming,
    );
    match bootstrap.send(message) {
        Ok(()) => (),
        Err(IpcError::Io(error)) if denied(&error) => {
            println!("parent_bootstrap=transfer_denied case={mode} error={error:?}");
            return 38;
        }
        Err(error) => panic!("inherited bootstrap {mode}: {error:?}"),
    }
    if invalid {
        return 41;
    }
    if mode.ends_with("-sender") || combined {
        assert_eq!(
            receiver.try_recv_timeout(Duration::from_secs(1)).unwrap(),
            42
        );
    }
    if let Some(origin) = origin {
        origin.send(42).unwrap();
    }
    #[cfg(brokered_bootstrap)]
    if mode.starts_with("brokered-") {
        // SAFETY: the measured control exchange owns the retained handles until finish.
        assert!(unsafe { finish_ipc_export(args[0] == "--sandbox-child") });
    }
    println!("parent_bootstrap=sent case={mode} bytes={bytes}");
    0
}

#[cfg(inherited_bootstrap)]
fn inherited_parent(marker: &[u16], brokered: bool) {
    let cases: &[&str] = if brokered {
        &[
            "brokered-sender",
            "brokered-memory",
            "brokered-receiver",
            "brokered-fragment",
            "brokered-combined",
            "brokered-stale-memory",
            "brokered-abort-disconnect",
            "brokered-abort-malformed",
            "brokered-abort-timeout",
        ]
    } else {
        &[
            "inherited-data",
            "inherited-sender",
            "inherited-memory",
            "inherited-fragment",
            "inherited-event",
            "inherited-server",
        ]
    };
    for &mode in cases {
        let combined = mode == "brokered-combined";
        let aborting = mode.starts_with("brokered-abort-") || mode == "brokered-stale-memory";
        for sandboxed in [false, true] {
            #[cfg(brokered_bootstrap)]
            let receipt = if brokered {
                // SAFETY: this parent runs one bounded broker transaction at a time.
                let id = unsafe { begin_ipc_receipt(if combined { 4 } else { 1 }) };
                assert_ne!(id, 0);
                id
            } else {
                0
            };
            let (server, name) = IpcOneShotServer::<Bootstrap>::new().unwrap();
            let (notify, reported) = std::sync::mpsc::channel();
            // This short-lived test process bounds children and never joins a refused accept.
            std::thread::spawn(move || {
                #[cfg(brokered_bootstrap)]
                // SAFETY: the parent binds this receipt to this one-shot receiver thread.
                unsafe {
                    expect_ipc_receipt(receipt)
                };
                let verified = if let Ok((_, (data, reply, memory, incoming))) = server.accept() {
                    let bytes = if mode.ends_with("-fragment") || combined {
                        262_529
                    } else {
                        16
                    };
                    data == vec![71; bytes]
                        && memory.as_deref()
                            == (mode.ends_with("-memory") || combined)
                                .then_some(b"parent mapping".as_slice())
                        && reply.is_some() == (mode.ends_with("-sender") || combined)
                        && reply.is_none_or(|sender| sender.send(42).is_ok())
                        && incoming.is_some() == (mode.ends_with("-receiver") || combined)
                        && incoming.is_none_or(|receiver| {
                            matches!(receiver.try_recv_timeout(Duration::from_secs(1)), Ok(42))
                        })
                } else {
                    false
                };
                let _ = notify.send(verified);
            });
            let name = wide(OsStr::new(&name));
            let mode_wide = wide(OsStr::new(mode));
            // SAFETY: all UTF-16 inputs remain live until the bounded child wait ends.
            let started = std::time::Instant::now();
            let code = unsafe {
                launch_inherited_ipc(
                    marker.as_ptr(),
                    name.as_ptr(),
                    mode_wide.as_ptr(),
                    sandboxed,
                )
            };
            #[cfg(brokered_bootstrap)]
            if brokered {
                // SAFETY: the child is reaped and this closes only unclaimed exports.
                assert_eq!(unsafe { end_ipc_receipt(receipt) }, u32::from(aborting));
            }
            let expected = if aborting {
                254
            } else if matches!(mode, "inherited-event" | "inherited-server") {
                40
            } else if sandboxed && mode != "inherited-data" && !brokered {
                38
            } else {
                0
            };
            assert_eq!(code, expected, "{mode} sandboxed={sandboxed}");
            if aborting {
                assert!(!reported.recv_timeout(Duration::from_secs(1)).unwrap());
                if mode.ends_with("-timeout") {
                    assert!(started.elapsed() >= Duration::from_secs(4));
                    assert!(started.elapsed() < Duration::from_secs(10));
                }
                println!(
                    "broker_abort_verified=true case={mode} sandboxed={sandboxed} elapsed_ms={}",
                    started.elapsed().as_millis()
                );
            } else if code == 0 {
                assert!(reported.recv_timeout(Duration::from_secs(1)).unwrap());
                println!("parent_observed=true case={mode} sandboxed={sandboxed}");
            } else {
                assert!(!reported.try_recv().unwrap_or(false));
            }
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() == 7 && (args[0] == "--child" || args[0] == "--sandbox-child") {
        return ExitCode::from(child(&args));
    }
    assert_eq!(args.len(), 2);
    #[cfg(inherited_bootstrap)]
    if args[1] == "inherited" {
        inherited_parent(&wide(&args[0]), false);
        return ExitCode::SUCCESS;
    }
    #[cfg(brokered_bootstrap)]
    if args[1] == "brokered" {
        // SAFETY: the self-check owns all transactions before child launch.
        unsafe { check_ipc_receipts() };
        inherited_parent(&wide(&args[0]), true);
        return ExitCode::SUCCESS;
    }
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
