//! Fork-only probe. Run each mode in a fresh process; WindowGLContext is global.
#[path = "../../servo/ports/servoshell/desktop/accelerated_gl_media.rs"]
mod accelerated_gl_media;

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use dpi::PhysicalSize;
use media::{GlContext, NativeDisplay, PlayerGLContext, WindowGLContext};
use raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use servo::accesskit::{Role, TreeUpdate};
use servo::{
    LoadStatus, Opts, Preferences, RenderingContext, ServoBuilder, SoftwareRenderingContext,
    WebView, WebViewBuilder, WebViewDelegate, WindowRenderingContext,
};
use winit::{event_loop::EventLoop, window::Window};

#[derive(Default)]
struct Ready(Cell<bool>);

impl WebViewDelegate for Ready {
    fn notify_accessibility_tree_update(&self, _: WebView, update: TreeUpdate) {
        if update
            .nodes
            .iter()
            .any(|(_, node)| node.role() == Role::TextRun && node.value() == Some("Ready"))
        {
            self.0.set(true);
        }
    }
}

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let (mode, multiprocess) = match args.as_slice() {
        [flag, token] if flag == "--content-process" => {
            eprintln!("content process {}", std::process::id());
            servo::run_content_process(token.clone(), servo::ContentProcessParameters::default());
            return;
        }
        [mode] => (mode, false),
        [mode, flag] if mode == "servoshell" && flag == "--multiprocess" => (mode, true),
        _ => panic!("expected software, window or servoshell [--multiprocess]"),
    };
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let size = PhysicalSize::new(640, 480);
    let event_loop;
    let window;
    let context: Rc<dyn RenderingContext> = match mode.as_str() {
        "software" => Rc::new(SoftwareRenderingContext::new(size).unwrap()),
        "window" | "servoshell" => {
            event_loop = EventLoop::new().unwrap();
            let attributes = Window::default_attributes()
                .with_visible(false)
                .with_inner_size(size);
            // This Windows probe needs a hidden HWND, not a second application event loop.
            #[allow(deprecated)]
            let hidden = event_loop.create_window(attributes).unwrap();
            window = hidden;
            let context = WindowRenderingContext::new(
                event_loop.display_handle().unwrap(),
                window.window_handle().unwrap(),
                window.inner_size(),
            )
            .unwrap();
            if mode == "servoshell" {
                let (device, gl) = context.surfman_details();
                accelerated_gl_media::setup_gl_accelerated_media(device, gl);
            }
            Rc::new(context)
        }
        _ => panic!("unknown mode"),
    };
    context.make_current().unwrap();
    let prefs = Preferences {
        accessibility_enabled: multiprocess,
        ..Preferences::default()
    };
    assert!(!prefs.media_glvideo_enabled);
    let servo = ServoBuilder::default()
        .opts(Opts {
            multiprocess,
            ..Opts::default()
        })
        .preferences(prefs)
        .build();
    let before = WindowGLContext::get();
    let url = url::Url::parse("data:text/html,Ready").unwrap();
    let ready = Rc::new(Ready::default());
    let view = WebViewBuilder::new(&servo, context)
        .delegate(ready.clone())
        .url(url.clone())
        .build();
    if multiprocess {
        view.set_accessibility_active(true);
    }
    let deadline = Instant::now() + Duration::from_secs(15);
    while view.load_status() != LoadStatus::Complete
        || view.url().as_ref() != Some(&url)
        || (multiprocess && !ready.0.get())
    {
        assert!(Instant::now() < deadline, "local navigation timed out");
        servo.spin_event_loop();
        std::thread::park_timeout(Duration::from_millis(2));
    }
    if multiprocess {
        println!("multiprocess=true sandboxed=false accessible_text=Ready");
    }

    // Inspect the embedder's original context, not the child's serialized copy.
    let after = WindowGLContext::get();
    for snapshot in [&before, &after] {
        assert!(snapshot.glplayer_thread_sender.is_none());
        assert!(matches!(snapshot.get_gl_context(), GlContext::Unknown));
        assert!(matches!(
            snapshot.get_native_display(),
            NativeDisplay::Unknown
        ));
    }
    let encoded = postcard::to_stdvec(&after).unwrap();
    assert_eq!(postcard::to_stdvec(&before).unwrap(), encoded);
    let decoded: WindowGLContext = postcard::from_bytes(&encoded).unwrap();
    let egl_context = matches!(decoded.context, GlContext::Egl(value) if value != 0);
    let egl_display = matches!(decoded.display, NativeDisplay::Egl(value) if value != 0);
    println!(
        "mode={mode} loaded=true glvideo=false sender=false egl_context={egl_context} egl_display={egl_display} bytes={}",
        encoded.len()
    );
    if mode == "servoshell" {
        assert!(egl_context && egl_display);
    } else {
        assert_eq!(
            encoded,
            postcard::to_stdvec(&WindowGLContext::inactive()).unwrap()
        );
    }
}
