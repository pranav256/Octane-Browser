#[cfg(windows)]
fn main() {
    use std::time::{Duration, Instant};
    use tao::{
        event::Event,
        event_loop::{ControlFlow, EventLoopBuilder},
        window::WindowBuilder,
    };
    use webview2_com::{
        Microsoft::Web::WebView2::Win32::ICoreWebView2_13,
        ProfileAddBrowserExtensionCompletedHandler,
    };
    use windows::core::{HSTRING, Interface};
    use wry::{WebContext, WebViewBuilder, WebViewBuilderExtWindows, WebViewExtWindows};

    let path = std::fs::canonicalize(
        std::env::args()
            .nth(1)
            .expect("Pass an unpacked extension path"),
    )
    .unwrap();
    let root = std::env::temp_dir().join(format!("volteia-extension-{}", std::process::id()));
    let event_loop = EventLoopBuilder::<Result<String, String>>::with_user_event().build();
    let window = WindowBuilder::new()
        .with_visible(false)
        .with_title("Volteia extension compatibility probe")
        .build(&event_loop)
        .unwrap();
    let mut context = WebContext::new(Some(root));
    let view = WebViewBuilder::new_with_web_context(&mut context)
        .with_browser_extensions_enabled(true)
        .with_html("<!doctype html><title>Extension probe</title>")
        .with_visible(false)
        .build_as_child(&window)
        .unwrap();
    let profile = unsafe {
        view.webview()
            .cast::<ICoreWebView2_13>()
            .unwrap()
            .Profile()
            .unwrap()
    };
    let profile = profile
        .cast::<webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Profile7>()
        .unwrap();
    let sender = event_loop.create_proxy();
    unsafe {
        profile
            .AddBrowserExtension(
                &HSTRING::from(path.as_path()),
                &ProfileAddBrowserExtensionCompletedHandler::create(Box::new(
                    move |status, extension| {
                        let result = status.map_err(|e| e.to_string()).and_then(|_| {
                            let extension = extension.ok_or("Missing extension result")?;
                            let mut id = windows::core::PWSTR::null();
                            extension.Id(&mut id).map_err(|e| e.to_string())?;
                            let id = webview2_com::take_pwstr(id);
                            Ok(id)
                        });
                        let _ = sender.send_event(result);
                        Ok(())
                    },
                )),
            )
            .unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(20);
    event_loop.run(move |event, _, control| {
        let _ = &view;
        *control = ControlFlow::WaitUntil(deadline);
        match event {
            Event::UserEvent(Ok(id)) => {
                println!("PASS extension installed id={id}");
                *control = ControlFlow::Exit;
            }
            Event::UserEvent(Err(error)) => {
                eprintln!("FAIL extension installation: {error}");
                std::process::exit(1);
            }
            Event::MainEventsCleared if Instant::now() >= deadline => {
                eprintln!("FAIL extension installation timed out");
                std::process::exit(1);
            }
            _ => {}
        }
    });
}

#[cfg(not(windows))]
fn main() {
    eprintln!("This native probe requires Windows.");
}
