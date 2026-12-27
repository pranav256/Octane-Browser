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

#[cfg(servo_engine)]
fn verify_paint(pipe: usize, reply: usize) -> u8 {
    use std::cell::Cell;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    use dpi::PhysicalSize;
    use servo::{
        LoadStatus, RenderingContext, ServoBuilder, SoftwareRenderingContext, WebView,
        WebViewBuilder, WebViewDelegate,
    };
    use url::Url;

    struct Painter;
    impl WebViewDelegate for Painter {
        fn notify_new_frame_ready(&self, view: WebView) {
            view.paint();
        }
    }

    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    const WIDTH: u32 = 1280;
    const HEIGHT: u32 = 720;
    let context = Rc::new(SoftwareRenderingContext::new(PhysicalSize::new(WIDTH, HEIGHT)).unwrap());
    context.make_current().unwrap();
    let servo = ServoBuilder::default().build();
    let page = |left: &str, right: &str| {
        Url::parse(&format!(
            "data:text/html,<!doctype html><body style='margin:0;background:{right}'>\
             <div style='width:50vw;height:100vh;background:{left}'></div>"
        ))
        .unwrap()
    };
    let first = page("red", "blue");
    let view = WebViewBuilder::new(&servo, context)
        .delegate(Rc::new(Painter))
        .url(first.clone())
        .build();
    let deadline = Instant::now() + Duration::from_secs(4);
    let spin = |stage| {
        assert!(
            Instant::now() < deadline,
            "software frame timed out during {stage}: {:?} {:?}",
            view.load_status(),
            view.url()
        );
        servo.spin_event_loop();
        std::thread::park_timeout(Duration::from_millis(2));
    };
    // Swapping the two halves detects a stale frame even when the color counts match.
    for (sequence, url) in [(1, first), (2, page("blue", "red"))] {
        let red_first = sequence == 1;
        if sequence == 2 {
            view.load(url.clone());
        }
        while view.url().as_ref() != Some(&url) || view.load_status() != LoadStatus::Complete {
            spin("load");
        }
        let frame = Rc::new(Cell::new(None));
        let result = frame.clone();
        view.take_screenshot(None, move |image| result.set(Some(image)));
        let image = loop {
            if let Some(image) = frame.take() {
                break image.expect("software frame unavailable");
            }
            spin("capture");
        };
        assert_eq!(image.dimensions(), (WIDTH, HEIGHT));
        for (x, y, pixel) in image.enumerate_pixels() {
            let expected = if (x < WIDTH / 2) == red_first {
                [255, 0, 0, 255]
            } else {
                [0, 0, 255, 255]
            };
            assert_eq!(
                pixel.0, expected,
                "wrong frame at {x},{y} red_first={red_first}"
            );
        }
        let pixels = image.as_raw();
        // SAFETY: both inherited handles and the image stay live through the ACK wait.
        let status = unsafe {
            send_frame(
                pipe,
                reply,
                pixels.as_ptr(),
                pixels.len().try_into().unwrap(),
                sequence,
            )
        };
        if status != 0 {
            return status;
        }
        println!(
            "software_frame={WIDTH}x{HEIGHT} red_first={red_first} pixels={}",
            WIDTH * HEIGHT
        );
    }
    0
}

unsafe extern "C" {
    #[cfg(servo_engine)]
    fn send_frame(pipe: usize, reply: usize, pixels: *const u8, length: u32, sequence: u32) -> u8;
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
        "bootstrap" => (),
        "engine" => native_accessibility::verify_stale_link(false),
        "form" => native_accessibility::verify_text_entry(false),
        "paint" | "paint-no-read" | "paint-no-ack" | "paint-stale-ack" => {
            let status = verify_paint(pipe, reply);
            if status != 0 {
                return status;
            }
        }
        mode @ ("paint-stall" | "paint-disconnect") => {
            use std::os::windows::io::{FromRawHandle, OwnedHandle};
            // Force the host to drain more than one pipe buffer before the fault.
            let prefix = vec![0u8; 128 * 1024];
            // SAFETY: this branch owns the inherited writer and never calls check_child.
            let writer = unsafe { OwnedHandle::from_raw_handle(reply as *mut _) };
            // SAFETY: the writer and prefix remain live through the synchronous write.
            assert_eq!(
                unsafe { send_frame(pipe, reply, prefix.as_ptr(), prefix.len() as u32, 0) },
                0
            );
            if mode == "paint-disconnect" {
                drop(writer);
            }
            // Stay alive so the host must detect the closed pipe or enforce its deadline.
            std::thread::sleep(std::time::Duration::from_secs(10));
            return 1;
        }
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
    #[cfg(servo_engine)]
    if args[5] == "bootstrap" {
        use servo::ContentProcessError::{Connect, CreateChannel, SendChannel};
        let run = |token: &str| servo::try_run_content_process(token.into(), Default::default());
        assert!(
            matches!(run("invalid"), Err(Connect(e)) if e.kind() == std::io::ErrorKind::InvalidInput)
        );
        // No parent is listening. Only the ordinary child should reach the send.
        return match run("00000000-0000-0000-0000-000000000000") {
            Err(CreateChannel(e)) if e.raw_os_error() == Some(0x80070005_u32 as i32) => 36,
            Err(SendChannel(_)) => 32,
            other => panic!("unexpected bootstrap result: {other:?}"),
        };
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
    #[cfg(servo_engine)]
    let cases: &[_] = match args.as_slice() {
        [_, flag] if flag == "--bootstrap" => &[("bootstrap", false), ("bootstrap", true)],
        [_] => &[
            ("engine", false),
            ("engine", true),
            ("form", false),
            ("form", true),
        ],
        [_, flag] if flag == "--paint" => &[
            ("paint", false),
            ("paint", true),
            ("paint-disconnect", false),
            ("paint-disconnect", true),
            ("paint-stall", false),
            ("paint-stall", true),
        ],
        [_, flag] if flag == "--paint-ack" => &[
            ("paint", false),
            ("paint", true),
            ("paint-no-ack", false),
            ("paint-no-ack", true),
            ("paint-no-read", false),
            ("paint-no-read", true),
            ("paint-stale-ack", false),
            ("paint-stale-ack", true),
        ],
        _ => panic!("expected a marker path and optional --bootstrap, --paint or --paint-ack"),
    };
    #[cfg(not(servo_engine))]
    let cases = {
        assert_eq!(args.len(), 1, "expected the private marker path");
        &[("ipc", false), ("ipc", true)]
    };
    let marker = wide(&args[0]);
    for &(_case, sandboxed) in cases {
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
        #[cfg(servo_engine)]
        if let Some(expected) = match name {
            "bootstrap" => Some(if sandboxed { 36 } else { 32 }),
            "paint-disconnect" => Some(253),
            "paint-stall" => Some(252),
            "paint-no-read" => Some(41),
            "paint-no-ack" => Some(42),
            "paint-stale-ack" => Some(43),
            _ => None,
        } {
            assert_eq!(code, expected, "{name} sandboxed={sandboxed}");
            println!("sandboxed={sandboxed} rejected={name} code={code}");
            continue;
        }
        let stage = match code {
            #[cfg(content_channel)]
            0 => "unprivileged_content_channel_created",
            #[cfg(servo_engine)]
            0 if name == "paint" => "single_process_servo_frames_verified_and_dropped",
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
