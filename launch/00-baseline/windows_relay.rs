//! Only fixed commands cross the child pipes. All Servo IPC descriptors stay in the broker.
use std::fs::File;
use std::io::{Read, Write};
use std::time::Duration;

use servo_base::generic_channel::{self, GenericCallback, ReceiveError, TryReceiveError};
use servo_base::id::{PipelineNamespaceAllocator, PipelineNamespaceRequest};
use servo_config::opts::{self, Opts};

use super::{BAD_ID, FRAME, MAX, OK, TOO_LARGE, UNKNOWN, frame, request};

const ALLOCATE: u8 = 1;
const RECEIVE: u8 = 2;
const STOP: u8 = 255;
const REQUEST_PORT: u32 = 1;
const REPLY_PORT: u32 = 2;
const FULL: u8 = 5;
const EMPTY: u8 = 6;
const EXHAUSTED: u8 = 7;
const WAIT: Duration = Duration::from_secs(1);

pub fn initialize() {
    opts::initialize_options(Opts {
        multiprocess: true,
        ..Opts::default()
    });
}

pub fn exercise(mut tx: File, mut rx: File) -> u8 {
    let mut check = |op, port, length, status, bytes: &[u8]| {
        let reply = request(&mut tx, &mut rx, op, port, &[], length);
        assert_eq!(reply, frame(status, port, bytes), "op={op} port={port}");
    };
    if std::env::args_os().any(|arg| arg == "--sandbox-child") {
        check(ALLOCATE, REQUEST_PORT, 0, OK, &[]);
        return 0;
    }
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
