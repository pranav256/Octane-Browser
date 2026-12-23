//! Link against matching servo, servo_constellation and servo_base without libtest.
//! This checks real worker transport in unsandboxed content, not renderer containment.
mod windows_frame;
mod windows_namespace_pipe;

use std::cell::Cell;
use std::io::{self, Read, Write};
use std::os::windows::io::AsHandle;
use std::process::Command;
use std::rc::Rc;
use std::sync::Mutex;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use dpi::PhysicalSize;
use servo::{
    RenderingContext, ServoBuilder, SoftwareRenderingContext, WebView, WebViewBuilder,
    WebViewDelegate,
};
use servo_base::generic_channel::{self, GenericSender};
use servo_base::id::{PipelineNamespace, PipelineNamespaceRequest};
use servo_constellation::EventLoop;
use url::Url;
use windows_frame::{FRAME, OK, frame};
use windows_namespace_pipe::{
    ALLOCATE, RECEIVE, REPLY_PORT, REQUEST_PORT, provider, wait_for_frame,
};

const MODE: &str = "OCTANE_WORKER_PROBE";
const REJECTION: &str = "script namespace broker not configured: NotConnected";
static BROKER: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);

fn fails_second_worker(mode: &str) -> bool {
    matches!(mode, "disconnect" | "silent")
}

fn open_broker(
    requests: GenericSender<PipelineNamespaceRequest>,
) -> io::Result<(io::PipeReader, io::PipeWriter)> {
    let (mut input, tx) = io::pipe()?;
    let (rx, mut output) = io::pipe()?;
    let mode = std::env::var(MODE).unwrap();
    let mut slot = BROKER.lock().unwrap();
    assert!(slot.is_none());
    *slot = Some(std::thread::Builder::new().spawn(move || {
        let (reply, ids) = generic_channel::channel().unwrap();
        let deadline = Instant::now() + Duration::from_secs(15);
        for index in 0..2 {
            let mut command = [0; FRAME];
            wait_for_frame(&input, deadline).unwrap();
            input.read_exact(&mut command).unwrap();
            assert_eq!(command, frame(ALLOCATE, REQUEST_PORT, &[]));
            if index == 1 && mode == "disconnect" {
                eprintln!("broker disconnected");
                return;
            }
            requests
                .send(PipelineNamespaceRequest(reply.clone()))
                .unwrap();
            output.write_all(&frame(OK, REQUEST_PORT, &[])).unwrap();
            wait_for_frame(&input, deadline).unwrap();
            input.read_exact(&mut command).unwrap();
            assert_eq!(command, frame(RECEIVE, REPLY_PORT, &[]));
            let id = ids
                .try_recv_timeout(Duration::from_secs(1))
                .unwrap_or_else(|_| panic!("no namespace from Constellation"));
            if index == 1 && mode == "silent" {
                // Hold the reply open until child shutdown. No retry may reach the pipe.
                eprintln!("withheld namespace {}", id.0);
                let closed = wait_for_frame(&input, deadline).unwrap_err();
                assert_eq!(closed.kind(), io::ErrorKind::BrokenPipe);
                return;
            }
            eprintln!("parent namespace {}", id.0);
            output
                .write_all(&frame(OK, REPLY_PORT, &id.0.to_le_bytes()))
                .unwrap();
        }
    })?);
    Ok((rx, tx))
}

#[derive(Default)]
struct Startup(Cell<bool>);

impl WebViewDelegate for Startup {
    fn notify_crashed(&self, _: WebView, reason: String, _: Option<String>) {
        assert_eq!(reason, REJECTION);
        self.0.set(true);
    }
}

const PAGE: &str = r#"data:text/html,<title>waiting</title><script>
const source = new Blob(['onmessage = e => postMessage(e.data * 2)'], {type:'text/javascript'});
const url = URL.createObjectURL(source);
function run(value) {
    const worker = new Worker(url);
    worker.onmessage = e => {
        worker.terminate();
        if (value === 10) run(e.data);
        else document.title = 'result:' + e.data;
    };
    worker.onerror = () => document.title = 'worker error';
    worker.postMessage(value);
}
run(10);
</script>"#;

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [] => {
            for mode in [
                "constellation",
                "broker",
                "disconnect",
                "silent",
                "missing",
                "missing-notify",
            ] {
                let output = Command::new(std::env::current_exe().unwrap())
                    .arg("--page")
                    .env(MODE, mode)
                    .output()
                    .unwrap();
                let trace = String::from_utf8_lossy(&output.stderr);
                eprintln!("{mode}: {}\n{trace}", output.status);
                assert!(trace.contains("content process "));
                assert!(!trace.contains("panicked at"));
                assert!(!trace.contains("worker timeout"));
                if mode.starts_with("missing") {
                    assert_eq!(output.status.code(), Some(i32::from(mode == "missing")));
                    assert_eq!(
                        trace.contains("embedder notified"),
                        mode == "missing-notify"
                    );
                    assert!(trace.contains(REJECTION));
                    assert!(!trace.contains("worker namespace "));
                    assert!(!trace.contains("result:40"));
                    continue;
                }
                assert!(output.status.success());
                assert_eq!(trace.contains("result:40"), !fails_second_worker(mode));
                let requests: Vec<_> = trace
                    .lines()
                    .filter_map(|line| line.strip_prefix("worker namespace "))
                    .collect();
                let issued: Vec<_> = trace
                    .lines()
                    .filter_map(|line| line.strip_prefix("parent namespace "))
                    .collect();
                assert_eq!(requests, issued);
                assert_eq!(trace.contains("broker joined"), mode != "constellation");
                match mode {
                    "broker" => {
                        assert_eq!(requests.len(), 2);
                        assert_ne!(requests[0], requests[1]);
                    }
                    "disconnect" | "silent" => {
                        assert_eq!(requests.len(), 1);
                        if mode == "disconnect" {
                            assert!(trace.contains("broker disconnected"));
                            assert!(trace.contains("namespace unset: BrokenPipe, retired"));
                        } else {
                            assert!(trace.contains("withheld namespace "));
                            assert!(trace.contains("namespace unset: TimedOut, retired"));
                        }
                        assert!(trace.contains("worker error"));
                    }
                    _ => assert!(requests.is_empty()),
                }
            }
        }
        [flag] if flag == "--page" => {
            run_page();
            if let Some(broker) = BROKER.lock().unwrap().take() {
                broker.join().unwrap();
                eprintln!("broker joined");
            }
        }
        [flag, token] if flag == "--content-process" => {
            eprintln!("content process {}", std::process::id());
            let mode = std::env::var(MODE).unwrap();
            if mode == "broker" || fails_second_worker(&mode) {
                let mut allocate = provider(
                    io::stdout()
                        .as_handle()
                        .try_clone_to_owned()
                        .unwrap()
                        .into(),
                    io::stdin().as_handle().try_clone_to_owned().unwrap().into(),
                );
                PipelineNamespace::set_installer_broker(move || {
                    assert!(std::thread::current().name().unwrap().starts_with("WW:"));
                    let result = allocate();
                    match &result {
                        Ok(id) => eprintln!("worker namespace {}", id.0),
                        Err(error) => {
                            servo_base::id::PIPELINE_NAMESPACE
                                .with(|slot| assert!(slot.get().is_none()));
                            assert_eq!(allocate().unwrap_err().kind(), io::ErrorKind::NotConnected);
                            eprintln!("namespace unset: {:?}, retired", error.kind());
                        }
                    }
                    result
                })
                .unwrap();
            }
            servo::run_content_process(token.clone(), servo::ContentProcessParameters::default());
        }
        _ => panic!("unexpected probe arguments"),
    }
}

fn run_page() {
    let mode = std::env::var(MODE).unwrap();
    if mode == "broker" || fails_second_worker(&mode) {
        EventLoop::set_namespace_broker(open_broker).unwrap();
    }
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let context = Rc::new(SoftwareRenderingContext::new(PhysicalSize::new(640, 480)).unwrap());
    context.make_current().unwrap();
    let servo = ServoBuilder::default()
        .opts(servo::Opts {
            multiprocess: true,
            brokered_script_namespaces: mode != "constellation",
            hard_fail: mode != "missing-notify",
            ..servo::Opts::default()
        })
        .build();
    let startup = Rc::new(Startup::default());
    let view = WebViewBuilder::new(&servo, context)
        .delegate(startup.clone())
        .url(Url::parse(PAGE).unwrap())
        .build();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        servo.spin_event_loop();
        if startup.0.get() {
            assert_eq!(mode, "missing-notify");
            eprintln!("embedder notified");
            return;
        }
        let title = view.page_title();
        if title.as_deref() == Some("worker error") {
            assert!(fails_second_worker(&mode));
            eprintln!("worker error");
            return;
        }
        if title.as_deref() == Some("result:40") {
            assert!(!fails_second_worker(&mode));
            eprintln!("result:40");
            return;
        }
        assert!(Instant::now() < deadline, "worker timeout: {title:?}");
    }
}
