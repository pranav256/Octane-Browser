//! Only fixed commands cross the child pipes. All Servo IPC descriptors stay in the broker.
use std::fs::File;
use std::io::{Read, Write};
use std::time::Duration;

use servo_base::generic_channel::{self, GenericCallback, ReceiveError, TryReceiveError};
use servo_base::id::{
    PipelineId, PipelineNamespace, PipelineNamespaceAllocator, PipelineNamespaceId,
    PipelineNamespaceRequest,
};
use servo_config::opts::{self, Opts};

#[cfg(not(namespace_provider))]
use super::request;
use super::{BAD_ID, FRAME, MAX, OK, TOO_LARGE, UNKNOWN, frame};

const ALLOCATE: u8 = 1;
const RECEIVE: u8 = 2;
const STOP: u8 = 255;
const REQUEST_PORT: u32 = 1;
const REPLY_PORT: u32 = 2;
const FULL: u8 = 5;
const EMPTY: u8 = 6;
const EXHAUSTED: u8 = 7;
const WAIT: Duration = Duration::from_secs(1);
#[cfg(namespace_provider)]
const DEADLINE: Duration = Duration::from_millis(250);
const RELEASE_LATE: u8 = 3;

pub fn initialize() {
    opts::initialize_options(Opts {
        multiprocess: true,
        ..Opts::default()
    });
}

#[cfg(namespace_provider)]
fn wait_for_frame(pipe: &File, deadline: std::time::Instant) -> std::io::Result<()> {
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;
    use std::ptr::null_mut;

    unsafe extern "system" {
        fn PeekNamedPipe(
            pipe: *mut c_void,
            buffer: *mut c_void,
            size: u32,
            read: *mut u32,
            available: *mut u32,
            remaining: *mut u32,
        ) -> i32;
    }
    loop {
        let mut available = 0;
        // SAFETY: the pipe stays open and only the byte count is requested. There is one reader.
        let ok = unsafe {
            PeekNamedPipe(
                pipe.as_raw_handle(),
                null_mut(),
                0,
                null_mut(),
                &mut available,
                null_mut(),
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        if std::time::Instant::now() >= deadline {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        if available as usize >= FRAME {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[cfg(namespace_provider)]
pub fn exercise(tx: File, rx: File) -> u8 {
    use std::io::{ErrorKind, Result};
    use std::time::Instant;

    initialize();
    assert!(opts::get().multiprocess);
    let source = servo_base::id::ScriptNamespaceSource::Broker;
    assert_eq!(
        source.configure().unwrap_err().kind(),
        ErrorKind::NotConnected
    );
    println!("missing_broker=NotConnected");
    // The test alone retains handles to release and inspect a late reply after timeout.
    let controls = cfg!(silent_broker).then(|| (tx.try_clone().unwrap(), rx.try_clone().unwrap()));
    let mut connection = Some((tx, rx));
    let mut allocate = move || -> Result<PipelineNamespaceId> {
        // Replies have no request IDs. Retire both handles on any incomplete exchange.
        let (mut tx, mut rx) = connection.take().ok_or(ErrorKind::NotConnected)?;
        let deadline = Instant::now() + DEADLINE;
        let mut exchange = |op, port| -> Result<[u8; FRAME]> {
            tx.write_all(&frame(op, port, &[]))?;
            wait_for_frame(&rx, deadline)?;
            let mut response = [0; FRAME];
            rx.read_exact(&mut response)?;
            Ok(response)
        };
        let ack = exchange(ALLOCATE, REQUEST_PORT)?;
        if ack != frame(OK, REQUEST_PORT, &[]) {
            return Err(ErrorKind::InvalidData.into());
        }
        let response = exchange(RECEIVE, REPLY_PORT)?;
        let payload: [u8; 4] = response[9..13].try_into().unwrap();
        if response != frame(OK, REPLY_PORT, &payload) {
            return Err(ErrorKind::InvalidData.into());
        }
        connection = Some((tx, rx));
        Ok(PipelineNamespaceId(u32::from_le_bytes(payload)))
    };
    let initial = allocate().unwrap();
    assert_eq!(initial, PipelineNamespaceId(2));
    PipelineNamespace::set_installer_broker(allocate).unwrap();
    source.configure().unwrap();
    PipelineNamespace::configure_for_script(|| panic!("unexpected Constellation fallback"));
    println!("script_configured=true constellation_evaluated=false");
    PipelineNamespace::install(initial);
    let script = PipelineId::new();
    assert_eq!((script.namespace_id, script.index.0.get()), (initial, 1));
    println!("multiprocess=true broker_provider=true script_id={script:?}");
    let last = if cfg!(silent_broker) { 3 } else { 4 };
    for expected in 3..=last {
        let worker = std::thread::spawn(|| {
            PipelineNamespace::auto_install();
            PipelineId::new()
        });
        let id = worker.join().unwrap();
        assert_eq!(id.namespace_id, PipelineNamespaceId(expected));
        assert_eq!(id.index.0.get(), 1);
        println!("auto_install=true pipeline_id={id:?}");
    }
    let failed_worker = || {
        let start = Instant::now();
        let kind = std::thread::spawn(|| {
            let error = PipelineNamespace::try_auto_install().unwrap_err();
            servo_base::id::PIPELINE_NAMESPACE.with(|slot| assert!(slot.get().is_none()));
            error.kind()
        })
        .join()
        .unwrap();
        let elapsed = start.elapsed();
        assert!(elapsed < WAIT);
        println!(
            "error={kind:?} namespace_unset=true elapsed_us={}",
            elapsed.as_micros()
        );
        (kind, elapsed)
    };
    let (kind, elapsed) = failed_worker();
    if let Some((mut release, mut observe)) = controls {
        assert_eq!(kind, ErrorKind::TimedOut);
        assert!(elapsed >= DEADLINE);
        release.write_all(&frame(RELEASE_LATE, 0, &[])).unwrap();
        wait_for_frame(&observe, Instant::now() + WAIT).unwrap();
        assert_eq!(failed_worker().0, ErrorKind::NotConnected);
        let mut late = [0; FRAME];
        observe.read_exact(&mut late).unwrap();
        assert_eq!(late, frame(OK, REPLY_PORT, &4u32.to_le_bytes()));
        println!("silent_timeout=true late_namespace=4 reused=false");
    } else {
        assert!(matches!(
            kind,
            ErrorKind::UnexpectedEof | ErrorKind::BrokenPipe
        ));
        println!(
            "broker_disconnect=true namespace_unset=true elapsed_us={}",
            elapsed.as_micros()
        );
    }
    0
}

#[cfg(not(namespace_provider))]
pub fn exercise(mut tx: File, mut rx: File) -> u8 {
    if std::env::args_os().any(|arg| arg == "--sandbox-child") {
        let (sender, service) = generic_channel::channel().unwrap();
        PipelineNamespace::set_installer_sender(sender);
        for expected in [2, 3] {
            let worker = std::thread::spawn(|| {
                PipelineNamespace::auto_install();
                PipelineId::new()
            });
            let Ok(PipelineNamespaceRequest(reply)) = service.try_recv_timeout(WAIT) else {
                panic!("installer request not received");
            };
            let ack = request(&mut tx, &mut rx, ALLOCATE, REQUEST_PORT, &[], 0);
            assert_eq!(ack, frame(OK, REQUEST_PORT, &[]));
            let response = request(&mut tx, &mut rx, RECEIVE, REPLY_PORT, &[], 0);
            let payload: [u8; 4] = response[9..13].try_into().unwrap();
            assert_eq!(response, frame(OK, REPLY_PORT, &payload));
            reply
                .send(PipelineNamespaceId(u32::from_le_bytes(payload)))
                .unwrap();
            let id = worker.join().unwrap();
            assert_eq!(id.namespace_id, PipelineNamespaceId(expected));
            assert_eq!(id.index.0.get(), 1);
            println!("auto_install=true pipeline_id={id:?}");
        }
        // Leave the third reply pending so disconnect still tests broker cleanup.
        let ack = request(&mut tx, &mut rx, ALLOCATE, REQUEST_PORT, &[], 0);
        assert_eq!(ack, frame(OK, REQUEST_PORT, &[]));
        return 0;
    }
    let mut check = |op, port, length, status, bytes: &[u8]| {
        let reply = request(&mut tx, &mut rx, op, port, &[], length);
        assert_eq!(reply, frame(status, port, bytes), "op={op} port={port}");
    };
    check(ALLOCATE, REPLY_PORT, 0, UNKNOWN, &[]);
    check(RECEIVE, REQUEST_PORT, 0, UNKNOWN, &[]);
    check(ALLOCATE, 99, 0, UNKNOWN, &[]);
    check(ALLOCATE, REQUEST_PORT, MAX + 1, TOO_LARGE, &[]);
    check(ALLOCATE, REQUEST_PORT, 1, BAD_ID, &[]);
    check(RECEIVE, REPLY_PORT, 0, EMPTY, &[]);
    check(ALLOCATE, REQUEST_PORT, 0, OK, &[]);
    check(ALLOCATE, REQUEST_PORT, 0, OK, &[]);
    check(ALLOCATE, REQUEST_PORT, 0, FULL, &[]);
    check(RECEIVE, REPLY_PORT, 0, OK, &2u32.to_le_bytes());
    check(ALLOCATE, REQUEST_PORT, 0, OK, &[]);
    check(RECEIVE, REPLY_PORT, 0, OK, &3u32.to_le_bytes());
    check(RECEIVE, REPLY_PORT, 0, OK, &4u32.to_le_bytes());
    check(RECEIVE, REPLY_PORT, 0, EMPTY, &[]);
    check(ALLOCATE, REQUEST_PORT, 0, EXHAUSTED, &[]);
    check(STOP, REPLY_PORT, 0, UNKNOWN, &[]);
    check(STOP, 0, 0, OK, &[]);
    assert_eq!(rx.read(&mut [0]).unwrap(), 0, "broker did not close");
    0
}

pub fn broker(mut input: File, mut output: File) -> Result<(), String> {
    let (requests, service) = generic_channel::channel::<PipelineNamespaceRequest>().unwrap();
    let (sender, replies) = generic_channel::channel().unwrap();
    let (callback, queue) = GenericCallback::new_blocking().unwrap();
    let allocator = PipelineNamespaceAllocator::default();
    let mut pending = 0;
    let mut allocated = 0;
    loop {
        let mut command = [0; FRAME];
        if let Err(error) = input.read_exact(&mut command) {
            if error.kind() != std::io::ErrorKind::UnexpectedEof {
                return Err(error.to_string());
            }
            drop(callback);
            for _ in 0..pending {
                queue
                    .try_recv_timeout(WAIT)
                    .map_err(|_| "pending reply did not drain")?;
            }
            assert!(matches!(
                queue.try_recv_timeout(WAIT),
                Err(TryReceiveError::ReceiveError(ReceiveError::Disconnected))
            ));
            return Err(format!("child disconnected with {pending} pending replies"));
        }
        let port = u32::from_le_bytes(command[1..5].try_into().unwrap());
        let len = u32::from_le_bytes(command[5..9].try_into().unwrap()) as usize;
        let mut payload = None;
        let status = match (command[0], port) {
            _ if len > MAX => TOO_LARGE,
            _ if len != 0 => BAD_ID,
            // Close before acknowledging the fourth request, after three complete replies.
            #[cfg(namespace_provider)]
            (ALLOCATE, REQUEST_PORT) if (allocated, pending) == (3, 0) => return Ok(()),
            (ALLOCATE, REQUEST_PORT) if pending == 2 => FULL,
            (ALLOCATE, REQUEST_PORT) if allocated == 3 => EXHAUSTED,
            (ALLOCATE, REQUEST_PORT) => {
                requests
                    .send(servo_base::id::PipelineNamespaceRequest(sender.clone()))
                    .unwrap();
                allocator.handle_request(
                    service
                        .try_recv_timeout(WAIT)
                        .map_err(|_| "namespace request not received")?,
                );
                callback
                    .send(
                        replies
                            .try_recv_timeout(WAIT)
                            .map_err(|_| "namespace reply not received")?,
                    )
                    .unwrap();
                allocated += 1;
                pending += 1;
                OK
            }
            (RECEIVE, REPLY_PORT) if pending == 0 => EMPTY,
            (RECEIVE, REPLY_PORT) => {
                let id = queue
                    .try_recv_timeout(WAIT)
                    .map_err(|_| "callback not received")?;
                if cfg!(silent_broker) && allocated == 3 {
                    // Stay connected until the timed-out worker has returned, then send its real ID.
                    let mut release = [0; FRAME];
                    input.read_exact(&mut release).map_err(|e| e.to_string())?;
                    assert_eq!(release, frame(RELEASE_LATE, 0, &[]));
                    assert_eq!(pending, 1);
                    output
                        .write_all(&frame(OK, REPLY_PORT, &id.0.to_le_bytes()))
                        .map_err(|e| e.to_string())?;
                    assert_eq!(
                        input.read(&mut [0]).unwrap(),
                        0,
                        "unexpected request after timeout"
                    );
                    println!("late_reply_sent={} child_pipe_closed=true", id.0);
                    return Ok(());
                }
                payload = Some(id.0.to_le_bytes());
                pending -= 1;
                OK
            }
            (STOP, 0) => {
                drop(callback);
                assert!(matches!(
                    queue.try_recv_timeout(WAIT),
                    Err(TryReceiveError::ReceiveError(ReceiveError::Disconnected))
                ));
                assert_eq!((allocated, pending), (3, 0));
                output
                    .write_all(&frame(OK, 0, &[]))
                    .map_err(|e| e.to_string())?;
                println!(
                    "typed_requests={allocated} callback_fifo=2,3,4 full_recovered=true quota=3 direction_checked=true callback_disconnected=true"
                );
                return Ok(());
            }
            _ => UNKNOWN,
        };
        let bytes = payload.as_ref().map_or(&[][..], |value| value.as_slice());
        output
            .write_all(&frame(status, port, bytes))
            .map_err(|e| e.to_string())?;
    }
}
