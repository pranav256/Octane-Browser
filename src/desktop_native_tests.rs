use super::*;
use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    rc::Rc,
    thread::JoinHandle,
};
use tao::{
    event_loop::EventLoop,
    platform::{run_return::EventLoopExtRunReturn, windows::EventLoopBuilderExtWindows},
};

struct Server {
    address: SocketAddr,
    stopped: Arc<AtomicBool>,
    probes: Arc<std::sync::atomic::AtomicUsize>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let stopped = Arc::new(AtomicBool::new(false));
        let stop = stopped.clone();
        let probes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count_probes = probes.clone();
        let thread = std::thread::spawn(move || {
            for stream in listener.incoming() {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                let mut stream = stream.unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(1)))
                    .unwrap();
                let mut request = [0; 2048];
                let count = stream.read(&mut request).unwrap_or(0);
                if count == 0 {
                    continue;
                }
                if request[..count].starts_with(b"GET /probe") {
                    count_probes.fetch_add(1, Ordering::SeqCst);
                }
                let request_text = String::from_utf8_lossy(&request[..count]);
                let path = request_text.split_whitespace().nth(1).unwrap_or("/");
                let frame = path == "/frame";
                let second = path == "/second";
                let heading = if frame {
                    "Frame fixture"
                } else if second {
                    "Second fixture"
                } else {
                    "Native approval fixture"
                };
                let body = if frame {
                    format!(
                        r#"<!doctype html><meta charset="utf-8"><title>{heading}</title><h2>{heading}</h2><button id="frame-counter">Frame action</button><p id="frame-status">Frame count: 0</p><script>document.getElementById('frame-counter').onclick=()=>document.getElementById('frame-status').textContent='Frame count: 1';</script>"#
                    )
                } else {
                    format!(
                        r#"<!doctype html><meta charset="utf-8"><title>{heading}</title><h1>{heading}</h1><input placeholder="Write a note" value="private-field-fixture"><p id="note">No note yet.</p><select id="choice" aria-label="Choose color"><option value="red">Red</option><option value="blue">Blue</option></select><button id="counter">Increment counter</button><p id="count">Count: 0</p><button id="pay">Pay invoice</button><input type="password" value="private-password-fixture"><p hidden>hidden-fixture-text</p><p id="ipc-status"></p><script>let count=0;document.getElementById('counter').onclick=()=>document.getElementById('count').textContent='Count: '+(++count);document.querySelector('input').oninput=e=>document.getElementById('note').textContent='Note: '+e.target.value;document.getElementById('ipc-status').textContent='Page IPC available: '+!!window.ipc;</script>"#
                    )
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        Self {
            address,
            stopped,
            probes,
            thread: Some(thread),
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.address);
        let _ = self.thread.take().unwrap().join();
    }
}

struct Fixture {
    app: App,
    event_loop: EventLoop<Message>,
    paint_timings: Vec<f64>,
    production_pump: bool,
}

impl Fixture {
    fn new(directory: PathBuf, url: &str, production_pump: bool) -> Self {
        let event_loop = EventLoopBuilder::<Message>::with_user_event()
            .with_any_thread(true)
            .build();
        std::fs::create_dir_all(&directory).unwrap();
        let mut profile = Profile::load(&directory, &directory).unwrap();
        profile.settings.protection = false;
        for id in 2..=17 {
            profile.tabs.push(profile::Tab {
                id,
                url: format!("{url}restored-{id}"),
                title: format!("Restored {id}"),
                space: 0,
                pinned: false,
            });
        }
        profile.next_id = 18;
        profile.save(&directory).unwrap();
        let mut app = create_app(&event_loop, directory, false).unwrap();
        app.load_protection().unwrap();
        app.navigate(url).unwrap();
        let mut fixture = Self {
            app,
            event_loop,
            paint_timings: Vec::new(),
            production_pump,
        };
        fixture.until(|app| {
            app.chrome_ready
                && app
                    .views
                    .get(&app.profile.active)
                    .is_some_and(|view| !view.loading)
        });
        assert_eq!(fixture.app.profile.tabs.len(), 17);
        assert_eq!(
            fixture.app.views.len(),
            1,
            "Restored background tabs must not create renderer surfaces"
        );
        fixture
            .app
            .profile
            .tabs
            .retain(|tab| tab.id == fixture.app.profile.active);
        fixture
    }

    #[track_caller]
    fn until(&mut self, mut ready: impl FnMut(&mut App) -> bool) {
        let caller = std::panic::Location::caller();
        let deadline = Instant::now() + Duration::from_secs(35);
        let mut error = None;
        let mut done = false;
        self.event_loop.run_return(|event, _, control| {
            let interval = if self.production_pump {
                if self.app.chrome.page.animating()
                    || self
                        .app
                        .views
                        .values()
                        .any(|view| view.webview.page.animating())
                {
                    Some(Duration::from_millis(16))
                } else if self.app.pending.is_some()
                    || !self.app.waiting_reads.is_empty()
                    || !self.app.waits.is_empty()
                {
                    Some(Duration::from_millis(250))
                } else {
                    None
                }
            } else {
                Some(Duration::from_millis(10))
            };
            *control = ControlFlow::WaitUntil(interval.map_or(deadline, |interval| {
                (Instant::now() + interval).min(deadline)
            }));
            let cleared = matches!(event, Event::MainEventsCleared);
            if let Event::UserEvent(message) = event {
                let publish = !matches!(message, Message::Wake | Message::Paint(_));
                let paint = matches!(message, Message::Paint(_));
                let started = Instant::now();
                if let Err(failure) = self.app.handle(message) {
                    error = Some(failure);
                }
                if paint {
                    self.paint_timings
                        .push(started.elapsed().as_secs_f64() * 1000.0);
                }
                if publish {
                    self.app.publish();
                }
            } else if matches!(
                event,
                Event::WindowEvent {
                    event: WindowEvent::Resized(_),
                    ..
                }
            ) {
                self.app.layout().unwrap();
            }
            if cleared {
                self.app.context.servo.spin_event_loop();
                self.app.poll_waits();
                done = ready(&mut self.app);
                if !done && Instant::now() >= deadline {
                    error = Some("Hidden native workflow timed out.".into());
                }
                if done || error.is_some() {
                    *control = ControlFlow::Exit;
                }
            }
        });
        assert!(
            error.is_none(),
            "{error:?} at {}:{}; active={}, views={:?}, pending={}, error={:?}",
            caller.file(),
            caller.line(),
            self.app.profile.active,
            self.app
                .views
                .iter()
                .map(|(id, view)| (*id, view.loading))
                .collect::<Vec<_>>(),
            self.app.pending.is_some(),
            self.app.error
        );
        assert!(done);
    }

    fn request(&self, tool: &str, arguments: Value) -> mpsc::Receiver<bridge::Outcome> {
        let directory = self.app.directory.clone();
        let action = Action {
            tool: tool.into(),
            arguments,
        };
        let (reply, result) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = reply.send(bridge::call(&directory, action));
        });
        result
    }

    #[track_caller]
    fn finish(&mut self, result: mpsc::Receiver<bridge::Outcome>) -> bridge::Outcome {
        let mut outcome = None;
        self.until(|_| {
            outcome = result.try_recv().ok();
            outcome.is_some()
        });
        outcome.unwrap()
    }

    #[track_caller]
    fn read(&mut self) -> Value {
        let result = self.request("browser_read", json!({}));
        self.finish(result).unwrap()
    }

    fn decide(&mut self, allow: bool, result: &mpsc::Receiver<bridge::Outcome>) {
        self.until(|app| app.pending.is_some());
        assert_eq!(self.app.pending.as_ref().unwrap().request.source, "MCP");
        assert!(
            matches!(result.try_recv(), Err(mpsc::TryRecvError::Empty)),
            "Mutation returned before approval."
        );
        let button = if allow { "approve" } else { "deny" };
        let (reply, received) = mpsc::channel();
        self.app.chrome.evaluate_script_with_callback(&format!("(() => {{const card=document.getElementById('approval');if(card.hidden) return false;document.getElementById('{button}').click();return true;}})()"), move |raw| { let _ = reply.send(raw); }).unwrap();
        let mut clicked = None;
        self.until(|_| {
            clicked = received.try_recv().ok();
            clicked.is_some()
        });
        assert_eq!(
            clicked.unwrap(),
            "true",
            "Production approval card must be visible in its hidden fixture parent."
        );
    }

    fn page_script(&mut self, script: &str) -> Value {
        let (reply, received) = mpsc::channel();
        self.app.views[&self.app.profile.active]
            .webview
            .evaluate_script_with_callback(script, move |raw| {
                let _ = reply.send(raw);
            })
            .unwrap();
        let mut result = None;
        self.until(|_| {
            result = received.try_recv().ok();
            result.is_some()
        });
        serde_json::from_str(&result.unwrap()).unwrap()
    }

    fn chrome_script(&mut self, script: &str) -> Value {
        let (reply, received) = mpsc::channel();
        self.app
            .chrome
            .evaluate_script_with_callback(script, move |raw| {
                let _ = reply.send(raw);
            })
            .unwrap();
        let mut result = None;
        self.until(|_| {
            result = received.try_recv().ok();
            result.is_some()
        });
        serde_json::from_str(&result.unwrap()).unwrap()
    }

    #[track_caller]
    fn wait_script(&mut self, tab: Option<u64>, script: &str) {
        let page = tab
            .map_or(&self.app.chrome, |id| &self.app.views[&id].webview)
            .page
            .clone();
        let (reply, received) = mpsc::channel();
        let mut evaluating = false;
        self.until(|_| {
            if let Ok(ready) = received.try_recv() {
                if ready {
                    return true;
                }
                evaluating = false;
            }
            if !evaluating {
                let reply = reply.clone();
                page.evaluate_javascript(script, move |value| {
                    let _ = reply.send(matches!(value, Ok(servo::JSValue::Boolean(true))));
                });
                evaluating = true;
            }
            false
        });
    }

    fn capture(&mut self, state: &str, width: u32) {
        self.app
            .window
            .set_inner_size(tao::dpi::LogicalSize::new(width, 920));
        self.until(|app| {
            (app.window.inner_size().width as f64 / app.window.scale_factor()).round() as u32
                == width
        });
        self.app.publish();
        assert_eq!(
            self.chrome_script("innerWidth").as_f64(),
            Some(width as f64)
        );
        self.wait_script(None, "Array.from(document.querySelectorAll('img.icon,img.volteia-logo')).every(e=>e.complete&&e.naturalWidth>0)");
        assert_eq!(self.chrome_script("document.querySelectorAll('img.volteia-logo').length===3&&document.documentElement.scrollWidth<=innerWidth"), true, "Brand assets must decode without horizontal overflow");
        if state.ends_with("settings") {
            assert_eq!(self.chrome_script("(() => {const d=document.getElementById('settings-dialog'),r=d.getBoundingClientRect(),b=document.querySelector('#settings-form .primary').getBoundingClientRect();return r.top>=0&&r.bottom<=innerHeight&&b.top>=r.top&&b.bottom<=r.bottom;})()"), true, "Settings actions must remain inside the visible dialog");
        }
        let (reply, received) = mpsc::channel();
        self.app.chrome.page.take_screenshot(None, move |result| {
            let _ = reply.send(result.map(|_| ()).map_err(|error| format!("{error:?}")));
        });
        let mut rendered = None;
        self.until(|_| {
            rendered = received.try_recv().ok();
            rendered.is_some()
        });
        rendered.unwrap().unwrap();
        self.app.chrome.render();
        for view in self.app.views.values() {
            view.webview.render();
        }
        self.app.chrome.composite(&self.app.context.context);
        for view in self.app.views.values() {
            view.webview.composite(&self.app.context.context);
        }
        let bounds = self.chrome_script("(() => {const r=document.querySelector('img.volteia-logo').getBoundingClientRect();return [r.left,r.top,r.right,r.bottom];})()");
        let bounds: Vec<f64> = bounds
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_f64().unwrap() * self.app.window.scale_factor())
            .collect();
        let context = &self.app.context.context;
        context.make_current().unwrap();
        let size = context.size();
        let image = context
            .read_to_image(servo::DeviceIntRect::new(
                servo::DeviceIntPoint::zero(),
                servo::DeviceIntPoint::new(size.width as i32, size.height as i32),
            ))
            .expect("Native framebuffer");
        assert_eq!(image.dimensions(), (size.width, size.height));
        assert!(
            image
                .pixels()
                .map(|pixel| pixel.0)
                .collect::<std::collections::HashSet<_>>()
                .len()
                > 16,
            "Blank native composition"
        );
        std::fs::create_dir_all("artifacts").unwrap();
        image
            .save(format!("artifacts/servo-native-{state}-{width}.png"))
            .unwrap();
        // Settings deliberately dims the chrome beneath its modal backdrop.
        if !state.ends_with("settings") {
            assert!(
                image.pixels().enumerate().any(|(index, pixel)| {
                    let x = (index as u32 % image.width()) as f64;
                    let y = (index as u32 / image.width()) as f64;
                    let [red, green, blue, alpha] = pixel.0;
                    x >= bounds[0]
                        && x < bounds[2]
                        && y >= bounds[1]
                        && y < bounds[3]
                        && red > 200
                        && green > 200
                        && blue > 200
                        && alpha > 200
                }),
                "The approved light logo foreground must remain visible in dark chrome: bounds={bounds:?}, image={:?}, scale={}",
                image.dimensions(),
                self.app.window.scale_factor()
            );
        }
        context.present();
    }

    #[allow(deprecated)]
    fn pointer(&mut self, x: f64, y: f64) {
        use tao::event::{DeviceId, ElementState, MouseButton};
        // The dummy ID is consumed only by App::input, never by Tao.
        let device_id = unsafe { DeviceId::dummy() };
        self.app
            .input(WindowEvent::CursorMoved {
                device_id,
                position: tao::dpi::LogicalPosition::new(x, y)
                    .to_physical(self.app.window.scale_factor()),
                modifiers: Default::default(),
            })
            .unwrap();
        for state in [ElementState::Pressed, ElementState::Released] {
            self.app
                .input(WindowEvent::MouseInput {
                    device_id,
                    state,
                    button: MouseButton::Left,
                    modifiers: Default::default(),
                })
                .unwrap();
        }
        self.until(|_| true);
    }

    #[allow(deprecated)]
    fn move_cursor(&mut self, x: f64, y: f64) {
        use tao::event::DeviceId;
        let device_id = unsafe { DeviceId::dummy() };
        self.app
            .input(WindowEvent::CursorMoved {
                device_id,
                position: tao::dpi::LogicalPosition::new(x, y)
                    .to_physical(self.app.window.scale_factor()),
                modifiers: Default::default(),
            })
            .unwrap();
    }

    #[allow(deprecated)]
    fn wheel_to_paint(&mut self, delta_y: f64) -> (f64, usize, f64) {
        use tao::event::{DeviceId, MouseScrollDelta, TouchPhase};
        let device_id = unsafe { DeviceId::dummy() };
        let previous = self.paint_timings.len();
        let started = Instant::now();
        self.app
            .input(WindowEvent::MouseWheel {
                device_id,
                delta: MouseScrollDelta::LineDelta(0.0, delta_y as f32),
                phase: TouchPhase::Moved,
                modifiers: Default::default(),
            })
            .unwrap();
        while self.paint_timings.len() == previous {
            self.until(|_| true);
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "Wheel input produced no frame"
            );
        }
        let frames = &self.paint_timings[previous..];
        (
            started.elapsed().as_secs_f64() * 1000.0,
            frames.len(),
            frames.iter().sum(),
        )
    }

    fn click_element(&mut self, selector: &str, tab: Option<u64>) {
        let script = format!(
            "(() => {{const r=document.querySelector({}).getBoundingClientRect();return [r.x+r.width/2,r.y+r.height/2];}})()",
            serde_json::to_string(selector).unwrap()
        );
        let (reply, received) = mpsc::channel();
        let surface = tab.map_or(&self.app.chrome, |id| &self.app.views[&id].webview);
        surface
            .evaluate_script_with_callback(&script, move |raw| {
                let _ = reply.send(raw);
            })
            .unwrap();
        let mut point = None;
        self.until(|_| {
            point = received.try_recv().ok();
            point.is_some()
        });
        let point: Value = serde_json::from_str(&point.unwrap()).unwrap();
        let mut x = point[0].as_f64().unwrap();
        let mut y = point[1].as_f64().unwrap();
        if let Some(id) = tab {
            let servo::WebViewPoint::Device(origin) = self.app.views[&id].webview.point(0.0, 0.0)
            else {
                unreachable!()
            };
            x -= origin.x as f64 / self.app.window.scale_factor();
            y -= origin.y as f64 / self.app.window.scale_factor();
        }
        self.pointer(x, y);
    }

    fn measure_memory(&mut self, scenario: &str) -> Value {
        let file = std::env::current_dir()
            .unwrap()
            .join(format!("artifacts/servo-memory-{scenario}.json"));
        let mut command = std::process::Command::new("powershell.exe");
        command
            .args([
                "-NoProfile",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
                "scripts/measure-memory.ps1",
                "-RootProcess",
                &std::process::id().to_string(),
                "-RuntimeVersion",
                concat!("Servo 0.10.0 checkout ", env!("VOLTEIA_SERVO_REVISION")),
                "-OutputFile",
            ])
            .arg(&file)
            .stdout(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        let mut child = command.spawn().unwrap();
        let mut status = None;
        self.until(|_| {
            status = child.try_wait().unwrap();
            status.is_some()
        });
        assert!(
            status.unwrap().success(),
            "Native process-tree measurement failed"
        );
        let mut report: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        report["scenario"] = json!({"name":scenario,"build":if cfg!(debug_assertions) { "development" } else { "optimized" },"loadedPages":self.app.views.len(),"split":self.app.split.is_some(),"viewport":[1440,920],"content":"same isolated local HTML fixture; snapshots are not real-site savings"});
        assert!(
            report["samples"]
                .as_array()
                .unwrap()
                .iter()
                .all(|sample| sample["processCount"].as_u64().unwrap() > 1
                    && sample["privateWorkingSetMiB"].is_number()),
            "Measurement must include content descendants and private working set"
        );
        std::fs::write(&file, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
        report
    }
}

pub(crate) fn native_scroll_input() {
    let server = Server::start();
    let directory = std::env::temp_dir()
        .join("opencode")
        .join(format!("volteia-scroll-{}", rand::random::<u64>()));
    let url = format!("http://{}/", server.address);
    let mut fixture = Fixture::new(directory.clone(), &url, false);
    let tab = fixture.app.profile.active;
    fixture.page_script("(() => {const spacer=document.createElement('div');spacer.style.height='3000px';document.body.appendChild(spacer);window.scrollTo(0,0);return null;})()");
    fixture.wait_script(Some(tab), "document.documentElement.scrollHeight>2500");
    fixture.app.publish();
    fixture.until(|_| true);
    let servo::WebViewPoint::Device(origin) = fixture.app.views[&tab].webview.point(0.0, 0.0)
    else {
        unreachable!()
    };
    let scale = fixture.app.window.scale_factor();
    fixture.move_cursor(
        -origin.x as f64 / scale + 200.0,
        -origin.y as f64 / scale + 200.0,
    );
    fixture.until(|_| true);
    let before = fixture.page_script("scrollY");
    let (to_frame_ms, frames, paint_ms) = fixture.wheel_to_paint(-1.0);
    fixture.wait_script(Some(tab), "scrollY>0");
    let after = fixture.page_script("scrollY");
    let delta = after.as_f64().unwrap() - before.as_f64().unwrap();
    assert!(
        (50.0..=120.0).contains(&delta),
        "One wheel notch should scroll about 76px, moved {delta}px (frame {to_frame_ms:.1}ms, {frames} frames, {paint_ms:.1}ms)"
    );
    println!(
        "PASS native wheel: one notch moved {delta:.0}px to first paint in {to_frame_ms:.1}ms ({frames} frame(s), handler {paint_ms:.1}ms)."
    );
    assert_eq!(fixture.chrome_script("true"), true);
    drop(fixture);
    std::fs::remove_dir_all(directory).unwrap();
}
pub(crate) fn native_real_site(label: &str, url: &str) {
    assert!(label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
    let server = Server::start();
    let directory = std::env::temp_dir()
        .join("opencode")
        .join(format!("volteia-real-site-{}", rand::random::<u64>()));
    let started = Instant::now();
    let mut fixture = Fixture::new(
        directory.clone(),
        &format!("http://{}/", server.address),
        true,
    );
    fixture.wait_script(
        Some(fixture.app.profile.active),
        "!!document.getElementById('counter')",
    );
    let startup_ms = started.elapsed().as_secs_f64() * 1000.0;
    let tab = fixture.app.profile.active;
    fixture.app.publish();
    fixture.until(|_| true);
    let frames_before_load = fixture.paint_timings.len();
    let started = Instant::now();
    fixture.app.navigate(url).unwrap();
    fixture.app.publish();
    let target = serde_json::to_string(url).unwrap();
    let ready_script = format!(
        "document.readyState==='complete'&&!!document.documentElement&&location.hostname===new URL({target}).hostname"
    );
    fixture.wait_script(Some(tab), &ready_script);
    let ready_ms = started.elapsed().as_secs_f64() * 1000.0;
    let load_paints = fixture.paint_timings.len() - frames_before_load;
    let load_paint_ms: f64 = fixture.paint_timings[frames_before_load..].iter().sum();
    let state_script = r#"(() => {
        const n=performance.getEntriesByType('navigation')[0];
        const r=performance.getEntriesByType('resource');
        let scroller=null;
        for(let node=document.elementFromPoint(innerWidth/2,innerHeight/2);node;node=node.parentElement){
            const style=getComputedStyle(node);
            if(node.scrollHeight>node.clientHeight+4&&/(auto|scroll|overlay)/.test(style.overflowY)){scroller=node;break;}
        }
        if(!scroller&&document.scrollingElement&&document.scrollingElement.scrollHeight>document.scrollingElement.clientHeight+4){scroller=document.scrollingElement;}
        return {
            href:location.href,title:document.title,userAgent:navigator.userAgent,
            bodyText:(document.body?.innerText||'').replace(/\s+/g,' ').slice(0,300),
            htmlLength:document.documentElement.outerHTML.length,resources:r.length,
            media:{
                mediaSource:typeof MediaSource!=='undefined',
                webm:document.createElement('video').canPlayType('video/webm; codecs="vp8,vorbis"'),
                videos:Array.from(document.querySelectorAll('video'),v=>({
                    paused:v.paused,currentTime:v.currentTime,readyState:v.readyState,
                    width:v.videoWidth,height:v.videoHeight,error:v.error?.code??null
                }))
            },
            scrollHeight:document.documentElement.scrollHeight,viewport:[innerWidth,innerHeight],
            scroller:scroller?{tag:scroller.tagName,id:scroller.id,cls:String(scroller.className).slice(0,80),scrollHeight:scroller.scrollHeight,clientHeight:scroller.clientHeight}:null,
            timing:n?{responseEnd:n.responseEnd,domInteractive:n.domInteractive,domContentLoadedEventEnd:n.domContentLoadedEventEnd,loadEventEnd:n.loadEventEnd,transferSize:n.transferSize,decodedBodySize:n.decodedBodySize}:null
        };
    })()"#;
    let load_state = fixture.page_script(state_script);
    let settle_started = Instant::now();
    fixture.until(|_| settle_started.elapsed() >= Duration::from_secs(2));
    let timing = fixture.page_script(state_script);
    let context = fixture.app.context.context.clone();
    let mut breakdown = Vec::new();
    for _ in 0..3 {
        let started = Instant::now();
        fixture.app.chrome.render();
        let chrome_render_ms = started.elapsed().as_secs_f64() * 1000.0;
        let mut page_render_ms = 0.0;
        for view in fixture.app.views.values() {
            let started = Instant::now();
            view.webview.render();
            page_render_ms += started.elapsed().as_secs_f64() * 1000.0;
        }
        let started = Instant::now();
        fixture.app.chrome.composite(&context);
        for view in fixture.app.views.values() {
            view.webview.composite(&context);
        }
        let composite_ms = started.elapsed().as_secs_f64() * 1000.0;
        let started = Instant::now();
        context.present();
        let present_ms = started.elapsed().as_secs_f64() * 1000.0;
        breakdown.push(json!({"chromeRenderMs":chrome_render_ms,"pageRenderMs":page_render_ms,"compositeMs":composite_ms,"presentMs":present_ms}));
    }

    let servo::WebViewPoint::Device(origin) = fixture.app.views[&tab].webview.point(0.0, 0.0)
    else {
        unreachable!()
    };
    let scale = fixture.app.window.scale_factor();
    let vw = timing["viewport"][0].as_f64().unwrap_or(0.0);
    let vh = timing["viewport"][1].as_f64().unwrap_or(0.0);
    fixture.move_cursor(
        -origin.x as f64 / scale + vw / 2.0,
        -origin.y as f64 / scale + vh / 2.0,
    );
    fixture.until(|_| true);

    let scrollable = !timing["scroller"].is_null();
    let mut scroll = json!(null);
    if scrollable {
        let positions = r#"(() => {
            let total=document.scrollingElement?.scrollTop||0;
            for(const e of document.querySelectorAll('*')){
                if(e===document.scrollingElement)continue;
                if(e.scrollTop>0&&e.scrollHeight>e.clientHeight+4&&/(auto|scroll|overlay)/.test(getComputedStyle(e).overflowY))total+=e.scrollTop;
            }
            return total;
        })()"#;
        let before = fixture.page_script(positions);
        let frames_before_scroll = fixture.paint_timings.len();
        let mut samples = Vec::new();
        for _ in 0..20 {
            let (to_frame_ms, frames, paint_handler_ms) = fixture.wheel_to_paint(-1.0);
            samples.push(
                json!({"toFrameMs":to_frame_ms,"frames":frames,"paintHandlerMs":paint_handler_ms}),
            );
        }
        let mut sorted: Vec<f64> = samples
            .iter()
            .map(|sample| sample["toFrameMs"].as_f64().unwrap())
            .collect();
        sorted.sort_by(f64::total_cmp);
        let after = fixture.page_script(positions);
        let scroll_paints = fixture.paint_timings.len() - frames_before_scroll;
        scroll = json!({
            "before":before,"after":after,
            "toFrameMedianMs":sorted[sorted.len()/2],
            "toFrameP95Ms":sorted[sorted.len()*95/100-1],
            "samples":samples,
            "frames":scroll_paints,
            "averagePaintHandlerMs":fixture.paint_timings[frames_before_scroll..].iter().sum::<f64>()/scroll_paints.max(1) as f64
        });
    }

    fixture.production_pump = false;
    let memory = fixture.measure_memory(&format!("real-site-{label}"));
    let sample = &memory["samples"][0];
    let report = json!({
        "label":label,"url":url,"runtime":concat!("Servo 0.10.0 checkout ", env!("VOLTEIA_SERVO_REVISION")),
        "build":if cfg!(debug_assertions) { "development" } else { "optimized" },
        "scope":"Hidden production App with an isolated temporary profile and disabled native protection. Local fixture first, then navigation to the real URL. Wall times exclude physical input/display scanout; page scripts may throttle timers in hidden windows.",
        "startupMs":startup_ms,"readyMs":ready_ms,"loadPaints":load_paints,
        "loadPaintHandlerMs":load_paint_ms,"navigation":load_state,"settled":timing,
        "manualPaint":breakdown,"scroll":scroll,"memory":sample
    });
    std::fs::create_dir_all("artifacts").unwrap();
    let path = format!("artifacts/servo-real-site-{label}.json");
    std::fs::write(&path, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
    fixture.capture(&format!("real-site-{label}"), 1440);
    println!(
        "Real site {label}: ready={ready_ms:.1}ms, loadFrames={load_paints}, loadPaint={load_paint_ms:.1}ms, paint={}, scroll={}, privateWS={}MiB; {path}",
        breakdown.last().unwrap(),
        if scrollable {
            format!(
                "{}ms/20notches->{:.0}px",
                scroll["toFrameP95Ms"],
                scroll["after"].as_f64().unwrap_or(0.0) - scroll["before"].as_f64().unwrap_or(0.0)
            )
        } else {
            "not scrollable".into()
        },
        sample["privateWorkingSetMiB"]
    );
    drop(fixture);
    std::fs::remove_dir_all(directory).unwrap();
}

pub(crate) fn native_performance(label: &str) {
    assert!(label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
    let server = Server::start();
    let directory = std::env::temp_dir()
        .join("opencode")
        .join(format!("volteia-performance-{}", rand::random::<u64>()));
    let started = Instant::now();
    let mut fixture = Fixture::new(
        directory.clone(),
        &format!("http://{}/", server.address),
        true,
    );
    fixture.wait_script(
        Some(fixture.app.profile.active),
        "!!document.getElementById('counter')",
    );
    let startup_ms = started.elapsed().as_secs_f64() * 1000.0;
    let tab = fixture.app.profile.active;
    fixture.app.publish();
    let point = fixture.page_script("(() => {const r=document.getElementById('counter').getBoundingClientRect();return [r.x+r.width/2,r.y+r.height/2];})()");
    let servo::WebViewPoint::Device(origin) = fixture.app.views[&tab].webview.point(0.0, 0.0)
    else {
        unreachable!()
    };
    let scale = fixture.app.window.scale_factor();
    let (x, y) = (
        point[0].as_f64().unwrap() - origin.x as f64 / scale,
        point[1].as_f64().unwrap() - origin.y as f64 / scale,
    );
    let mut clicks = Vec::new();
    for count in 1..=20 {
        let started = Instant::now();
        fixture.pointer(x, y);
        fixture.wait_script(
            Some(tab),
            &format!("document.getElementById('count').textContent==='Count: {count}'"),
        );
        clicks.push(started.elapsed().as_secs_f64() * 1000.0);
    }
    fixture.click_element("#address", None);
    fixture.chrome_script("document.getElementById('address').value='';true");
    let mut address_input = Vec::new();
    for count in 1..=20 {
        let started = Instant::now();
        fixture
            .app
            .input(WindowEvent::ReceivedImeText("x".into()))
            .unwrap();
        fixture.wait_script(
            None,
            &format!(
                "document.getElementById('address').value==='{}'",
                "x".repeat(count)
            ),
        );
        address_input.push(started.elapsed().as_secs_f64() * 1000.0);
    }
    fixture.app.navigate(HOME).unwrap();
    fixture.app.publish();
    fixture.wait_script(None, "!document.getElementById('newtab-page').hidden");
    fixture.wait_script(
        None,
        "Array.from(document.querySelectorAll('img')).every(e=>e.complete&&e.naturalWidth>0)",
    );
    assert!(
        fixture.app.views.is_empty(),
        "New tab must not retain a page renderer"
    );
    fixture.paint_timings.clear();
    let point = fixture.chrome_script("(() => {const r=document.getElementById('panel-toggle').getBoundingClientRect();return [r.x+r.width/2,r.y+r.height/2];})()");
    let mut newtab_controls = Vec::new();
    for index in 0..20 {
        let open = index % 2 == 0;
        let previous_frames = fixture.paint_timings.len();
        let started = Instant::now();
        fixture.pointer(point[0].as_f64().unwrap(), point[1].as_f64().unwrap());
        fixture.until(|app| app.agent_open == open);
        fixture.wait_script(
            None,
            &format!("document.body.classList.contains('agent-open')==={open}"),
        );
        while fixture.paint_timings.len() == previous_frames {
            fixture.until(|_| true);
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "New-tab control did not produce a frame"
            );
        }
        newtab_controls.push(started.elapsed().as_secs_f64() * 1000.0);
    }
    let frame_times = fixture.paint_timings.clone();
    fixture.production_pump = false;
    let memory = fixture.measure_memory(&format!("performance-{label}"));
    let max_private_mib = memory["samples"]
        .as_array()
        .unwrap()
        .iter()
        .map(|sample| sample["privateWorkingSetMiB"].as_f64().unwrap())
        .fold(0.0_f64, f64::max);
    let summarize = |samples: &[f64]| {
        let mut sorted = samples.to_vec();
        sorted.sort_by(f64::total_cmp);
        json!({"samplesMs":samples,"medianMs":sorted[sorted.len()/2],"p95Ms":sorted[sorted.len()*95/100-1]})
    };
    let click_summary = summarize(&clicks);
    let address_summary = summarize(&address_input);
    let newtab_summary = summarize(&newtab_controls);
    let frame_summary = summarize(&frame_times);
    let passed = click_summary["p95Ms"].as_f64().unwrap() <= 100.0
        && address_summary["p95Ms"].as_f64().unwrap() <= 100.0
        && newtab_summary["p95Ms"].as_f64().unwrap() <= 100.0
        && frame_summary["p95Ms"].as_f64().unwrap() <= 16.7
        && max_private_mib <= 300.0;
    let report = json!({
        "label":label,"runtime":concat!("Servo 0.10.0 checkout ", env!("VOLTEIA_SERVO_REVISION")),"build":if cfg!(debug_assertions) { "development" } else { "optimized" },
        "scope":"Hidden production App with production animation/idle wait policy (35s timeout guard). Local no-store page for clicks/address; then chrome-only new tab for native panel controls, production paint+present timing and memory. Excludes physical input/display scanout. Frame timings exclude waiting for rendering work to arrive. No screenshot readback inside timed controls. Memory helper is pumped separately at10ms.",
        "startupReadyMs":startup_ms,"pageClick":click_summary,"addressInput":address_summary,"newtabControl":newtab_summary,"paintAndPresent":frame_summary,"memory":memory,
        "diagnosticBudgets":{"inputP95Ms":100,"paintP95Ms":16.7,"privateWorkingSetMiB":300,"status":"Provisional local diagnostic targets, not a Brave comparison or release guarantee."},"passed":passed
    });
    let path = format!("artifacts/servo-performance-{label}.json");
    std::fs::write(&path, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
    println!(
        "Performance {label}: startup={startup_ms:.1}ms, click p95={}ms, address p95={}ms, newtab p95={}ms, paint p95={}ms, private WS={max_private_mib:.2}MiB; {path}",
        click_summary["p95Ms"],
        address_summary["p95Ms"],
        newtab_summary["p95Ms"],
        frame_summary["p95Ms"]
    );
    drop(fixture);
    std::fs::remove_dir_all(directory).unwrap();
    assert!(
        passed,
        "Local responsiveness/memory diagnostic budget exceeded; see {path}"
    );
}

pub(crate) fn native_ui_refresh() {
    let server = Server::start();
    let directory = std::env::temp_dir()
        .join("opencode")
        .join(format!("volteia-ui-refresh-{}", rand::random::<u64>()));
    let mut fixture = Fixture::new(
        directory.clone(),
        &format!("http://{}/", server.address),
        true,
    );
    fixture.app.navigate(HOME).unwrap();
    fixture.app.publish();
    fixture.wait_script(None, "!document.getElementById('newtab-page').hidden");
    fixture.chrome_script("window.originalUiNodes=['space','tabs','favorites','recent'].map(id=>document.getElementById(id).firstElementChild);true");
    let started = Instant::now();
    for open in [true, false].into_iter().cycle().take(50) {
        fixture.app.agent_open = open;
        fixture.app.publish();
    }
    let retained = fixture.chrome_script("['space','tabs','favorites','recent'].map((id,i)=>document.getElementById(id).firstElementChild===originalUiNodes[i])");
    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
    println!(
        "50 panel state publishes: {elapsed_ms:.1}ms, retained space/tab/favorite/recent nodes: {retained}"
    );
    fixture.app.profile.spaces.push("Cache check".into());
    fixture.app.profile.space = 1;
    fixture.app.profile.tabs[0].space = 1;
    fixture.app.profile.tabs[0].title = "Updated tab".into();
    fixture.app.profile.tabs[0].pinned = true;
    let page = profile::Page {
        url: format!("http://{}/", server.address),
        title: "Updated page".into(),
        visited_at: String::new(),
    };
    fixture.app.profile.bookmarks = vec![page.clone()];
    fixture.app.profile.history = vec![page];
    fixture.app.publish();
    let space_count = fixture.app.profile.spaces.len();
    assert_eq!(fixture.chrome_script(&format!("[document.getElementById('space').selectedIndex===1,document.querySelectorAll('#space option').length==={space_count},document.querySelector('#pinned-tabs .tab-main')?.title==='Updated tab',document.getElementById('tabs').childElementCount===0,document.querySelector('#favorites button')?.title==='Updated page',document.querySelector('#recent button')?.title==='Updated page']")), json!([true,true,true,true,true,true]), "Changed list data must invalidate its cached controls");
    fixture.app.profile.tabs[0].pinned = false;
    fixture.app.profile.bookmarks.clear();
    fixture.app.profile.history.clear();
    fixture.app.publish();
    assert_eq!(fixture.chrome_script("document.querySelector('#tabs .tab-main').title==='Updated tab'&&document.getElementById('pinned-tabs').childElementCount===0&&document.getElementById('favorites').childElementCount===4&&document.querySelector('#recent .empty-list')!==null"), true, "Unpinning and clearing lists must update controls and empty states");
    drop(fixture);
    std::fs::remove_dir_all(directory).unwrap();
    assert_eq!(
        retained,
        json!([true, true, true, true]),
        "Unchanged browser lists must survive unrelated panel updates"
    );
}

pub(crate) fn native_memory_cycles() {
    let server = Server::start();
    let directory = std::env::temp_dir()
        .join("opencode")
        .join(format!("volteia-memory-cycles-{}", rand::random::<u64>()));
    let url = format!("http://{}/", server.address);
    let mut fixture = Fixture::new(directory.clone(), &url, true);
    fixture.app.context.context.make_current().unwrap();
    let gl = fixture.app.context.context.gleam_gl_api();
    let graphics = json!({"renderer":gl.get_string(0x1F01),"version":gl.get_string(0x1F02)});
    println!("Graphics runtime: {graphics}");
    fixture.app.navigate(HOME).unwrap();
    fixture.app.publish();
    fixture.wait_script(None, "!document.getElementById('newtab-page').hidden");
    let mut samples = Vec::new();
    for cycle in 0..=30 {
        if cycle > 0 {
            fixture.app.new_tab(url.clone()).unwrap();
            fixture.app.publish();
            let id = fixture.app.profile.active;
            fixture.wait_script(Some(id), "document.readyState==='complete'");
            let context = Rc::downgrade(&fixture.app.views[&id].webview.page.rendering_context());
            fixture
                .app
                .command(&json!({"command":"close_tab","id":id}))
                .unwrap();
            fixture.app.publish();
            fixture.until(|_| context.upgrade().is_none());
            assert!(
                fixture.app.views.is_empty(),
                "Closed pages must release native views"
            );
        }
        if cycle % 5 == 0 {
            let report = fixture.measure_memory(&format!("cycles-{cycle}"));
            let sample = &report["samples"][0];
            println!(
                "After {cycle} open/close cycles: processes={}, private WS={}MiB, total WS={}MiB, private committed={}MiB",
                sample["processCount"],
                sample["privateWorkingSetMiB"],
                sample["workingSetMiB"],
                sample["privateCommittedMiB"]
            );
            samples.push(report);
        }
    }
    std::fs::write(
        "artifacts/servo-memory-cycles.json",
        serde_json::to_vec_pretty(&json!({"graphics":graphics,"stages":samples})).unwrap(),
    )
    .unwrap();
    drop(fixture);
    std::fs::remove_dir_all(directory).unwrap();
}

fn reference(page: &Value, label: &str) -> String {
    page["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|element| element["label"] == label)
        .unwrap_or_else(|| panic!("Missing {label}: {page}"))["reference"]
        .as_str()
        .unwrap()
        .into()
}

fn frame_reference(page: &Value, label: &str) -> String {
    page["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|element| element["label"] == label && element["frame"] != "top")
        .unwrap_or_else(|| panic!("Missing framed {label}: {page}"))["reference"]
        .as_str()
        .unwrap()
        .into()
}

pub(crate) fn native_startup_and_recovery() {
    let server = Server::start();
    let directory = std::env::temp_dir()
        .join("opencode")
        .join(format!("volteia-startup-{}", rand::random::<u64>()));
    let event_loop = EventLoopBuilder::<Message>::with_user_event()
        .with_any_thread(true)
        .build();
    let mut profile = Profile::default();
    profile.tabs[0].url = format!("http://{}/", server.address);
    profile.save(&directory).unwrap();
    let mut app = create_app(&event_loop, directory.clone(), false).unwrap();
    let startup = app.initialize(None);
    assert!(
        startup.is_ok(),
        "Restoring a protected web tab must keep the browser open: {startup:?}"
    );
    let mut fixture = Fixture {
        app,
        event_loop,
        paint_timings: Vec::new(),
        production_pump: false,
    };
    fixture.until(|app| app.chrome_ready);
    assert!(fixture.app.profile.settings.protection);
    assert!(fixture.app.views.is_empty());
    let launch_url = format!("http://{}/launch", server.address);
    fixture.app.initialize(Some(launch_url.clone())).unwrap();
    assert_eq!(fixture.app.active().unwrap().url, launch_url);
    assert!(fixture.app.views.is_empty());
    fixture.app.publish();
    fixture.wait_script(None, "!document.getElementById('page-settings').hidden&&document.getElementById('page-pause').textContent.includes('turn it off')");
    for width in [1024, 1440] {
        fixture.capture("startup-paused-page", width);
    }
    fixture.click_element("#page-settings", None);
    fixture.wait_script(None, "document.getElementById('settings-dialog').open&&document.getElementById('setting-protection').checked");
    for width in [1024, 1440] {
        fixture.capture("startup-settings", width);
    }
    fixture.click_element("#setting-protection", None);
    fixture.wait_script(
        None,
        "!document.getElementById('setting-protection').checked",
    );
    fixture.click_element("#settings-form .primary", None);
    fixture.until(|app| !app.overlay);
    assert!(
        fixture.app.views.contains_key(&fixture.app.profile.active),
        "Saving disabled protection must resume the selected paused page"
    );
    fixture.until(|app| {
        app.views
            .get(&app.profile.active)
            .is_some_and(|view| !view.loading)
    });
    assert!(
        fixture.read()["text"]
            .as_str()
            .unwrap()
            .contains("Native approval fixture")
    );
    assert_eq!(
        fixture.app.views.len(),
        1,
        "Other restored tabs must remain dormant"
    );
    assert!(
        !Profile::load(&directory, &directory)
            .unwrap()
            .settings
            .protection
    );
    for width in [1024, 1440] {
        fixture.capture("startup-resumed-page", width);
    }
    std::fs::write("artifacts/servo-startup-verification.json", serde_json::to_vec_pretty(&json!({
        "scope":"Hidden real App with default protection, saved web tab and launch address; recovery uses native pointer events on production Settings controls. Local HTML only.",
        "checks":["protected saved web tab keeps chrome alive","protected launch address keeps chrome alive","paused page explains protection and offers settings","Settings disable creates the selected page","other restored tabs remain dormant","protection choice persists"],
        "widths":[1024,1440],
        "states":["startup-paused-page","startup-settings","startup-resumed-page"],
        "unverified":["physical user input","real-site compatibility","full uBlock Origin","Windows renderer sandbox"]
    })).unwrap()).unwrap();
    assert_eq!(fixture.chrome_script("true"), true);
    drop(fixture);
    std::fs::remove_dir_all(directory).unwrap();
    println!(
        "PASS native startup: protected restore keeps chrome alive; Settings resumes its page."
    );
}

pub(crate) fn native_bridge_approvals_and_page_state() {
    let server = Server::start();
    let directory = std::env::temp_dir()
        .join("opencode")
        .join(format!("volteia-workflow-{}", rand::random::<u64>()));
    println!("Isolated native workflow profile: {}", directory.display());
    let url = format!("http://{}/", server.address);
    let mut fixture = Fixture::new(directory, &url, false);
    fixture.page_script("document.body.insertAdjacentHTML('beforeend','<iframe title=\"Frame fixture\" src=\"/frame\"></iframe>');null");
    for width in [1024, 1440] {
        fixture.capture("web-page", width);
    }
    let one_page_memory = fixture.measure_memory("one-page");
    let tab = fixture.app.profile.active;
    fixture.wait_script(
        Some(tab),
        "document.querySelector('iframe')?.contentDocument?.getElementById('frame-counter') != null && document.readyState === 'complete'",
    );
    let view = &fixture.app.views[&tab];
    assert!(
        !view.loading,
        "Subframe history must not leave a completed top page loading: Servo status {:?}, epoch {}",
        view.webview.page.load_status(),
        view.epoch
    );
    let page = fixture.read();
    let serialized = page.to_string();
    for private in [
        "private-field-fixture",
        "private-password-fixture",
        "hidden-fixture-text",
    ] {
        assert!(!serialized.contains(private));
    }
    assert!(
        page["text"]
            .as_str()
            .unwrap()
            .contains("Page IPC available: false")
    );
    assert!(page["elements"].as_array().unwrap().iter().any(|element| {
        element["label"] == "Choose color"
            && element["role"] == "combobox"
            && element["value"] == "red"
            && element["options"]
                .as_array()
                .is_some_and(|options| options.len() == 2)
    }));
    assert!(page["frames"].as_array().unwrap().iter().any(|frame| {
        frame["accessible"] == true
            && frame["url"]
                .as_str()
                .unwrap_or_default()
                .ends_with("/frame")
    }));
    assert!(
        page["elements"]
            .as_array()
            .unwrap()
            .iter()
            .any(|element| { element["label"] == "Frame action" && element["frame"] != "top" })
    );
    fixture.page_script("const spacer=document.createElement('div');spacer.style.height='3000px';document.body.appendChild(spacer);null");
    let scrolled = fixture.request("browser_scroll", json!({"direction":"down","pages":1}));
    let scrolled = fixture.finish(scrolled).unwrap();
    assert_eq!(scrolled["status"], "scrolled");
    assert!(scrolled["after"].as_f64().unwrap() > scrolled["before"].as_f64().unwrap());
    let frame_click = fixture.request(
        "browser_click",
        json!({"reference":frame_reference(&page,"Frame action")}),
    );
    fixture.decide(true, &frame_click);
    assert_eq!(
        fixture.finish(frame_click).unwrap()["status"],
        "click_dispatched"
    );
    assert!(
        fixture.read()["text"]
            .as_str()
            .unwrap()
            .contains("Frame count: 1")
    );
    let page = fixture.read();
    let selected = fixture.request(
        "browser_select",
        json!({"reference":reference(&page,"Choose color"),"value":"blue"}),
    );
    fixture.decide(true, &selected);
    assert_eq!(
        fixture.finish(selected).unwrap()["status"],
        "option_selected"
    );
    let page = fixture.read();
    assert!(
        page["elements"]
            .as_array()
            .unwrap()
            .iter()
            .any(|element| { element["label"] == "Choose color" && element["value"] == "blue" })
    );
    fixture.page_script("setTimeout(()=>document.body.insertAdjacentHTML('beforeend','<p>Wait marker arrived</p>'),100);null");
    let waited = fixture.request(
        "browser_wait",
        json!({"text":"Wait marker arrived","timeoutMs":3000}),
    );
    assert_eq!(fixture.finish(waited).unwrap()["status"], "condition_met");
    let page = fixture.read();
    fixture.page_script("console.log('volteia-chrome:'+JSON.stringify({command:'new_tab'}));");
    assert_eq!(
        fixture.app.profile.tabs.len(),
        1,
        "Website IPC messages must not reach the chrome handler."
    );
    let click = reference(&page, "Increment counter");
    let result = fixture.request("browser_click", json!({"reference":click}));
    fixture.decide(false, &result);
    assert!(
        fixture
            .finish(result)
            .unwrap_err()
            .contains("Denied by the human")
    );
    let page = fixture.read();
    assert!(page["text"].as_str().unwrap().contains("Count: 0"));
    let click = reference(&page, "Increment counter");
    let result = fixture.request("browser_click", json!({"reference":click}));
    fixture.until(|app| app.pending.is_some());
    for width in [1024, 1440] {
        fixture.capture("approval", width);
    }
    fixture.decide(true, &result);
    assert_eq!(
        fixture.finish(result).unwrap()["status"],
        "click_dispatched"
    );
    let replay = fixture.request("browser_click", json!({"reference":click}));
    assert!(fixture.finish(replay).unwrap_err().contains("stale"));
    let page = fixture.read();
    assert!(page["text"].as_str().unwrap().contains("Count: 1"));
    let result = fixture.request(
        "browser_fill",
        json!({"reference":reference(&page,"Write a note"),"text":"Native approved note Δ"}),
    );
    fixture.decide(true, &result);
    assert_eq!(fixture.finish(result).unwrap()["status"], "field_filled");
    let page = fixture.read();
    assert!(
        page["text"]
            .as_str()
            .unwrap()
            .contains("Note: Native approved note Δ")
    );
    let result = fixture.request(
        "browser_click",
        json!({"reference":reference(&page,"Pay invoice")}),
    );
    assert!(fixture.finish(result).unwrap_err().contains("Sensitive"));
    assert!(fixture.app.pending.is_none());
    let click = reference(&page, "Increment counter");
    let result = fixture.request("browser_click", json!({"reference":click}));
    fixture.until(|app| app.pending.is_some());
    fixture.page_script("document.getElementById('counter').textContent='Changed control';");
    fixture.decide(true, &result);
    assert!(
        fixture
            .finish(result)
            .unwrap_err()
            .contains("changed since")
    );
    let page = fixture.read();
    assert!(page["text"].as_str().unwrap().contains("Count: 1"));
    let result = fixture.request("browser_navigate", json!({"url":format!("{url}second")}));
    fixture.decide(false, &result);
    assert!(fixture.finish(result).is_err());
    let result = fixture.request("browser_navigate", json!({"url":format!("{url}second")}));
    fixture.decide(true, &result);
    assert_eq!(
        fixture.finish(result).unwrap()["status"],
        "navigation_started"
    );
    let waited = fixture.request(
        "browser_wait",
        json!({"url":format!("{url}second"),"timeoutMs":3000}),
    );
    assert_eq!(fixture.finish(waited).unwrap()["status"], "condition_met");
    let page = fixture.read();
    assert_eq!(page["title"], "Second fixture");
    let result = fixture.request(
        "browser_click",
        json!({"reference":reference(&page,"Increment counter")}),
    );
    fixture.until(|app| app.pending.is_some());
    fixture.app.pending.as_mut().unwrap().request.expires = Instant::now() - Duration::from_secs(1);
    fixture.decide(true, &result);
    assert!(fixture.finish(result).unwrap_err().contains("expired"));
    let page = fixture.read();
    let result = fixture.request(
        "browser_click",
        json!({"reference":reference(&page,"Increment counter")}),
    );
    fixture.until(|app| app.pending.is_some());
    fixture.app.chrome.evaluate_script(&format!("document.getElementById('address').value={};document.getElementById('address-form').requestSubmit();", serde_json::to_string(&url).unwrap())).unwrap();
    assert!(fixture.finish(result).unwrap_err().contains("Page changed"));
    let page = fixture.read();
    assert_eq!(page["title"], "Native approval fixture");
    assert!(page["text"].as_str().unwrap().contains("Count: 0"));
    assert!(fixture.app.pending.is_none());
    fixture.app.chrome.evaluate_script("document.getElementById('settings-button').click();document.getElementById('setting-autoplay').checked=false;document.getElementById('settings-form').requestSubmit();").unwrap();
    fixture.until(|app| !app.profile.settings.block_autoplay);
    fixture.app.chrome.evaluate_script(&format!("document.getElementById('new-tab').click();document.getElementById('address').value={};document.getElementById('address-form').requestSubmit();", serde_json::to_string(&format!("{url}second")).unwrap())).unwrap();
    fixture.until(|app| {
        app.profile.tabs.len() == 2
            && app
                .views
                .get(&app.profile.active)
                .is_some_and(|view| !view.loading)
    });
    assert_eq!(fixture.read()["title"], "Second fixture");
    let saved = Profile::load(&fixture.app.directory, &fixture.app.directory).unwrap();
    assert!(!saved.settings.block_autoplay);
    let first = fixture.app.profile.tabs[0].id;
    let second = fixture.app.profile.active;
    let switched = fixture.request("browser_switch_tab", json!({"tabId":first}));
    assert_eq!(fixture.finish(switched).unwrap()["status"], "tab_selected");
    assert_eq!(fixture.app.profile.active, first);
    fixture.app.publish();
    fixture.capture("input-ready", 1440);
    fixture.click_element("#counter", Some(first));
    fixture.wait_script(
        Some(first),
        "document.getElementById('count').textContent==='Count: 1'",
    );
    let page = fixture.read();
    assert!(
        page["text"].as_str().unwrap().contains("Count: 1"),
        "{page}"
    );
    fixture.click_element("input", Some(first));
    fixture
        .app
        .input(WindowEvent::ReceivedImeText("Native typed Δ".into()))
        .unwrap();
    fixture.wait_script(
        Some(first),
        "document.getElementById('note').textContent.includes('Native typed Δ')",
    );
    assert!(
        fixture.read()["text"]
            .as_str()
            .unwrap()
            .contains("Native typed Δ")
    );
    let switched = fixture.request("browser_switch_tab", json!({"tabId":second}));
    assert_eq!(fixture.finish(switched).unwrap()["status"], "tab_selected");
    fixture.app.publish();
    fixture.app.switch(first).unwrap();
    fixture.app.publish();
    assert!(
        fixture.read()["text"]
            .as_str()
            .unwrap()
            .contains("Native typed Δ")
    );
    fixture.page_script("window.backgroundProbe={timers:0,frames:0,done:false};window.probeInterval=setInterval(()=>backgroundProbe.timers++,20);requestAnimationFrame(function frame(){if(!backgroundProbe.done){backgroundProbe.frames++;requestAnimationFrame(frame)}});null");
    let started = Instant::now();
    fixture.until(|_| started.elapsed() >= Duration::from_secs(1));
    let visible_activity = fixture.page_script("({...backgroundProbe})");
    fixture.app.switch(second).unwrap();
    fixture.app.publish();
    let started = Instant::now();
    fixture.until(|_| started.elapsed() >= Duration::from_secs(1));
    fixture.app.switch(first).unwrap();
    fixture.app.publish();
    let after_hidden_activity = fixture.page_script(
        "backgroundProbe.done=true;clearInterval(probeInterval);({...backgroundProbe})",
    );
    let visible_timers = visible_activity["timers"].as_f64().unwrap();
    let hidden_timers = after_hidden_activity["timers"].as_f64().unwrap() - visible_timers;
    assert!(
        visible_timers >= 5.0 && hidden_timers < visible_timers,
        "Native hiding must throttle timers: visible={visible_activity}, after hidden={after_hidden_activity}"
    );
    let background_activity = json!({"intervalMilliseconds":1000,"visible":visible_activity,"hiddenTimerTicks":hidden_timers,"afterHidden":after_hidden_activity,"scope":"one foreground then one background interval; native hiding, not suspension"});
    fixture
        .app
        .command(&json!({"command":"split","other":second}))
        .unwrap();
    fixture.app.publish();
    fixture.capture("split", 1440);
    let split_memory = fixture.measure_memory("two-pages-split");
    fixture.click_element("#counter", Some(second));
    assert_eq!(fixture.app.profile.active, second);
    fixture.wait_script(
        Some(second),
        "document.getElementById('count').textContent==='Count: 1'",
    );
    assert!(
        fixture.read()["text"]
            .as_str()
            .unwrap()
            .contains("Count: 1")
    );
    assert_eq!(
        fixture.chrome_script("document.getElementById('address').value"),
        format!("{url}second")
    );
    fixture
        .app
        .command(&json!({"command":"split","close":true}))
        .unwrap();
    fixture.app.publish();
    let background_memory = fixture.measure_memory("two-pages-one-hidden");
    fixture.click_element("#address", None);
    fixture.chrome_script("(() => {const e=document.getElementById('address');e.value='Unsent draft';e.focus();e.setSelectionRange(e.value.length,e.value.length);return true;})()");
    fixture
        .app
        .input(WindowEvent::ReceivedImeText(" Δ".into()))
        .unwrap();
    fixture.wait_script(
        None,
        "document.getElementById('address').value==='Unsent draft Δ'",
    );
    fixture.app.publish();
    assert_eq!(
        fixture.chrome_script("document.getElementById('address').value"),
        "Unsent draft Δ"
    );
    for enabled in [true, false, true, false] {
        let mut settings = fixture.app.profile.settings.clone();
        settings.protection = enabled;
        fixture
            .app
            .command(&json!({"command":"settings","settings":settings}))
            .unwrap();
        assert_eq!(fixture.app.protection_ready, !enabled);
        let before = server.probes.load(Ordering::SeqCst);
        fixture.page_script("window.guardProbe=null;fetch('/probe?'+Math.random()).then(r=>window.guardProbe=r.ok?'allowed':'error',()=>window.guardProbe='blocked');null");
        fixture.wait_script(Some(second), "window.guardProbe!==null");
        assert_eq!(
            fixture.page_script("window.guardProbe"),
            if enabled { "blocked" } else { "allowed" }
        );
        assert_eq!(
            server.probes.load(Ordering::SeqCst) - before,
            usize::from(!enabled)
        );
    }
    fixture.chrome_script("document.getElementById('new-tab').click(); true");
    fixture.until(|app| app.active().is_some_and(|tab| tab.url == HOME));
    let closing = fixture.app.profile.active;
    let tabs_before_close = fixture.app.profile.tabs.len();
    let close = fixture.request("browser_close_tab", json!({"tabId":closing}));
    fixture.decide(true, &close);
    assert_eq!(fixture.finish(close).unwrap()["status"], "tab_closed");
    assert_eq!(fixture.app.profile.tabs.len(), tabs_before_close - 1);
    assert_ne!(fixture.app.profile.active, closing);
    fixture
        .app
        .command(&json!({"command":"agent_panel","open":false}))
        .unwrap();
    for width in [1024, 1440] {
        fixture.capture("new-tab", width);
    }
    fixture
        .app
        .command(&json!({"command":"agent_panel","open":true}))
        .unwrap();
    for width in [1024, 1440] {
        fixture.capture("assistant", width);
    }
    fixture.chrome_script("document.getElementById('settings-button').click(); true");
    fixture.until(|app| app.overlay);
    for width in [1024, 1440] {
        fixture.capture("settings", width);
    }
    fixture.chrome_script("document.querySelector('#settings-dialog .dialog-close').click(); true");
    fixture.until(|app| !app.overlay);
    assert_eq!(fixture.chrome_script("true"), true);
    let report = json!({
        "platform":concat!("Windows direct Servo 0.10.0 checkout ", env!("VOLTEIA_SERVO_REVISION")),
        "scope":"Real App constructor, authenticated bridge and production chrome. Hidden isolated parent with local pages only. Approval buttons activated by fixture JavaScript; page and address input routed through App::input. Protection toggles test a temporary request gate while full uBlock is unavailable.",
        "checks":["snapshot excludes input values/password/hidden text","snapshot reports semantic roles, selected options and same-origin frame controls","page scroll is coordinate-free and returns resulting scroll position","frame-scoped click is approval-gated and changes frame state","select option is approval-gated and its selected state is visible after re-read","browser_wait resolves a delayed visible-text condition","website messages have no privileged IPC handler","denial preserves page","approved click changes native DOM","consumed reference rejected","approved fill fires page input handler","sensitive action rejected without approval","changed control rejected after approval","navigation denial and approval","expired approval rejected (test clock shortened)","address navigation cancels pending action","tab list/switch/close actions use the authenticated bridge","settings persist and a new native tab opens","16 restored background tabs create no renderer surfaces","native pointer click and Unicode IME input reach page handlers","tab switching retains edited DOM without reloading","split-pane pointer focuses the correct page","publish preserves an unsent address draft","chrome icon images decode at both widths","Settings actions remain inside visible dialog at both widths","protection gate blocks new fetches before server contact across enable/disable/re-enable"],
        "captures":{"widths":[1024,1440],"logicalHeight":920,"devicePixelRatio":fixture.app.window.scale_factor(),"states":["web-page","approval","new-tab","assistant","settings"],"extra":["split-1440"]},
        "memory":[one_page_memory,split_memory,background_memory],
        "backgroundActivity":background_activity,
        "unverified":["cross-origin frame contents are intentionally inaccessible and were not exercised","full uBlock Origin extension/filtering","in-flight transfers and open sockets when protection is enabled","Windows renderer sandbox","Servo download pipeline","autoplay and persistent tab mute enforcement","full background suspension and timer behavior on real sites","hosted model inference","physical keyboard, native dialogs and long sessions","real-site compatibility and memory savings"]
    });
    std::fs::create_dir_all("artifacts").unwrap();
    std::fs::write(
        "artifacts/servo-native-workflow-verification.json",
        serde_json::to_vec_pretty(&report).unwrap(),
    )
    .unwrap();
    let directory = fixture.app.directory.clone();
    drop(fixture);
    std::fs::remove_dir_all(directory).unwrap();
    println!(
        "PASS native Servo: approvals, page boundary, pointer/IME, retained tabs, split focus, address draft, icons/dialogs, request gate and process-tree memory."
    );
}
