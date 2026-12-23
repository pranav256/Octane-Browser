//! Link against the fork's matching servo and servo_base libraries without libtest.
//! This checks provider selection, not transport or renderer containment.
use std::cell::Cell;
use std::process::Command;
use std::rc::Rc;
use std::time::{Duration, Instant};

use dpi::PhysicalSize;
use servo::{
    RenderingContext, ServoBuilder, SoftwareRenderingContext, WebView, WebViewBuilder,
    WebViewDelegate,
};
use servo_base::id::{PipelineNamespace, PipelineNamespaceId};
use url::Url;

const MODE: &str = "OCTANE_WORKER_PROBE";
const REJECTION: &str = "script namespace broker not configured: NotConnected";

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
            for mode in ["constellation", "broker", "missing", "missing-notify"] {
                let output = Command::new(std::env::current_exe().unwrap())
                    .arg("--page")
                    .env(MODE, mode)
                    .output()
                    .unwrap();
                let trace = String::from_utf8_lossy(&output.stderr);
                eprintln!("{mode}: {}\n{trace}", output.status);
                assert!(trace.contains("content process "));
                if mode.starts_with("missing") {
                    assert_eq!(output.status.code(), Some(i32::from(mode == "missing")));
                    assert_eq!(
                        trace.contains("embedder notified"),
                        mode == "missing-notify"
                    );
                    assert!(trace.contains(REJECTION));
                    assert!(!trace.contains("panicked at"));
                    assert!(!trace.contains("worker timeout"));
                    assert!(!trace.contains("worker namespace "));
                    assert!(!trace.contains("result:40"));
                    continue;
                }
                assert!(output.status.success());
                assert!(trace.contains("result:40"));
                let requests: Vec<_> = trace
                    .lines()
                    .filter_map(|line| line.strip_prefix("worker namespace "))
                    .collect();
                if mode == "broker" {
                    assert_eq!(requests, ["10001", "10002"]);
                } else {
                    assert!(requests.is_empty());
                }
            }
        }
        [flag] if flag == "--page" => run_page(),
        [flag, token] if flag == "--content-process" => {
            eprintln!("content process {}", std::process::id());
            if std::env::var(MODE).unwrap() == "broker" {
                // Test-only IDs, isolated to this single-page process.
                let mut next = 10000;
                PipelineNamespace::set_installer_broker(move || {
                    assert!(std::thread::current().name().unwrap().starts_with("WW:"));
                    next += 1;
                    eprintln!("worker namespace {next}");
                    Ok(PipelineNamespaceId(next))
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
        if title.as_deref() == Some("result:40") {
            eprintln!("result:40");
            return;
        }
        assert!(Instant::now() < deadline, "worker timeout: {title:?}");
    }
}
