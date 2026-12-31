use volteia::{
    memory::{self, Activity},
    protection,
};
use std::{
    collections::HashSet,
    io::BufRead,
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

const TABS: usize = 8;
const PAGE: &str = r#"<!doctype html><title>Volteia memory fixture</title><h1>Memory fixture</h1><label>Draft<input id="draft" value="Keep this draft"></label><script>window.volteiaPayload=new Uint8Array(12*1024*1024);window.volteiaPayload.fill(37);</script>"#;

#[derive(Debug)]
enum Signal {
    Start,
    Protection(Result<String, String>),
    ProtectionLoaded,
    ProtectionTitle(String),
    Loaded(usize),
    Prepared(usize, bool),
    Slept(bool),
    Verify,
    Verified(bool),
}

fn main() {
    let mode = std::env::args().nth(1).unwrap_or_default();
    assert!(
        ["baseline", "saving", "saving-blocker"].contains(&mode.as_str()),
        "Use memory_probe baseline|saving|saving-blocker"
    );
    let saving = mode != "baseline";
    let blocking = mode == "saving-blocker";
    let root = std::env::temp_dir().join(format!("volteia-memory-{}", std::process::id()));
    println!("Profile: {}", root.display());
    let event_loop = EventLoopBuilder::<Signal>::with_user_event().build();
    let window = WindowBuilder::new()
        .with_visible(false)
        .with_title("Volteia isolated memory probe")
        .build(&event_loop)
        .unwrap();
    let mut context = WebContext::new(Some(root.join("pages")));
    let mut separate = WebContext::new(Some(root.join("chrome")));
    let builder =
        WebViewBuilder::new_with_web_context(if saving { &mut context } else { &mut separate });
    #[cfg(windows)]
    let builder = builder.with_browser_extensions_enabled(blocking);
    let chrome = builder
        .with_html(volteia::engine::chrome_html())
        .with_visible(false)
        .build_as_child(&window)
        .unwrap();
    let mut pages = Vec::new();
    let sender = event_loop.create_proxy();
    if blocking {
        let extension = protection::prepare(&root).unwrap();
        protection::load(&chrome, &extension, true, move |result| {
            let _ = sender.send_event(Signal::Protection(result));
        })
        .unwrap();
    } else {
        sender.send_event(Signal::Start).unwrap();
    }
    let sender = event_loop.create_proxy();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            if matches!(line.as_deref(), Ok("verify")) {
                let _ = sender.send_event(Signal::Verify);
                break;
            }
        }
    });
    let proxy = event_loop.create_proxy();
    let mut loaded = HashSet::new();
    let marker = format!("edited-draft-{}", rand::random::<u64>());
    let mut slept = 0;
    let mut verified = 0;
    let mut checker: Option<wry::WebView> = None;
    let mut checker_url = String::new();
    let mut retry = None;
    let deadline = Instant::now() + Duration::from_secs(45);
    let mut ready = false;
    event_loop.run(move|event,_,control|{
        *control=if ready {ControlFlow::Wait} else {ControlFlow::WaitUntil(retry.unwrap_or(deadline).min(deadline))};
        match event {
            Event::UserEvent(Signal::Protection(result)) => {
                let id=result.unwrap();
                checker_url=format!("chrome-extension://{id}/1p-filters.html");
                let loads=proxy.clone();let titles=proxy.clone();
                let builder=WebViewBuilder::new_with_web_context(&mut context);
                #[cfg(windows)]
                let builder=builder.with_browser_extensions_enabled(true);
                checker=Some(builder.with_url(&checker_url).with_visible(false)
                    .with_on_page_load_handler(move |event,url| {if matches!(event,PageLoadEvent::Finished)&&url.contains("/1p-filters.html"){let _=loads.send_event(Signal::ProtectionLoaded);}})
                    .with_document_title_changed_handler(move |title|{let _=titles.send_event(Signal::ProtectionTitle(title));})
                    .build_as_child(&window).unwrap());
            }
            Event::UserEvent(Signal::ProtectionLoaded) => {
                if let Some(checker)=&checker {checker.evaluate_script(protection::READINESS_SCRIPT).unwrap();}
            }
            Event::UserEvent(Signal::ProtectionTitle(title)) if title=="VOLTEIA_PROTECTION_READY" => {
                checker=None;retry=None;proxy.send_event(Signal::Start).unwrap();
            }
            Event::UserEvent(Signal::ProtectionTitle(title)) if title=="VOLTEIA_PROTECTION_RETRY" => {retry=Some(Instant::now()+Duration::from_millis(250));}
            Event::UserEvent(Signal::Start) => {
                for id in 0..TABS {
                    let sender=proxy.clone();
                    let builder=WebViewBuilder::new_with_web_context(&mut context);
                    #[cfg(windows)]
                    let builder=builder.with_browser_extensions_enabled(blocking);
                    pages.push(builder.with_html(PAGE).with_visible(false)
                        .with_on_page_load_handler(move |event,_|{if matches!(event,PageLoadEvent::Finished){let _=sender.send_event(Signal::Loaded(id));}})
                        .build_as_child(&window).unwrap());
                }
            }
            Event::UserEvent(Signal::Loaded(id))=>{
                let sender=proxy.clone();
                pages[id].evaluate_script_with_callback(&format!("document.getElementById('draft').value='{}';window.volteiaPayload[1024]=91;true",marker),move|raw|{let _=sender.send_event(Signal::Prepared(id,raw=="true"));}).unwrap();
            }
            Event::UserEvent(Signal::Prepared(id,success))=>{
                assert!(success,"Failed to prepare live page state");
                loaded.insert(id);
                if loaded.len()==TABS {
                    if saving {
                        for (id,page) in pages.iter().enumerate(){
                            let sender=proxy.clone();
                            memory::apply(page,if id+1==TABS{Activity::Foreground}else{Activity::Background},move|success|{let _=sender.send_event(Signal::Slept(success));}).unwrap();
                        }
                    }else{ready=true;println!("READY mode={mode} root={} loaded={TABS}",std::process::id());}
                }
            }
            Event::UserEvent(Signal::Slept(success))=>{
                assert!(success,"Runtime declined suspension; this sample is invalid");slept+=1;
                if slept==TABS-1{ready=true;println!("READY mode={mode} root={} loaded={TABS} sleeping={slept}",std::process::id());}
            }
            Event::UserEvent(Signal::Verify)=>{
                for page in &pages {
                    if saving{memory::apply(page,Activity::Foreground,|_|{}).unwrap();}
                    let sender=proxy.clone();
                    page.evaluate_script_with_callback(&format!("document.getElementById('draft').value==='{}' && window.volteiaPayload.length===12*1024*1024 && window.volteiaPayload[1024]===91",marker),move|raw|{let _=sender.send_event(Signal::Verified(raw=="true"));}).unwrap();
                }
            }
            Event::UserEvent(Signal::Verified(success))=>{
                assert!(success,"A page lost its draft or allocated state");verified+=1;
                if verified==TABS{println!("PASS {TABS} page drafts and allocations retained");*control=ControlFlow::Exit;}
            }
            Event::MainEventsCleared if !ready && Instant::now()>=deadline=>panic!("Memory fixture did not become ready"),
            Event::MainEventsCleared if retry.is_some_and(|at|Instant::now()>=at)=>{retry=None;checker.as_ref().unwrap().load_url(&checker_url).unwrap();}
            _=>{}
        }
    });
}
