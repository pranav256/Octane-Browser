//! One outstanding namespace exchange per connection. Never reuse an incomplete reply.
use std::fs::File;
use std::io::{self, ErrorKind, Read, Write};
use std::os::windows::io::AsRawHandle;
use std::time::{Duration, Instant};

use servo_base::id::PipelineNamespaceId;

use super::windows_frame::{FRAME, OK, frame};

pub const DEADLINE: Duration = Duration::from_millis(250);
pub const ALLOCATE: u8 = 1;
pub const RECEIVE: u8 = 2;
pub const REQUEST_PORT: u32 = 1;
pub const REPLY_PORT: u32 = 2;

pub fn wait_for_frame(pipe: &impl AsRawHandle, deadline: Instant) -> io::Result<()> {
    wait_for_bytes(pipe, FRAME, deadline).map(|_| ())
}

pub fn wait_for_bytes(
    pipe: &impl AsRawHandle,
    minimum: usize,
    deadline: Instant,
) -> io::Result<usize> {
    use std::ffi::c_void;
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
            return Err(io::Error::last_os_error());
        }
        if Instant::now() >= deadline {
            return Err(ErrorKind::TimedOut.into());
        }
        if available as usize >= minimum {
            return Ok(available as usize);
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

pub fn provider(tx: File, rx: File) -> impl FnMut() -> io::Result<PipelineNamespaceId> {
    let mut connection = Some((tx, rx));
    move || {
        // Replies have no request IDs. Retire both handles on any incomplete exchange.
        let (mut tx, mut rx) = connection.take().ok_or(ErrorKind::NotConnected)?;
        let deadline = Instant::now() + DEADLINE;
        let mut exchange = |op, port| -> io::Result<[u8; FRAME]> {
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
    }
}
