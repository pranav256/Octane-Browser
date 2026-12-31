#[cfg(not(windows))]
fn main() {
    eprintln!("This native download probe requires Windows WebView2.");
    std::process::exit(1);
}

#[cfg(windows)]
fn main() {
    use volteia::downloads::Manager;
    use std::{
        io::{Read, Write},
        net::TcpListener,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        time::{Duration, Instant},
    };
    use tao::{
        event::Event,
        event_loop::{ControlFlow, EventLoopBuilder},
        window::WindowBuilder,
    };
    use wry::{WebContext, WebView, WebViewBuilder};

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let sent = Arc::new(AtomicUsize::new(0));
    let counter = sent.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let counter = counter.clone();
            std::thread::spawn(move || {
                let mut stream = stream.unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut bytes = [0; 4096];
                let count = stream.read(&mut bytes).unwrap_or(0);
                if count == 0 {
                    return;
                }
                let request = String::from_utf8_lossy(&bytes[..count]);
                let cancel = request.starts_with("GET /cancel.bin ");
                let broken = request.starts_with("GET /broken.bin ");
                let length = if cancel { 8 * 1024 * 1024 } else { 256 * 1024 };
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=fixture.bin\r\nContent-Length: {length}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n"
                );
                for _ in 0..if broken { 1 } else { length / 16384 } {
                    if stream.write_all(&[0x5a; 16384]).is_err() {
                        break;
                    }
                    if cancel {
                        counter.fetch_add(16384, Ordering::SeqCst);
                    }
                    std::thread::sleep(Duration::from_millis(35));
                }
            });
        }
    });
    let root = std::env::temp_dir().join(format!("volteia-download-probe-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    println!("Isolated fixture profile: {}", root.display());
    let event_loop = EventLoopBuilder::<()>::with_user_event().build();
    let window = WindowBuilder::new()
        .with_visible(false)
        .with_title("Volteia isolated download probe")
        .build(&event_loop)
        .unwrap();
    let proxy = event_loop.create_proxy();
    let manager = Manager::new(move || {
        let _ = proxy.send_event(());
    });
    let mut context = WebContext::new(Some(root.join("webview")));
    let mut page: Option<WebView> = None;
    let mut source_id = 0;
    let routes = [
        "decline.bin",
        "complete.bin",
        "cancel.bin",
        "broken.bin",
        "close-source.bin",
    ];
    let mut stage = 0;
    let mut started = false;
    let mut source_closed = false;
    let mut previous_id = 0;
    let mut current_id = None;
    let mut outcomes = vec![];
    let deadline = Instant::now() + Duration::from_secs(45);
    event_loop.run(move |event, _, control| {
        *control = ControlFlow::WaitUntil(deadline);
        match event {
            Event::NewEvents(_) if !started => {
                started = true;
                let view = WebViewBuilder::new_with_web_context(&mut context).with_html("<!doctype html><title>Download source</title>").with_visible(false).build_as_child(&window).unwrap();
                source_id = manager.attach(&view).unwrap();
                view.load_url(&format!("http://{address}/{}", routes[stage])).unwrap();
                page = Some(view);
            }
            Event::UserEvent(()) => {
                manager.reap();
                if let Some(error) = manager.take_error() { panic!("{error}"); }
                if let Some(entry) = manager.pending() {
                    assert!(entry.id > previous_id, "IDs must remain unique for repeated names and origins");
                    previous_id = entry.id;
                    current_id = Some(entry.id);
                    assert_eq!(entry.name, "fixture.bin");
                    assert_eq!(entry.source, format!("http://{address}"));
                    let destination = (stage != 0).then(|| root.join(format!("saved-Δ-λ-{stage}.bin")));
                    manager.resolve(entry.id, destination).unwrap();
                }
                let entries = manager.entries();
                let Some(entry) = entries.iter().find(|entry| Some(entry.id) == current_id) else { return; };
                if stage == 2 && entry.state == "downloading" && entry.received >= 65536 {
                    manager.cancel(entry.id).unwrap();
                    return;
                }
                if stage == 4 && entry.state == "downloading" && entry.received >= 65536 && !source_closed {
                    manager.close_view(source_id, page.take().unwrap()).unwrap();
                    assert_eq!(manager.retained_views(), 1);
                    source_closed = true;
                    println!("Closed source view during transfer");
                }
                if entry.state == "choosing" || entry.state == "downloading" { return; }
                let expected = match stage { 0 | 2 => "cancelled", 3 => "interrupted", _ => "completed" };
                assert_eq!(entry.state, expected, "Unexpected native download outcome in stage {stage}: {:?}", entry.detail);
                if expected == "completed" {
                    assert_eq!(std::fs::read(root.join(format!("saved-Δ-λ-{stage}.bin"))).unwrap(), vec![0x5a; 256 * 1024]);
                    assert_eq!(entry.received, 256 * 1024);
                }
                if stage == 0 { assert!(!root.join("fixture.bin").exists()); }
                if stage == 2 { assert!(sent.load(Ordering::SeqCst) < 8 * 1024 * 1024, "Cancel must stop the native request before the whole payload is sent"); }
                println!("PASS {} -> {} ({} bytes)", routes[stage], entry.state, entry.received);
                outcomes.push(serde_json::json!({"route":routes[stage],"state":entry.state,"received":entry.received}));
                stage += 1;
                current_id = None;
                if stage == routes.len() {
                    assert!(source_closed);
                    assert_eq!(manager.entries().len(), routes.len(), "Native retries must not leave duplicate live entries");
                    assert_eq!(manager.active(), 0);
                    manager.reap();
                    assert_eq!(manager.retained_views(), 0);
                    manager.clear_finished();
                    assert!(manager.entries().is_empty());
                    assert!(root.join("saved-Δ-λ-1.bin").is_file());
                    std::fs::create_dir_all("artifacts").unwrap();
                    std::fs::write("artifacts/download-verification.json", serde_json::to_vec_pretty(&serde_json::json!({"platform":"Windows WebView2","savePicker":"destination selected by isolated fixture; native dialog not exercised","outcomes":outcomes,"sourceClosePreservedTransfer":true,"clearPreservedFiles":true})).unwrap()).unwrap();
                    println!("PASS native downloads: declined save, exact file bytes/Unicode path, cancel stops request, interrupted response, source tab close and clear-list file preservation. No native save picker or Explorer window was opened.");
                    *control = ControlFlow::Exit;
                } else {
                    let view = WebViewBuilder::new_with_web_context(&mut context).with_html("<!doctype html><title>Download source</title>").with_visible(false).build_as_child(&window).unwrap();
                    source_id = manager.attach(&view).unwrap();
                    view.load_url(&format!("http://{address}/{}", routes[stage])).unwrap();
                    page = Some(view);
                }
            }
            Event::MainEventsCleared if Instant::now() >= deadline => panic!("Download probe timed out at stage {stage}"),
            _ => { let _ = &page; }
        }
    });
}
