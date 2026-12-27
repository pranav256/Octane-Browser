//! Wake the parent's Crossbeam selector without giving the child a lifeline sender.
use std::ffi::c_void;
use std::ptr::{from_ref, null, null_mut};
use std::time::{Duration, Instant};

use crossbeam_channel::{Select, Sender, bounded};
use windows_sys::Win32::Foundation::{HANDLE, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::System::Threading::{
    CloseThreadpoolWait, CreateThreadpoolWait, GetCurrentProcess, GetProcessHandleCount,
    PTP_CALLBACK_INSTANCE, PTP_WAIT, SetThreadpoolWait, WaitForSingleObject,
    WaitForThreadpoolWaitCallbacks,
};

unsafe extern "system" fn notify(
    _: PTP_CALLBACK_INSTANCE,
    ctx: *mut c_void,
    _: PTP_WAIT,
    code: u32,
) {
    // SAFETY: select_process_exit drains callbacks before the sender goes out of scope.
    let sender = unsafe { &*ctx.cast::<Sender<(u32, Instant)>>() };
    let _ = sender.try_send((code, Instant::now()));
}

#[unsafe(no_mangle)]
unsafe extern "C" fn select_process_exit(process: HANDLE, timeout_ms: u32) -> u32 {
    let (sender, receiver) = bounded::<(u32, Instant)>(1);
    let mut select = Select::new();
    let other = crossbeam_channel::never::<()>();
    select.recv(&other);
    let slot = select.recv(&receiver);
    let ctx = from_ref(&sender).cast_mut().cast();
    // SAFETY: the launcher keeps the process handle open until this function returns.
    let wait = unsafe { CreateThreadpoolWait(Some(notify), ctx, null()) };
    if wait == 0 {
        return WAIT_FAILED;
    }
    // SAFETY: keep the sender and process alive through disarm and callback cleanup.
    unsafe { SetThreadpoolWait(wait, process, null()) };
    let result = match select.select_timeout(Duration::from_millis(timeout_ms.into())) {
        Ok(op) => {
            assert_eq!(op.index(), slot);
            let (code, sent) = op.recv(&receiver).unwrap();
            println!(
                "process_exit_slot={slot} callback_to_receive_us={}",
                sent.elapsed().as_micros()
            );
            code
        }
        Err(_) => WAIT_TIMEOUT,
    };
    // SAFETY: disarm before draining so no new callback can borrow the sender.
    unsafe {
        SetThreadpoolWait(wait, null_mut(), null());
        WaitForThreadpoolWaitCallbacks(wait, 1);
        CloseThreadpoolWait(wait);
        if result == WAIT_OBJECT_0 && WaitForSingleObject(process, 0) != WAIT_OBJECT_0 {
            return WAIT_FAILED;
        }
    }
    result
}

pub fn check_timeout() {
    // SAFETY: the current process stays alive for the entire negative control.
    let process = unsafe { GetCurrentProcess() };
    let handles = || {
        let mut count = 0;
        // SAFETY: count is writable and process is the current process pseudo-handle.
        assert_ne!(unsafe { GetProcessHandleCount(process, &mut count) }, 0);
        count
    };
    // SAFETY: the pseudo-handle stays valid through each disarm and drain.
    unsafe {
        assert_eq!(select_process_exit(process, 25), WAIT_TIMEOUT);
        let before = handles();
        for _ in 0..100 {
            assert_eq!(select_process_exit(process, 0), WAIT_TIMEOUT);
        }
        println!(
            "live_process_timeouts=101 handles_before={before} handles_after={}",
            handles()
        );
    }
}
