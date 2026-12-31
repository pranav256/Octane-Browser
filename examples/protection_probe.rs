use volteia::protection;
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
#[cfg(windows)]
use wry::WebViewBuilderExtWindows;
use wry::{PageLoadEvent, WebContext, WebViewBuilder};

enum Signal {
    Installed(Result<String, String>),
    OptionsLoaded,
    Title(String),
    FixtureLoaded,
    Verified(String),
    Disabled(Result<String, String>),
    Enabled(Result<String, String>),
}

fn main() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let blocked_hits = Arc::new(AtomicUsize::new(0));
    let hits = blocked_hits.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut request = [0u8; 4096];
            let size = stream.read(&mut request).unwrap_or(0);
            let request = String::from_utf8_lossy(&request[..size]);
            let (mime, body) = if request.starts_with("GET /blocked-volteia.js ") {
                hits.fetch_add(1, Ordering::SeqCst);
                ("application/javascript", "window.blockedScriptRan=true;")
            } else if request.starts_with("GET /allowed-volteia.js ") {
                ("application/javascript", "window.allowedScriptRan=true;")
            } else {
                (
                    "text/html",
                    r#"<!doctype html><title>Volteia filter fixture</title><h1>Filter fixture</h1><script>window.blockedScriptRan=false;window.allowedScriptRan=false;</script><script src="/blocked-volteia.js"></script><script src="/allowed-volteia.js"></script>"#,
                )
            };
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    let root = std::env::temp_dir().join(format!("volteia-protection-{}", std::process::id()));
    let extension = protection::prepare(&root).unwrap();
    let event_loop = EventLoopBuilder::<Signal>::with_user_event().build();
    let window = WindowBuilder::new()
        .with_visible(false)
        .with_title("Volteia isolated blocking verification")
        .build(&event_loop)
        .unwrap();
    let mut context = WebContext::new(Some(root.join("webview")));
    let builder = WebViewBuilder::new_with_web_context(&mut context);
    #[cfg(windows)]
    let builder = builder.with_browser_extensions_enabled(true);
    let host = builder
        .with_html("<!doctype html><title>Volteia protection host</title>")
        .with_visible(false)
        .build_as_child(&window)
        .unwrap();
    let proxy = event_loop.create_proxy();
    let sender = proxy.clone();
    protection::load(&host, &extension, true, move |result| {
        let _ = sender.send_event(Signal::Installed(result));
    })
    .unwrap();
    let mut options: Option<wry::WebView> = None;
    let mut page: Option<wry::WebView> = None;
    let mut stage = 0;
    let mut options_url = String::new();
    let mut retry = None;
    let deadline = Instant::now() + Duration::from_secs(45);
    event_loop.run(move |event,_,control| {
        *control=ControlFlow::WaitUntil(retry.unwrap_or(deadline).min(deadline));
        match event {
            Event::UserEvent(Signal::Installed(result))=>{
                let id=result.expect("uBlock must install and enable");
                options_url=format!("chrome-extension://{id}/1p-filters.html");
                println!("Installed uBlock Origin {}",protection::VERSION);
                let sender=proxy.clone();let titles=proxy.clone();
                let builder=WebViewBuilder::new_with_web_context(&mut context);
                #[cfg(windows)]
                let builder=builder.with_browser_extensions_enabled(true);
                options=Some(builder.with_url(&options_url).with_visible(false)
                    .with_on_page_load_handler(move|event,url|{if matches!(event,PageLoadEvent::Finished) && url.contains("/1p-filters.html"){let _=sender.send_event(Signal::OptionsLoaded);}})
                    .with_document_title_changed_handler(move|title|{let _=titles.send_event(Signal::Title(title));})
                    .build_as_child(&window).unwrap());
            }
            Event::UserEvent(Signal::OptionsLoaded)=>{
                options.as_ref().unwrap().evaluate_script(protection::READINESS_SCRIPT).unwrap();
            }
            Event::UserEvent(Signal::Title(title)) if title=="VOLTEIA_PROTECTION_READY"=>{
                options.as_ref().unwrap().evaluate_script(include_str!("../tests/protection-init.js")).unwrap();
            }
            Event::UserEvent(Signal::Title(title)) if title=="VOLTEIA_FILTERS_READY"=>{
                println!("Filter engine loaded through upstream dashboard messaging");
                let sender=proxy.clone();let builder=WebViewBuilder::new_with_web_context(&mut context);
                #[cfg(windows)]
                let builder=builder.with_browser_extensions_enabled(true);
                page=Some(builder.with_url(format!("http://{address}/")).with_visible(false).with_on_page_load_handler(move|event,_|{if matches!(event,PageLoadEvent::Finished){let _=sender.send_event(Signal::FixtureLoaded);}}).build_as_child(&window).unwrap());
            }
            Event::UserEvent(Signal::Title(title)) if title.starts_with("VOLTEIA_FILTERS_ERROR")=>panic!("{title}"),
            Event::UserEvent(Signal::Title(title)) if title=="VOLTEIA_FILTERS_RETRY"||title=="VOLTEIA_PROTECTION_RETRY"=>{retry=Some(Instant::now()+Duration::from_millis(250));}
            Event::UserEvent(Signal::FixtureLoaded)=>{
                let view=page.as_ref().unwrap();
                view.zoom(1.2).unwrap();
                #[cfg(windows)]
                {
                    use windows::core::Interface;
                    use wry::WebViewExtWindows;
                    let mut zoom=0.0;
                    let core=view.webview().cast::<webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2_8>().unwrap();
                    // SAFETY: the fixture owns the controller on this UI thread.
                    unsafe {
                        view.controller().ZoomFactor(&mut zoom).unwrap();
                        assert!((zoom-1.2).abs()<0.001);
                        let mut muted=windows::core::BOOL::default();
                        core.SetIsMuted(true).unwrap();core.IsMuted(&mut muted).unwrap();assert!(muted.as_bool());
                        core.SetIsMuted(false).unwrap();core.IsMuted(&mut muted).unwrap();assert!(!muted.as_bool());
                    }
                }
                let sender=proxy.clone();view.evaluate_script_with_callback("JSON.stringify({blocked:window.blockedScriptRan,allowed:window.allowedScriptRan,found:window.find('Filter fixture',false,false,true,false,false,false),absent:window.find('no-such-volteia-text',false,false,true,false,false,false)})",move|raw|{let _=sender.send_event(Signal::Verified(raw));}).unwrap();
            }
            Event::UserEvent(Signal::Verified(raw))=>{
                let raw:String=serde_json::from_str(&raw).unwrap();let result:serde_json::Value=serde_json::from_str(&raw).unwrap();
                assert_eq!(result["allowed"],true,"Control script must load");
                assert_eq!(result["found"],true,"Native page find must locate visible fixture text");
                assert_eq!(result["absent"],false,"Native page find must reject missing text");
                assert_eq!(result["blocked"],stage==1,"Blocker must change the actual script outcome");
                assert_eq!(blocked_hits.load(Ordering::SeqCst),usize::from(stage>0),"Blocked request must not reach the local server");
                if stage==2 {println!("PASS full uBlock Origin blocks a network script before it reaches the server; allowed control loads; disabling restores the request; re-enabling blocks it again. Native find, zoom and mute APIs passed.");*control=ControlFlow::Exit;}
                else if stage==0 {let sender=proxy.clone();protection::load(&host,&extension,false,move|result|{let _=sender.send_event(Signal::Disabled(result));}).unwrap();}
                else {let sender=proxy.clone();protection::load(&host,&extension,true,move|result|{let _=sender.send_event(Signal::Enabled(result));}).unwrap();}
            }
            Event::UserEvent(Signal::Disabled(result))=>{result.unwrap();stage=1;page.as_ref().unwrap().reload().unwrap();}
            Event::UserEvent(Signal::Enabled(result))=>{result.unwrap();stage=2;options.as_ref().unwrap().load_url(&options_url).unwrap();}
            Event::MainEventsCleared if Instant::now()>=deadline=>panic!("Protection verification timed out"),
            Event::MainEventsCleared if retry.is_some_and(|at|Instant::now()>=at)=>{retry=None;options.as_ref().unwrap().load_url(&options_url).unwrap();}
            _=>{}
        }
    });
}
