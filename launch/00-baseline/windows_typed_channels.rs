//! Only logical IDs cross the pipes. Each outstanding request owns a separate Servo reply receiver.
use std::collections::HashMap;
use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::time::{Duration, Instant};

use servo_base::generic_channel::{self, GenericReceiver};
use servo_base::id::{
    PipelineId, PipelineNamespace, PipelineNamespaceAllocator, PipelineNamespaceId,
    PipelineNamespaceRequest,
};

use super::windows_namespace_pipe::{DEADLINE, wait_for_frame};
use super::{BAD_ID, FRAME, MAX, OK, TOO_LARGE, UNKNOWN, frame, request};

const ALLOCATE: u8 = 1;
const RECEIVE: u8 = 2;
const CANCEL: u8 = 3;
const RECEIVE_LATE: u8 = 4;
const RELEASE: u8 = 5;
const STOP: u8 = 255;
const FULL: u8 = 5;
const WAIT: Duration = Duration::from_secs(1);

pub fn broker(mut input: File, mut output: File) -> Result<(), String> {
    assert!(servo_config::opts::get().multiprocess);
    let (requests, service) = generic_channel::channel::<PipelineNamespaceRequest>().unwrap();
    let allocator = PipelineNamespaceAllocator::default();
    let mut pending = HashMap::<u32, GenericReceiver<PipelineNamespaceId>>::new();
    let mut next_id = 0u32;
    loop {
        let mut command = [0; FRAME];
        input.read_exact(&mut command).map_err(|e| e.to_string())?;
        let id = u32::from_le_bytes(command[1..5].try_into().unwrap());
        let len = u32::from_le_bytes(command[5..9].try_into().unwrap()) as usize;
        let response = match command[0] {
            _ if len > MAX => frame(TOO_LARGE, id, &[]),
            _ if len != 0 => frame(BAD_ID, id, &[]),
            ALLOCATE if id == 0 && pending.len() == 2 => frame(FULL, 0, &[]),
            ALLOCATE if id == 0 => {
                next_id = next_id.checked_add(1).ok_or("reply IDs exhausted")?;
                let (reply, receiver) = generic_channel::channel().ok_or("missing reply pipe")?;
                requests
                    .send(PipelineNamespaceRequest(reply))
                    .map_err(|e| e.to_string())?;
                allocator.handle_request(
                    service
                        .try_recv_timeout(WAIT)
                        .map_err(|_| "missing request")?,
                );
                pending.insert(next_id, receiver);
                frame(OK, next_id, &[])
            }
            RECEIVE | RECEIVE_LATE | CANCEL => match pending.remove(&id) {
                None => frame(UNKNOWN, id, &[]),
                Some(_) if command[0] == CANCEL => frame(OK, id, &[]),
                Some(receiver) => {
                    let value = receiver
                        .try_recv_timeout(WAIT)
                        .map_err(|_| "missing reply")?;
                    if command[0] == RECEIVE_LATE {
                        let mut release = [0; FRAME];
                        input.read_exact(&mut release).map_err(|e| e.to_string())?;
                        assert_eq!(release, frame(RELEASE, id, &[]));
                    }
                    frame(OK, id, &value.0.to_le_bytes())
                }
            },
            STOP if id == 0 && pending.is_empty() => {
                return output
                    .write_all(&frame(OK, 0, &[]))
                    .map_err(|e| e.to_string());
            }
            _ => frame(BAD_ID, id, &[]),
        };
        output.write_all(&response).map_err(|e| e.to_string())?;
    }
}

pub fn exercise(mut tx: File, mut rx: File) -> u8 {
    super::initialize();
    let mut exchange = |op, id, len| request(&mut tx, &mut rx, op, id, &[], len);
    let allocate = |response: [u8; FRAME]| {
        let id = u32::from_le_bytes(response[1..5].try_into().unwrap());
        assert_ne!(id, 0);
        assert_eq!(response, frame(OK, id, &[]));
        id
    };
    let first = allocate(exchange(ALLOCATE, 0, 0));
    let second = allocate(exchange(ALLOCATE, 0, 0));
    assert_ne!(first, second);
    assert_eq!(exchange(ALLOCATE, 0, 0), frame(FULL, 0, &[]));
    assert_eq!(
        exchange(RECEIVE, first, MAX + 1),
        frame(TOO_LARGE, first, &[])
    );
    assert_eq!(exchange(CANCEL, first, 1), frame(BAD_ID, first, &[]));
    assert_eq!(
        exchange(RECEIVE, u32::MAX, 0),
        frame(UNKNOWN, u32::MAX, &[])
    );
    assert_eq!(exchange(STOP, 0, 0), frame(BAD_ID, 0, &[]));
    for (id, value) in [(second, 3u32), (first, 2)] {
        assert_eq!(
            exchange(RECEIVE, id, 0),
            frame(OK, id, &value.to_le_bytes())
        );
        assert_eq!(exchange(RECEIVE, id, 0), frame(UNKNOWN, id, &[]));
    }
    let cancelled = allocate(exchange(ALLOCATE, 0, 0));
    assert_eq!(exchange(CANCEL, cancelled, 0), frame(OK, cancelled, &[]));
    let fresh = allocate(exchange(ALLOCATE, 0, 0));
    assert!(first < second && second < cancelled && cancelled < fresh);
    let late = allocate(exchange(ALLOCATE, 0, 0));
    // Only the fixture keeps duplicate ends to release and inspect the withheld reply.
    let mut release = tx.try_clone().unwrap();
    let mut observe = rx.try_clone().unwrap();
    let mut replies = [cancelled, fresh, late, late].into_iter();
    let mut connection = Some((tx, rx));
    PipelineNamespace::set_installer_broker(move || {
        // Retire the pipe pair on incomplete or invalid replies, even if the next ID matches.
        let (mut tx, mut rx) = connection.take().ok_or(ErrorKind::NotConnected)?;
        let id = replies.next().ok_or(ErrorKind::NotConnected)?;
        let op = if id == late { RECEIVE_LATE } else { RECEIVE };
        let deadline = Instant::now() + DEADLINE;
        tx.write_all(&frame(op, id, &[]))?;
        wait_for_frame(&rx, deadline)?;
        let mut response = [0; FRAME];
        rx.read_exact(&mut response)?;
        if response == frame(UNKNOWN, id, &[]) {
            connection = Some((tx, rx));
            return Err(ErrorKind::NotFound.into());
        }
        let bytes: [u8; 4] = response[9..13].try_into().unwrap();
        if response != frame(OK, id, &bytes) {
            return Err(ErrorKind::InvalidData.into());
        }
        connection = Some((tx, rx));
        Ok(PipelineNamespaceId(u32::from_le_bytes(bytes)))
    })
    .unwrap();
    let pipeline = std::thread::spawn(|| {
        assert_eq!(
            PipelineNamespace::try_auto_install().unwrap_err().kind(),
            ErrorKind::NotFound
        );
        servo_base::id::PIPELINE_NAMESPACE.with(|slot| assert!(slot.get().is_none()));
        PipelineNamespace::try_auto_install().unwrap();
        PipelineId::new()
    })
    .join()
    .unwrap();
    assert_eq!(
        (pipeline.namespace_id, pipeline.index.0.get()),
        (PipelineNamespaceId(5), 1)
    );
    println!("stale_install_unset=true worker_pipeline={pipeline:?}");
    let failed_install = || {
        std::thread::spawn(|| {
            let error = PipelineNamespace::try_auto_install().unwrap_err();
            servo_base::id::PIPELINE_NAMESPACE.with(|slot| assert!(slot.get().is_none()));
            error.kind()
        })
        .join()
        .unwrap()
    };
    let start = Instant::now();
    assert_eq!(failed_install(), ErrorKind::TimedOut);
    let elapsed = start.elapsed();
    assert!((DEADLINE..WAIT).contains(&elapsed));
    release.write_all(&frame(RELEASE, late, &[])).unwrap();
    wait_for_frame(&observe, Instant::now() + WAIT).unwrap();
    assert_eq!(failed_install(), ErrorKind::NotConnected);
    let mut response = [0; FRAME];
    observe.read_exact(&mut response).unwrap();
    assert_eq!(response, frame(OK, late, &6u32.to_le_bytes()));
    assert_eq!(
        request(&mut release, &mut observe, STOP, 0, &[], 0),
        frame(OK, 0, &[])
    );
    assert_eq!(observe.read(&mut [0]).unwrap(), 0);
    println!(
        "timeout_us={} late_namespace=6 reused=false",
        elapsed.as_micros()
    );
    0
}
