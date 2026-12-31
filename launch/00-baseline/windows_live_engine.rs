//! A restricted single-process engine with a parent-owned callback and native action.
#[allow(dead_code)]
mod native_accessibility;
mod windows_frame;
#[allow(dead_code)]
mod windows_namespace_pipe;

use std::ffi::OsStr;
use std::fs::File;
use std::io::{Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::FromRawHandle;
use std::process::ExitCode;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use servo::accesskit::{NodeId, TreeId};
use servo::{EmbedderMsg, EventLoopWaker, ScriptToEmbedderChan, WebViewId};
use windows_frame::{FRAME, MAX, frame};
use windows_namespace_pipe::wait_for_frame;

const INIT: u8 = 1;
const TITLE: u8 = 2;
const TARGET: u8 = 3;
const ACTIVATE: u8 = 4;
const REJECTED: u8 = 5;
const DONE: u8 = 6;
const EXIT: u8 = 7;
const PAGE_TITLE: &str = "Volteia live page";
const DESTINATION: &str = "data:text/html,Confirmed";
const WAIT: Duration = Duration::from_secs(4);
const WORKER_PAGE: &str = r#"<title>Waiting for worker</title>
<a id='next' aria-label='Waiting' href='data:text/html,Confirmed'>Next</a>
<script>
const source = new Blob(['onmessage = e => postMessage(e.data * 2)'], {type:'text/javascript'});
const url = URL.createObjectURL(source);
function run(value) {
    const worker = new Worker(url);
    worker.onerror = () => document.title = 'worker error';
    worker.onmessage = e => {
        worker.terminate();
        if (e.data !== value * 2) {
            document.title = 'wrong worker result';
            return;
        }
        if (value === 10) run(e.data);
        else {
            URL.revokeObjectURL(url);
            document.title = 'Volteia live page';
            document.getElementById('next').setAttribute('aria-label', 'Continue');
        }
    };
    worker.postMessage(value);
}
run(10);
</script>"#;

unsafe extern "C" {
    fn create_channel_pipes(
        rx: *mut isize,
        tx: *mut isize,
        out: *mut isize,
        input: *mut isize,
    ) -> i32;
    fn launch_channel_child(path: *const u16, rx: isize, tx: isize, sandboxed: bool) -> i32;
    fn receive_endpoints(control: usize, rx: *mut usize, tx: *mut usize) -> bool;
    fn check_child(parent: u32, path: *const u16, control: usize, reply: usize) -> i32;
}

fn wide(value: &OsStr) -> Vec<u16> {
    value.encode_wide().chain([0]).collect()
}

fn receive(input: &mut File, deadline: Instant) -> [u8; FRAME] {
    wait_for_frame(input, deadline).unwrap();
    let mut bytes = [0; FRAME];
    input.read_exact(&mut bytes).unwrap();
    bytes
}

#[derive(Clone)]
struct Wake(mpsc::Sender<()>);
impl EventLoopWaker for Wake {
    fn clone_box(&self) -> Box<dyn EventLoopWaker> {
        Box::new(self.clone())
    }
    fn wake(&self) {
        self.0.send(()).unwrap();
    }
}

fn broker(mut input: File, mut output: File, session: u32) {
    let deadline = Instant::now() + WAIT;
    let (messages, received) = crossbeam_channel::bounded(1);
    let (wake, woken) = mpsc::channel();
    let channel = ScriptToEmbedderChan::new(messages, Box::new(Wake(wake)));
    output.write_all(&frame(INIT, session, &[])).unwrap();
    let title = receive(&mut input, deadline);
    let size = u32::from_le_bytes(title[5..9].try_into().unwrap()) as usize;
    let title_data = title[9..].get(..size).expect("oversized title");
    let ((view, text), []) = postcard::take_from_bytes::<(WebViewId, &str)>(title_data).unwrap()
    else {
        panic!("trailing title bytes")
    };
    assert_eq!(title, frame(TITLE, session, title_data));
    assert_eq!(text, PAGE_TITLE);
    channel
        .send(EmbedderMsg::ChangePageTitle(view, Some(text.into())))
        .unwrap();
    assert!(
        matches!(received.recv_timeout(WAIT).unwrap(), EmbedderMsg::ChangePageTitle(id, Some(value)) if id == view && value == PAGE_TITLE)
    );
    woken.recv_timeout(WAIT).unwrap();
    let target = receive(&mut input, deadline);
    let size = u32::from_le_bytes(target[5..9].try_into().unwrap()) as usize;
    let target_data = target[9..].get(..size).expect("oversized target");
    let ((id, _, _), []) =
        postcard::take_from_bytes::<(WebViewId, TreeId, NodeId)>(target_data).unwrap()
    else {
        panic!("trailing target bytes")
    };
    assert_eq!(id, view);
    assert_eq!(target, frame(TARGET, session, target_data));
    let mut activate = target;
    activate[0] = ACTIVATE;
    let mut wrong_session = activate;
    wrong_session[1] ^= 1;
    let mut wrong_view = activate;
    wrong_view[9] ^= 0x80;
    let mut wrong_node = activate;
    wrong_node[8 + size] ^= 1;
    let mut trailing = activate;
    trailing[5] += 1;
    let mut oversized = activate;
    oversized[5..9].copy_from_slice(&u32::MAX.to_le_bytes());
    for invalid in [wrong_session, wrong_view, wrong_node, trailing, oversized] {
        output.write_all(&invalid).unwrap();
        assert_eq!(
            receive(&mut input, deadline),
            frame(REJECTED, session, title_data)
        );
    }
    output.write_all(&activate).unwrap();
    assert_eq!(
        receive(&mut input, deadline),
        frame(DONE, session, DESTINATION.as_bytes())
    );
    output.write_all(&frame(EXIT, session, &[])).unwrap();
    assert!(received.try_recv().is_err());
    assert!(woken.try_recv().is_err());
    println!(
        "live_engine=ok title_callback=true embedder_wake=true native_link=true destination_text=true rejected=5 session={session} dedicated_workers={}",
        if session > 2 { 2 } else { 0 }
    );
}

fn child(args: &[std::ffi::OsString]) -> u8 {
    let parent = args[1].to_str().unwrap().parse().unwrap();
    let marker = wide(&args[2]);
    let control = args[3].to_str().unwrap().parse().unwrap();
    let reply = args[4].to_str().unwrap().parse().unwrap();
    let restricted = args[0] == "--sandbox-child";
    assert_eq!(
        unsafe { check_child(parent, marker.as_ptr(), control, reply) },
        if restricted { 20 } else { 10 }
    );
    assert_eq!(args[5], "brokered");
    assert_eq!(args[6], "brokered");
    let (mut rx, mut tx) = (0, 0);
    // SAFETY: the launcher transfers two distinct pipe ends for this child alone.
    assert!(unsafe { receive_endpoints(control, &mut rx, &mut tx) });
    // SAFETY: each transferred handle is adopted exactly once.
    let (mut input, mut output) = unsafe {
        (
            File::from_raw_handle(rx as _),
            File::from_raw_handle(tx as _),
        )
    };
    let deadline = Instant::now() + WAIT;
    let initial = receive(&mut input, deadline);
    let session = u32::from_le_bytes(initial[1..5].try_into().unwrap());
    assert_ne!(session, 0);
    assert_eq!(initial, frame(INIT, session, &[]));
    let page = if session > 2 {
        WORKER_PAGE
    } else {
        "<title>Volteia live page</title><a aria-label='Continue' href='data:text/html,Confirmed'>Next</a>"
    };
    native_accessibility::verify_link_with(page, false, |servo, view, action| {
        let start = view.url();
        while view.page_title().as_deref() != Some(PAGE_TITLE) {
            assert!(Instant::now() < deadline, "native page title timed out");
            servo.spin_event_loop();
        }
        let mut bytes = [0; MAX];
        let title =
            postcard::to_slice(&(view.id(), view.page_title().unwrap()), &mut bytes).unwrap();
        output.write_all(&frame(TITLE, session, title)).unwrap();
        let title = frame(REJECTED, session, title);
        let target = postcard::to_slice(
            &(view.id(), action.target_tree, action.target_node),
            &mut bytes,
        )
        .unwrap();
        output.write_all(&frame(TARGET, session, target)).unwrap();
        let activate = frame(ACTIVATE, session, target);
        let mut rejected = 0;
        loop {
            let command = receive(&mut input, deadline);
            if command == activate {
                break;
            }
            rejected += 1;
            assert!(rejected <= 5);
            assert_eq!(view.page_title().as_deref(), Some(PAGE_TITLE));
            assert_eq!(view.url(), start);
            output.write_all(&title).unwrap();
        }
        assert_eq!(rejected, 5);
        servo.forward_accessibility_action(action);
    });
    output
        .write_all(&frame(DONE, session, DESTINATION.as_bytes()))
        .unwrap();
    assert_eq!(receive(&mut input, deadline), frame(EXIT, session, &[]));
    0
}

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() == 7 && (args[0] == "--child" || args[0] == "--sandbox-child") {
        return ExitCode::from(child(&args));
    }
    assert_eq!(args.len(), 1);
    servo_config::opts::initialize_options(servo_config::opts::Opts {
        multiprocess: true,
        ..Default::default()
    });
    let marker = wide(&args[0]);
    for (session, restricted) in [(1, false), (2, true), (3, false), (4, true)] {
        let (mut rx, mut tx, mut parent_tx, mut parent_rx) = (0, 0, 0, 0);
        // SAFETY: the launcher creates owned pipe handles and closes partial handles on error.
        assert_eq!(
            unsafe { create_channel_pipes(&mut rx, &mut tx, &mut parent_tx, &mut parent_rx) },
            0
        );
        std::thread::scope(|scope| {
            let broker = scope.spawn(move || {
                // SAFETY: this thread owns each parent end for the lifetime of the child.
                broker(
                    unsafe { File::from_raw_handle(parent_rx as _) },
                    unsafe { File::from_raw_handle(parent_tx as _) },
                    session,
                );
            });
            // SAFETY: the marker is NUL-terminated and remains live through the bounded launch.
            assert_eq!(
                unsafe { launch_channel_child(marker.as_ptr(), rx, tx, restricted) },
                0
            );
            broker.join().unwrap();
        });
    }
    ExitCode::SUCCESS
}
