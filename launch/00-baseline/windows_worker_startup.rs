//! Link against matching servo, servo_constellation, servo_base and ipc_channel without libtest.
//! This checks real worker transport in unsandboxed content, not renderer containment.
mod windows_frame;
mod windows_namespace_pipe;
#[cfg(feature = "brokered-graph")]
mod windows_startup_graph;
#[cfg(feature = "brokered-graph")]
mod windows_worker_resources;

use std::cell::{Cell, RefCell};
use std::io::{self, Read, Write};
use std::os::windows::io::AsHandle;
use std::process::Command;
use std::rc::Rc;
use std::sync::Mutex;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use dpi::PhysicalSize;
use ipc_channel::ipc::{self, IpcReceiverSet, IpcSelectionResult, IpcSender};
use servo::accesskit::{Action, ActionRequest, Role, TreeUpdate};
use servo::{
    RenderingContext, ServoBuilder, SoftwareRenderingContext, WebView, WebViewBuilder,
    WebViewDelegate,
};
use servo_base::generic_channel::{self, ReceiveError, TryReceiveError};
use servo_base::id::{PipelineNamespace, PipelineNamespaceRequest};
use servo_constellation::{BrokerRequests, EventLoop, FromScriptLogger, UnprivilegedContent};
use url::Url;
use windows_frame::{FRAME, OK, frame};
use windows_namespace_pipe::{
    ALLOCATE, RECEIVE, REPLY_PORT, REQUEST_PORT, provider, wait_for_frame,
};

const ISOLATION: &str = "isolation-notify";
const MODE: &str = "VOLTEIA_WORKER_PROBE";
const REJECTION: &str = "script namespace broker not configured: NotConnected";
const BOOTSTRAP_FAILURE: &str = "Content process startup failed: Disconnected";
const PAYLOAD_INSPECTED: &str = "startup payload inspected by fixture";
static BROKERS: Mutex<Vec<JoinHandle<()>>> = Mutex::new(Vec::new());

fn process_handle_count() -> u32 {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut std::ffi::c_void;
        fn GetProcessHandleCount(process: *mut std::ffi::c_void, count: *mut u32) -> i32;
    }
    let mut count = 0;
    // SAFETY: the pseudo-handle identifies this process and count stays live for the call.
    assert_ne!(
        unsafe { GetProcessHandleCount(GetCurrentProcess(), &mut count) },
        0,
        "{}",
        io::Error::last_os_error()
    );
    count
}

fn disconnect_at(mode: &str) -> Option<usize> {
    match mode {
        "shared-manager-disconnect" => Some(0),
        "disconnect" | "shared-disconnect" => Some(1),
        _ => None,
    }
}

fn expects_worker_error(mode: &str) -> bool {
    mode == "silent" || disconnect_at(mode).is_some()
}

fn uses_broker(mode: &str) -> bool {
    matches!(mode, "broker" | "shared-broker" | ISOLATION) || expects_worker_error(mode)
}

fn open_broker(requests: BrokerRequests) -> io::Result<(io::PipeReader, io::PipeWriter)> {
    let (mut input, tx) = io::pipe()?;
    let (rx, mut output) = io::pipe()?;
    let mode = std::env::var(MODE).unwrap();
    let mut brokers = BROKERS.lock().unwrap();
    if mode == ISOLATION {
        // The sibling finishes both workers before we create the second WebView.
        let sibling = brokers.is_empty();
        output.write_all(&[u8::from(sibling)])?;
        if !sibling {
            return Ok((rx, tx));
        }
    }
    let page_only = mode.starts_with("shared-") && brokers.is_empty();
    brokers.push(std::thread::Builder::new().spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(15);
        if page_only {
            // The document hosts no dedicated workers. Only its SharedWorker process allocates.
            assert_eq!(
                wait_for_frame(&input, deadline).unwrap_err().kind(),
                io::ErrorKind::BrokenPipe
            );
            return;
        }
        let (reply, ids) = generic_channel::channel().unwrap();
        for index in 0..2 {
            let mut command = [0; FRAME];
            wait_for_frame(&input, deadline).unwrap();
            input.read_exact(&mut command).unwrap();
            assert_eq!(command, frame(ALLOCATE, REQUEST_PORT, &[]));
            if disconnect_at(&mode) == Some(index) {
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
        drop(reply);
        match ids.try_recv_timeout(Duration::from_secs(1)) {
            Err(TryReceiveError::ReceiveError(ReceiveError::Disconnected)) => (),
            Err(TryReceiveError::Empty) => panic!("namespace reply sender stayed open"),
            Err(TryReceiveError::ReceiveError(error)) => panic!("reply channel: {error:?}"),
            Ok(_) => panic!("unexpected namespace after broker shutdown"),
        }
    })?);
    Ok((rx, tx))
}

#[derive(Default)]
struct Startup(Cell<Option<servo::WebViewId>>, RefCell<Vec<TreeUpdate>>);

impl WebViewDelegate for Startup {
    fn notify_accessibility_tree_update(&self, _: WebView, update: TreeUpdate) {
        self.1.borrow_mut().push(update);
    }

    fn notify_crashed(&self, view: WebView, reason: String, _: Option<String>) {
        let mode = std::env::var(MODE).unwrap();
        assert!(
            !mode.starts_with("payload-graph-execute-")
                && !mode.starts_with("payload-graph-document-"),
            "graph execution failed: {reason}"
        );
        if mode == "payload-inspect-notify" || mode.starts_with("payload-graph-") {
            assert_eq!(reason, PAYLOAD_INSPECTED);
        } else if matches!(
            mode.as_str(),
            "early-exit-notify" | "payload-stall-notify" | "payload-drop-notify"
        ) {
            assert_eq!(reason, BOOTSTRAP_FAILURE);
        } else {
            assert_eq!(reason, REJECTION);
        }
        assert_eq!(self.0.replace(Some(view.id())), None, "duplicate crash");
        eprintln!("delegate crash {:?}: {reason}", view.id());
    }
}

const DOCUMENT_PAGE: &str =
    "data:text/html,<title>waiting</title><script>document.title='document:ready'</script>";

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

const SHARED_PAGE: &str = r#"data:text/html,<title>waiting</title><script>
const source = new Blob(['onconnect = e => e.ports[0].postMessage(40)'], {type:'text/javascript'});
const url = URL.createObjectURL(source);
function connect(name) {
    const worker = new SharedWorker(url, name);
    worker.onerror = () => {
        worker.port.close();
        if (location.hash && name === 'first') connect('second');
        else document.title = name === 'second' ? 'two worker errors' : 'worker error';
    };
    worker.port.onmessage = e => { worker.port.close(); document.title = 'result:' + e.data; };
}
connect('first');
</script>"#;

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    #[cfg(feature = "brokered-graph")]
    if windows_startup_graph::run(&args) {
        return;
    }
    match args.as_slice() {
        [flag] if flag == "--silent-parent" => {
            let (server, token) =
                ipc::IpcOneShotServer::<IpcSender<UnprivilegedContent>>::new().unwrap();
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || tx.send(server.accept().unwrap().1).unwrap());
            let mut child = Command::new(std::env::current_exe().unwrap())
                .arg("--await-content")
                .arg(token)
                .spawn()
                .unwrap();
            let Ok(_sender) = rx.recv_timeout(Duration::from_secs(5)) else {
                let _ = child.kill();
                child.wait().unwrap();
                panic!("child did not deliver its bootstrap sender");
            };
            eprintln!("parent accepted sender and withheld content");
            let start = Instant::now();
            while child.try_wait().unwrap().is_none() {
                if start.elapsed() >= Duration::from_secs(40) {
                    child.kill().unwrap();
                    child.wait().unwrap();
                    panic!("child still waiting for content after 40 seconds");
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            assert!(child.wait().unwrap().success());
        }
        [flag, token] if flag == "--await-content" => {
            let start = Instant::now();
            let result = servo::try_run_content_process(token.clone(), Default::default());
            eprintln!("content receive after {:?}: {result:?}", start.elapsed());
            let Err(servo::ContentProcessError::ReceiveContent(ipc_channel::IpcError::Io(e))) =
                result
            else {
                panic!("expected a receive error");
            };
            assert_eq!(e.kind(), io::ErrorKind::TimedOut);
            assert!((30..40).contains(&start.elapsed().as_secs()));
        }
        [] => {
            for mode in [
                "constellation",
                "broker",
                "disconnect",
                "silent",
                "shared-control",
                "shared-broker",
                "shared-disconnect",
                "shared-manager-disconnect",
                "missing",
                "missing-notify",
                ISOLATION,
                "early-exit",
                "early-exit-notify",
                "payload-read",
                "payload-inspect-notify",
                "payload-drop-notify",
                "payload-stall-notify",
            ] {
                let start = Instant::now();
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
                if mode == ISOLATION {
                    assert_eq!(trace.matches("delegate crash ").count(), 1);
                    let sibling_pid = trace
                        .lines()
                        .find_map(|line| line.strip_prefix("content process "))
                        .unwrap();
                    assert!(trace.lines().any(|line| {
                        line.strip_prefix("memory profiler retained sibling pid=")
                            == Some(sibling_pid)
                    }));
                    assert!(
                        trace.contains("owner crashes=1 sibling crashes=0 saved=42 title=after:42")
                    );
                    assert!(trace.contains("isolation shutdown complete"));
                } else if mode.starts_with("missing")
                    || mode.starts_with("early-exit")
                    || mode.ends_with("-notify")
                {
                    let notify = mode.ends_with("-notify");
                    assert_eq!(output.status.code(), Some(i32::from(!notify)));
                    assert_eq!(trace.contains("embedder notified"), notify);
                    if mode.starts_with("payload-") {
                        assert!(trace.contains("bootstrap sender delivered"));
                        assert!(!trace.contains("receiver watchdog"));
                        if mode == "payload-inspect-notify" {
                            assert!(trace.contains("payload_graph=ScriptEventLoop"));
                            assert!(trace.contains("prefs_bytes=262144 verified=true"));
                        }
                        let elapsed = start.elapsed();
                        eprintln!("{mode} elapsed: {elapsed:?}");
                        if mode == "payload-stall-notify" {
                            assert!((30..40).contains(&elapsed.as_secs()));
                        } else {
                            assert!(elapsed < Duration::from_secs(15));
                        }
                    } else if mode.starts_with("early-exit") {
                        assert!(trace.contains("exiting before connect"));
                    } else {
                        assert!(trace.contains(REJECTION));
                    }
                    assert!(!trace.contains("worker namespace "));
                    assert!(!trace.contains("result:40"));
                    continue;
                }
                assert!(output.status.success());
                assert_eq!(trace.contains("result:40"), !expects_worker_error(mode));
                let requests: Vec<_> = trace
                    .lines()
                    .filter_map(|line| line.strip_prefix("worker namespace "))
                    .collect();
                let issued: Vec<_> = trace
                    .lines()
                    .filter_map(|line| line.strip_prefix("parent namespace "))
                    .collect();
                assert_eq!(requests, issued);
                let children = if mode.starts_with("shared-") || mode == ISOLATION {
                    2
                } else {
                    1
                };
                assert_eq!(trace.matches("content process ").count(), children);
                assert_eq!(
                    trace.matches("broker joined").count(),
                    if mode == ISOLATION {
                        1
                    } else if uses_broker(mode) {
                        children
                    } else {
                        0
                    }
                );
                match mode {
                    "broker" | "shared-broker" | ISOLATION => {
                        assert_eq!(requests.len(), 2);
                        assert_ne!(requests[0], requests[1]);
                    }
                    _ if expects_worker_error(mode) => {
                        assert_eq!(trace.matches("namespace unset:").count(), 1);
                        if let Some(index) = disconnect_at(mode) {
                            assert_eq!(requests.len(), index);
                            assert!(trace.contains("broker disconnected"));
                            assert!(trace.contains("namespace unset: BrokenPipe, retired"));
                        } else {
                            assert_eq!(requests.len(), 1);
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
            let mode = std::env::var(MODE).unwrap();
            let timeout = Duration::from_secs(if mode == "payload-stall-notify" {
                45
            } else {
                30
            });
            let (done, wait) = std::sync::mpsc::channel();
            let watchdog = std::thread::spawn(move || {
                if let Err(std::sync::mpsc::RecvTimeoutError::Timeout) = wait.recv_timeout(timeout)
                {
                    eprintln!("page timeout including shutdown");
                    std::process::exit(1);
                }
            });
            run_page();
            for broker in BROKERS.lock().unwrap().drain(..) {
                broker.join().unwrap();
                eprintln!("broker joined");
            }
            done.send(()).unwrap();
            watchdog.join().unwrap();
            if mode == ISOLATION {
                eprintln!("isolation shutdown complete");
            }
        }
        [flag, token] if flag == "--content-process" => {
            eprintln!("content process {}", std::process::id());
            let mode = std::env::var(MODE).unwrap();
            #[cfg(feature = "brokered-graph")]
            if mode.starts_with("payload-graph-") {
                windows_startup_graph::forward(token.clone(), &mode);
                return;
            }
            if mode.starts_with("early-exit") {
                eprintln!("exiting before connect");
                std::process::exit(36);
            }
            if matches!(
                mode.as_str(),
                "payload-stall-notify" | "payload-drop-notify" | "payload-inspect-notify"
            ) {
                let (sender, receiver) = ipc::channel::<UnprivilegedContent>().unwrap();
                let bootstrap = IpcSender::connect(token.clone()).unwrap();
                if mode == "payload-inspect-notify" {
                    let mut receivers = IpcReceiverSet::new().unwrap();
                    let expected = receivers.add(receiver).unwrap();
                    let before = process_handle_count();
                    bootstrap.send(sender).unwrap();
                    eprintln!("bootstrap sender delivered");
                    let mut payload = None;
                    for event in receivers
                        .try_select_timeout(Duration::from_secs(5))
                        .unwrap()
                    {
                        match event {
                            IpcSelectionResult::MessageReceived(id, message) => {
                                assert_eq!(id, expected);
                                assert!(payload.replace(message).is_none());
                            }
                            IpcSelectionResult::ChannelClosed(id) => assert_eq!(id, expected),
                        }
                    }
                    let raw = process_handle_count();
                    assert!(raw > before);
                    let content = payload.unwrap().to::<UnprivilegedContent>().unwrap();
                    let UnprivilegedContent::ScriptEventLoop(info) = &content else {
                        panic!("expected the script startup graph");
                    };
                    assert!(content.opts().multiprocess);
                    let prefs_bytes = content
                        .prefs()
                        .dom_testbinding_preference_value_string_test
                        .len();
                    assert_eq!(prefs_bytes, 256 * 1024);
                    let received = process_handle_count();
                    assert!(received > before);
                    // The custom child skips script startup, so report its deliberate rejection.
                    FromScriptLogger::report_startup_failure(
                        &info.initial_script_state.script_to_constellation_sender,
                        info.initial_script_state.id,
                        PAYLOAD_INSPECTED.into(),
                    );
                    drop(content);
                    let dropped = process_handle_count();
                    assert!(dropped < received);
                    eprintln!(
                        "payload_graph=ScriptEventLoop handles_before={before} handles_raw={raw} handles_received={received} handles_dropped={dropped} prefs_bytes={prefs_bytes} verified=true"
                    );
                    return;
                }
                bootstrap.send(sender).unwrap();
                eprintln!("bootstrap sender delivered");
                if mode == "payload-stall-notify" {
                    std::thread::sleep(Duration::from_secs(45));
                    panic!("receiver watchdog");
                }
                drop(receiver);
                return;
            }
            let install = if mode == ISOLATION {
                let mut role = [0];
                io::stdin().read_exact(&mut role).unwrap();
                assert!(role[0] <= 1);
                role[0] == 1
            } else {
                uses_broker(&mode)
            };
            if install {
                let mut allocate = provider(
                    io::stdout()
                        .as_handle()
                        .try_clone_to_owned()
                        .unwrap()
                        .into(),
                    io::stdin().as_handle().try_clone_to_owned().unwrap().into(),
                );
                let mut first = true;
                PipelineNamespace::set_installer_broker(move || {
                    let thread = std::thread::current();
                    let name = thread.name().unwrap();
                    if mode.starts_with("shared-") {
                        if first {
                            assert_eq!(name, "SharedWorkerManager");
                        } else {
                            assert!(name.starts_with("SWW:"));
                        }
                    } else {
                        assert!(name.starts_with("WW:"));
                    }
                    first = false;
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

fn check_isolation(servo: servo::Servo, context: Rc<SoftwareRenderingContext>) {
    let deadline = Instant::now() + Duration::from_secs(15);
    let spin_until = |stage: &str, ready: &dyn Fn() -> bool| {
        while !ready() {
            assert!(Instant::now() < deadline, "isolation timeout: {stage}");
            servo.spin_event_loop();
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    let healthy = Rc::new(Startup::default());
    let sibling = WebViewBuilder::new(&servo, context.clone())
        .delegate(healthy.clone())
        .url(Url::parse(PAGE).unwrap())
        .build();
    spin_until("sibling workers", &|| {
        sibling.load_status() == servo::LoadStatus::Complete
            && sibling.page_title().as_deref() == Some("result:40")
    });
    let evaluate = |stage: &str, script: &str| {
        let done = Rc::new(Cell::new(false));
        let completed = done.clone();
        sibling.evaluate_javascript(script, move |value| {
            assert!(
                matches!(value, Ok(servo::JSValue::Boolean(true))),
                "{value:?}"
            );
            completed.set(true);
        });
        spin_until(stage, &|| done.get());
    };
    evaluate(
        "seed",
        "(window.saved = Number(document.title.slice(7))) === 40",
    );
    let content_pid = || {
        let (callback, reports) = generic_channel::GenericCallback::new_blocking().unwrap();
        servo.create_memory_report(callback);
        let pid = Cell::new(None);
        spin_until("memory report", &|| match reports.try_recv() {
            Ok(report) => {
                assert_eq!(report.results.len(), 2);
                let parent = report.results.iter().find(|p| p.is_main_process).unwrap();
                assert_eq!(parent.pid, std::process::id());
                assert!(!parent.reports.is_empty());
                let child = report.results.iter().find(|p| !p.is_main_process).unwrap();
                assert!(!child.reports.is_empty());
                pid.set(Some(child.pid));
                true
            }
            Err(TryReceiveError::Empty) => false,
            Err(TryReceiveError::ReceiveError(_)) => panic!("memory profiler disconnected"),
        });
        pid.get().unwrap()
    };
    let pid = content_pid();
    eprintln!("sibling {:?} result:40 saved=40 pid={pid}", sibling.id());

    let failed = Rc::new(Startup::default());
    let owner = WebViewBuilder::new(&servo, context)
        .delegate(failed.clone())
        .url(Url::parse("data:text/html,<title>unexpected startup</title>").unwrap())
        .build();
    assert_ne!(owner.id(), sibling.id());
    eprintln!("owner {:?}", owner.id());
    spin_until("owner crash", &|| {
        failed.0.get().is_some() || healthy.0.get().is_some()
    });
    assert_eq!(healthy.0.get(), None);
    assert_eq!(failed.0.get(), Some(owner.id()));
    evaluate(
        "sibling action",
        "document.title === 'result:40' && (document.title = 'after:' + (window.saved += 2)) === 'after:42'",
    );
    spin_until("title delivery", &|| {
        sibling.page_title().as_deref() == Some("after:42")
    });
    evaluate(
        "readback",
        "window.saved === 42 && document.title === 'after:42'",
    );
    // Keep both delegates registered while draining late notifications.
    let settle = Instant::now() + Duration::from_millis(500);
    spin_until("drain", &|| Instant::now() >= settle);
    assert_eq!(content_pid(), pid);
    eprintln!("memory profiler retained sibling pid={pid}");
    assert_eq!(healthy.0.get(), None);
    assert_eq!(failed.0.get(), Some(owner.id()));
    eprintln!("owner crashes=1 sibling crashes=0 saved=42 title=after:42");
}

fn run_page() {
    let mode = std::env::var(MODE).unwrap();
    let native_http = mode.starts_with("payload-graph-execute-provider-")
        && std::env::var("VOLTEIA_NATIVE_HTTP").as_deref() == Ok("1");
    let native_memory = mode.starts_with("payload-graph-execute-provider-")
        && std::env::var("VOLTEIA_NATIVE_MEMORY").as_deref() == Ok("1");
    let native = mode.starts_with("payload-graph-execute-provider-")
        && (std::env::var("VOLTEIA_NATIVE_LINK").as_deref() == Ok("1") || native_memory);
    if uses_broker(&mode) {
        EventLoop::set_namespace_broker(open_broker).unwrap();
    }
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let context = Rc::new(SoftwareRenderingContext::new(PhysicalSize::new(640, 480)).unwrap());
    context.make_current().unwrap();
    let mut preferences = servo::Preferences::default();
    preferences.accessibility_enabled = native;
    if mode.starts_with("payload-graph-document-")
        || mode == "payload-graph-execute-provider-sandbox"
        || native_http
    {
        preferences.intl_locale_override = "en-US".into();
    }
    if mode.starts_with("payload-") {
        // Force fragmented IPC rather than letting the entire message fit in the pipe.
        preferences.dom_testbinding_preference_value_string_test = "x".repeat(256 * 1024);
    }
    let servo = ServoBuilder::default()
        .preferences(preferences)
        .opts(servo::Opts {
            multiprocess: true,
            brokered_script_namespaces: uses_broker(&mode) || mode.starts_with("missing"),
            hard_fail: !mode.ends_with("-notify"),
            ..servo::Opts::default()
        })
        .build();
    if mode == ISOLATION {
        check_isolation(servo, context);
        return;
    }
    let startup = Rc::new(Startup::default());
    let document = mode.starts_with("payload-graph-document-");
    let http_url = mode
        .starts_with("payload-graph-document-http-")
        .then(|| std::env::var("VOLTEIA_FETCH_URL").unwrap());
    let target = if native_http {
        std::env::var("VOLTEIA_FETCH_URL").unwrap()
    } else {
        "%23confirmed".into()
    };
    let native_page = format!(
        "{PAGE}<a href='%23wrong'>Cancel</a><a aria-label='Continue' href='{target}'>Next</a>"
    );
    let mut url = Url::parse(if let Some(url) = &http_url {
        url
    } else if native {
        &native_page
    } else if document {
        DOCUMENT_PAGE
    } else if mode.starts_with("shared-") {
        SHARED_PAGE
    } else {
        PAGE
    })
    .unwrap();
    if mode == "shared-manager-disconnect" {
        url.set_fragment(Some("two-clients"));
    }
    let mut confirmed = url.clone();
    confirmed.set_fragment(Some("confirmed"));
    if native_http {
        confirmed = Url::parse(&target).unwrap();
    }
    let view = WebViewBuilder::new(&servo, context)
        .delegate(startup.clone())
        .url(url.clone())
        .build();
    view.set_accessibility_active(native);
    let mut action = None;
    let mut clicked = false;
    let deadline = Instant::now()
        + Duration::from_secs(if mode == "payload-stall-notify" {
            40
        } else {
            15
        });
    loop {
        servo.spin_event_loop();
        if native && !clicked {
            for update in startup.1.take() {
                if let Some((target_node, node)) = update
                    .nodes
                    .into_iter()
                    .find(|(_, node)| node.role() == Role::Link && node.label() == Some("Continue"))
                {
                    assert!(node.supports_action(Action::Click));
                    action = Some(ActionRequest {
                        action: Action::Click,
                        target_tree: update.tree_id,
                        target_node,
                        data: None,
                    });
                }
            }
        }
        if startup.0.get().is_some() {
            assert!(mode.ends_with("-notify"));
            eprintln!("embedder notified");
            return;
        }
        let title = view.page_title();
        if native_http && clicked && title.as_deref() == Some("document:ready") {
            assert_eq!(view.url().as_ref(), Some(&confirmed));
            eprintln!("startup_graph_native_http=verified role=Link label=Continue document=ready");
            eprintln!("result:40");
            return;
        }
        if let Some(error @ ("worker error" | "two worker errors")) = title.as_deref() {
            assert!(expects_worker_error(&mode));
            assert_eq!(
                error == "two worker errors",
                mode == "shared-manager-disconnect"
            );
            eprintln!("{error}");
            return;
        }
        if document && title.as_deref() == Some("document:ready") {
            eprintln!("document:ready");
            return;
        }
        if !document && title.as_deref() == Some("result:40") {
            assert!(!expects_worker_error(&mode));
            if native {
                if let Some(action) = action.take() {
                    assert!(!clicked);
                    assert_eq!(view.url().as_ref(), Some(&url));
                    servo.forward_accessibility_action(action);
                    clicked = true;
                    eprintln!("startup_graph_native_click=sent target={confirmed}");
                }
                assert!(
                    Instant::now() < deadline,
                    "native link timeout: clicked={clicked}"
                );
                if native_http || view.url().as_ref() != Some(&confirmed) {
                    continue;
                }
                assert!(clicked);
                eprintln!(
                    "startup_graph_native_link=verified role=Link label=Continue fragment=confirmed"
                );
            }
            if native_memory {
                let (callback, reports) = generic_channel::GenericCallback::new_blocking().unwrap();
                servo.create_memory_report(callback);
                let report = loop {
                    match reports.try_recv() {
                        Ok(report) => break report,
                        Err(TryReceiveError::Empty) => {
                            assert!(Instant::now() < deadline, "memory report timeout");
                            servo.spin_event_loop();
                            std::thread::sleep(Duration::from_millis(1));
                        }
                        Err(TryReceiveError::ReceiveError(_)) => {
                            panic!("memory profiler disconnected")
                        }
                    }
                };
                assert_eq!(report.results.len(), 2);
                let parent = report.results.iter().find(|r| r.is_main_process).unwrap();
                let child = report.results.iter().find(|r| !r.is_main_process).unwrap();
                assert_eq!(parent.pid, std::process::id());
                assert!(child.pid != 0 && child.pid != parent.pid);
                assert!(!parent.reports.is_empty() && !child.reports.is_empty());
                let child_bytes = child
                    .reports
                    .iter()
                    .fold(0usize, |sum, r| sum.saturating_add(r.size));
                assert!(child_bytes > 0);
                eprintln!(
                    "startup_graph_memory_report=verified parent_pid={} parent_reports={} child_pid={} child_reports={} child_bytes={child_bytes}",
                    parent.pid,
                    parent.reports.len(),
                    child.pid,
                    child.reports.len()
                );
            }
            eprintln!("result:40");
            return;
        }
        assert!(Instant::now() < deadline, "worker timeout: {title:?}");
    }
}
