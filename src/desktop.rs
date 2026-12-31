use crate::renderer::{Engine, Rect, Surface as WebView};
use serde_json::{Value, json};
use servo::RenderingContext;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use tao::dpi::{LogicalPosition, LogicalSize};
use tao::{
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoop, EventLoopBuilder, EventLoopProxy},
    window::{Window, WindowBuilder},
};
use volteia::{
    agent,
    bridge::{self, Request},
    engine::{self, HOME},
    memory::{self, Activity},
    model,
    policy::{self, Action, Decision},
    profile::{self, Page, Profile, Tab},
    protection,
};

pub enum Message {
    Wake,
    Paint(Option<u64>),
    Ui(String),
    Navigation(u64, String),
    Loaded(u64, String, bool),
    Title(u64, String),
    Tool(Request),
    Evaluated(Request, Target, bool, String),
    WaitEvaluated(u64, Request, Target, String),
    Notice(String),
    AgentNote(String),
    AgentDone(Result<String, String>),
    Focused(u64),
    Found(u64, bool),
}

#[derive(Clone)]
pub struct Target {
    tab: u64,
    epoch: u64,
    url: String,
}

struct View {
    webview: WebView,
    epoch: u64,
    loading: bool,
    references: HashMap<String, Value>,
    activity: Option<Activity>,
    sleeping: bool,
    zoom: f64,
    muted: bool,
}

struct Pending {
    id: u64,
    request: Request,
    target: Target,
    label: String,
    detail: String,
    element: Option<Value>,
}

struct Wait {
    id: u64,
    request: Request,
    target: Target,
    script: String,
    expires: Instant,
    in_flight: bool,
}

struct App {
    chrome: WebView,
    views: HashMap<u64, View>,
    context: Engine,
    profile: Profile,
    directory: PathBuf,
    proxy: EventLoopProxy<Message>,
    _host: bridge::Host,
    chrome_ready: bool,
    agent_open: bool,
    overlay: bool,
    error: Option<String>,
    pending: Option<Pending>,
    pending_id: u64,
    waiting_reads: Vec<Request>,
    waits: Vec<Wait>,
    wait_id: u64,
    agent_running: bool,
    cancelled: Arc<AtomicBool>,
    agent_status: String,
    messages: Vec<Value>,
    protection_ready: bool,
    protection_error: Option<String>,
    split: Option<u64>,
    split_left: Option<u64>,
    find_open: bool,
    find_result: Option<bool>,
    cursor: (f64, f64),
    focused: Option<u64>,
    pointer_down: bool,
    modifiers: servo::Modifiers,
    window: Window,
}

fn bounds(x: f64, y: f64, width: f64, height: f64) -> Rect {
    Rect {
        position: LogicalPosition::new(x, y),
        size: LogicalSize::new(width.max(1.0), height.max(1.0)),
    }
}

fn split_left_tab(active: u64, other: Option<u64>, previous: Option<u64>) -> u64 {
    previous
        .filter(|id| *id == active || Some(*id) == other)
        .unwrap_or(active)
}

fn create_app(
    event_loop: &EventLoop<Message>,
    directory: PathBuf,
    visible: bool,
) -> Result<App, String> {
    let proxy = event_loop.create_proxy();
    let sender = proxy.clone();
    let host = bridge::Host::start(&directory, move |req| {
        sender
            .send_event(Message::Tool(req))
            .map_err(|_| "Browser closed.".into())
    })?;
    let profile = Profile::load(
        &directory,
        &std::env::current_dir().map_err(|e| e.to_string())?,
    )?;
    use tao::platform::windows::IconExtWindows;
    let icon = tao::window::Icon::from_resource(1, None).map_err(|e| e.to_string())?;
    let window = WindowBuilder::new()
        .with_title("Volteia Developer Preview")
        .with_window_icon(Some(icon))
        .with_visible(visible)
        .with_inner_size(tao::dpi::LogicalSize::new(1440.0, 920.0))
        .with_min_inner_size(tao::dpi::LogicalSize::new(960.0, 640.0))
        .build(event_loop)
        .map_err(|e| e.to_string())?;
    let size = window.inner_size().to_logical::<f64>(window.scale_factor());
    let context = Engine::new(&window, &directory, proxy.clone())?;
    let chrome = WebView::new(
        &context,
        proxy.clone(),
        None,
        "",
        bounds(0.0, 0.0, size.width, size.height),
        window.scale_factor(),
    )?;
    Ok(App {
        window,
        chrome,
        views: HashMap::new(),
        context,
        profile,
        directory,
        proxy,
        _host: host,
        chrome_ready: false,
        agent_open: false,
        overlay: false,
        error: None,
        pending: None,
        pending_id: 0,
        waiting_reads: vec![],
        waits: vec![],
        wait_id: 0,
        agent_running: false,
        cancelled: Arc::new(AtomicBool::new(false)),
        agent_status: "Ready".into(),
        messages: vec![],
        protection_ready: false,
        protection_error: None,
        split: None,
        split_left: None,
        find_open: false,
        find_result: None,
        cursor: (0.0, 0.0),
        focused: None,
        pointer_down: false,
        modifiers: servo::Modifiers::empty(),
    })
}

pub fn run(initial: Option<String>) -> Result<(), String> {
    let event_loop = EventLoopBuilder::<Message>::with_user_event().build();
    let mut app = create_app(&event_loop, profile::directory()?, true)?;
    app.initialize(initial)?;
    event_loop.run(move |event, _, control_flow| {
        *control_flow = if app.chrome.page.animating()
            || app.views.values().any(|view| view.webview.page.animating())
        {
            ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(16))
        } else if app.pending.is_some() || !app.waiting_reads.is_empty() || !app.waits.is_empty() {
            ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(50))
        } else {
            ControlFlow::Wait
        };
        match event {
            Event::UserEvent(message) => {
                if matches!(message, Message::Wake | Message::Paint(_)) {
                    if let Err(error) = app.handle(message) {
                        app.error = Some(error);
                    }
                    return;
                }
                let result = app.handle(message);
                if let Err(error) = result {
                    app.error = Some(error);
                }
                app.publish();
            }
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                app.cancelled.store(true, Ordering::SeqCst);
                app.cancel_pending("Browser closed.");
                if let Err(error) = app.profile.save(&app.directory) {
                    app.error = Some(error);
                    app.publish();
                } else {
                    *control_flow = ControlFlow::Exit;
                }
            }
            Event::WindowEvent {
                event: WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. },
                ..
            } => {
                if let Err(error) = app.layout() {
                    app.error = Some(error);
                }
            }
            Event::WindowEvent { event, .. } => {
                if let Err(error) = app.input(event) {
                    app.error = Some(error);
                    app.publish();
                }
            }
            Event::RedrawRequested(_) => {
                let _ = app.handle(Message::Paint(None));
            }
            Event::MainEventsCleared => {
                app.context.servo.spin_event_loop();
                app.poll_waits();
                let expired = app
                    .pending
                    .as_ref()
                    .is_some_and(|pending| !pending.request.live());
                if expired {
                    app.cancel_pending("Approval expired or task stopped.");
                    app.publish();
                }
                let before = app.waiting_reads.len();
                app.waiting_reads.retain(|request| request.live());
                if before != app.waiting_reads.len() {
                    app.publish();
                }
            }
            _ => {}
        }
    });
}

impl App {
    fn initialize(&mut self, initial: Option<String>) -> Result<(), String> {
        self.load_protection()?;
        if let Some(input) = initial {
            let url = engine::address(&input)?;
            self.new_tab(url)?;
        } else {
            self.ensure_view(self.profile.active)?;
        }
        self.save();
        Ok(())
    }

    fn input_surface(&self) -> &WebView {
        self.focused
            .and_then(|id| self.views.get(&id))
            .map_or(&self.chrome, |view| &view.webview)
    }

    fn focus_surface(&mut self, tab: Option<u64>) {
        self.chrome.page.set_focused(tab.is_none());
        for (id, view) in &self.views {
            view.webview.page.set_focused(Some(*id) == tab);
        }
        self.focused = tab;
    }

    fn input(&mut self, event: WindowEvent<'_>) -> Result<(), String> {
        use tao::event::{ElementState, MouseButton, MouseScrollDelta};
        match event {
            WindowEvent::ModifiersChanged(state) => {
                self.modifiers
                    .set(servo::Modifiers::CONTROL, state.control_key());
                self.modifiers
                    .set(servo::Modifiers::SHIFT, state.shift_key());
                self.modifiers.set(servo::Modifiers::ALT, state.alt_key());
                self.modifiers
                    .set(servo::Modifiers::META, state.super_key());
            }
            WindowEvent::CursorMoved { position, .. } => {
                let point = position.to_logical::<f64>(self.window.scale_factor());
                self.cursor = (point.x, point.y);
                let surface = if self.pointer_down {
                    self.input_surface()
                } else {
                    self.views
                        .values()
                        .find(|view| view.webview.contains(point.x, point.y))
                        .map_or(&self.chrome, |view| &view.webview)
                };
                surface
                    .page
                    .notify_input_event(servo::InputEvent::MouseMove(servo::MouseMoveEvent::new(
                        surface.point(point.x, point.y),
                    )));
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let (x, y) = self.cursor;
                if state == ElementState::Pressed {
                    let tab = self
                        .views
                        .iter()
                        .find(|(_, view)| view.webview.contains(x, y))
                        .map(|(id, _)| *id);
                    self.focus_surface(tab);
                    if let Some(tab) = tab {
                        self.handle(Message::Focused(tab))?;
                    }
                    self.pointer_down = true;
                }
                let button = match button {
                    MouseButton::Left => servo::MouseButton::Primary,
                    MouseButton::Middle => servo::MouseButton::Auxiliary,
                    MouseButton::Right => servo::MouseButton::Secondary,
                    MouseButton::Other(button) => servo::MouseButton::Other(button),
                    _ => return Ok(()),
                };
                let surface = self.input_surface();
                surface
                    .page
                    .notify_input_event(servo::InputEvent::MouseButton(
                        servo::MouseButtonEvent::new(
                            if state == ElementState::Pressed {
                                servo::MouseButtonAction::Down
                            } else {
                                servo::MouseButtonAction::Up
                            },
                            button,
                            surface.point(x, y),
                        ),
                    ));
                self.pointer_down = state == ElementState::Pressed;
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let (x, y, mode) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => (
                        x as f64 * 76.0,
                        y as f64 * 76.0,
                        servo::WheelMode::DeltaPixel,
                    ),
                    MouseScrollDelta::PixelDelta(point) => {
                        (point.x, point.y, servo::WheelMode::DeltaPixel)
                    }
                    _ => return Ok(()),
                };
                let (px, py) = self.cursor;
                let surface = self
                    .views
                    .values()
                    .find(|view| view.webview.contains(px, py))
                    .map_or(&self.chrome, |view| &view.webview);
                surface
                    .page
                    .notify_input_event(servo::InputEvent::Wheel(servo::WheelEvent::new(
                        servo::WheelDelta { x, y, z: 0.0, mode },
                        surface.point(px, py),
                        self.modifiers,
                    )));
            }
            WindowEvent::KeyboardInput { event, .. } => {
                let shortcut = if event.state == ElementState::Pressed {
                    native_shortcut(&event.logical_key, self.modifiers)
                } else {
                    None
                };
                if let Some(key) = shortcut {
                    if matches!(key, "l" | "k" | "j" | "f" | "t") {
                        self.focus_surface(None);
                    }
                    self.shortcut(key)?;
                    self.publish();
                } else {
                    self.input_surface().keyboard(&event, self.modifiers);
                }
            }
            WindowEvent::ReceivedImeText(text) => {
                self.input_surface()
                    .page
                    .notify_input_event(servo::InputEvent::Ime(servo::ImeEvent::Commit(text)));
            }
            WindowEvent::Focused(focused) => self.input_surface().page.set_focused(focused),
            _ => {}
        }
        Ok(())
    }

    fn load_protection(&mut self) -> Result<(), String> {
        self.context
            .pages_blocked
            .set(self.profile.settings.protection);
        self.protection_ready = !self.profile.settings.protection;
        self.protection_error = self.profile.settings.protection.then(|| "uBlock Origin is unavailable in this Servo build. To browse without ad and tracker blocking, turn it off in Browser settings.".into());
        Ok(())
    }

    fn open_protection(&mut self, _dashboard: bool) -> Result<(), String> {
        Err("The uBlock Origin dashboard is unavailable in the Servo build.".into())
    }

    fn find(&mut self, query: &str, backwards: bool) -> Result<(), String> {
        if query.chars().count() > 300 {
            return Err("Find text is too long.".into());
        }
        let id = self.profile.active;
        self.find_result = None;
        if let Some(view) = self.views.get(&id) {
            let sender = self.proxy.clone();
            let query = serde_json::to_string(query).map_err(|e| e.to_string())?;
            view.webview
                .evaluate_script_with_callback(
                    &format!("window.find({query},false,{backwards},true,false,false,false)"),
                    move |raw| {
                        let _ = sender.send_event(Message::Found(id, raw == "true"));
                    },
                )
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    fn set_zoom(&mut self, delta: f64) -> Result<(), String> {
        if let Some(view) = self.views.get_mut(&self.profile.active) {
            let zoom = if delta == 0.0 {
                1.0
            } else {
                (view.zoom + delta).clamp(0.5, 2.5)
            };
            view.webview.zoom(zoom).map_err(|e| e.to_string())?;
            view.zoom = zoom;
        }
        Ok(())
    }

    fn mute(&mut self, id: u64) -> Result<(), String> {
        let view = self
            .views
            .get_mut(&id)
            .ok_or("Select the tab before muting it.")?;
        view.muted = !view.muted;
        view.webview.evaluate_script(&format!(
            "document.querySelectorAll('audio,video').forEach(media=>media.muted={})",
            view.muted
        ))?;
        Ok(())
    }

    fn save(&mut self) {
        if let Err(error) = self.profile.save(&self.directory) {
            self.error = Some(error);
        }
    }

    fn active(&self) -> Option<&Tab> {
        self.profile
            .tabs
            .iter()
            .find(|t| t.id == self.profile.active)
    }

    fn target(&self) -> Result<Target, String> {
        let tab = self.active().ok_or("No active tab.")?;
        Ok(Target {
            tab: tab.id,
            epoch: self.views.get(&tab.id).map_or(0, |v| v.epoch),
            url: tab.url.clone(),
        })
    }

    fn target_matches(&self, target: &Target) -> bool {
        self.profile.active == target.tab
            && self.active().is_some_and(|t| t.url == target.url)
            && self
                .views
                .get(&target.tab)
                .map_or(target.epoch == 0 && target.url == HOME, |v| {
                    v.epoch == target.epoch && v.webview.url().is_ok_and(|url| url == target.url)
                })
    }

    fn cancel_pending(&mut self, reason: &str) {
        if let Some(pending) = self.pending.take() {
            pending.request.finish(Err(reason.into()));
        }
        for request in self.waiting_reads.drain(..) {
            request.finish(Err(reason.into()));
        }
        for wait in self.waits.drain(..) {
            wait.request.finish(Err(reason.into()));
        }
    }

    fn poll_waits(&mut self) {
        let now = Instant::now();
        let mut index = 0;
        while index < self.waits.len() {
            if !self.waits[index].request.live() || now >= self.waits[index].expires {
                let wait = self.waits.remove(index);
                wait.request
                    .finish(Err("Wait timed out or was cancelled.".into()));
                continue;
            }
            if self.waits[index].in_flight {
                index += 1;
                continue;
            }
            if self.profile.active != self.waits[index].target.tab {
                let wait = self.waits.remove(index);
                wait.request
                    .finish(Err("Active page changed while waiting.".into()));
                continue;
            }
            let id = self.waits[index].id;
            let request = self.waits[index].request.clone();
            let target = self.waits[index].target.clone();
            let script = self.waits[index].script.clone();
            let Some(view) = self.views.get(&target.tab) else {
                let wait = self.waits.remove(index);
                wait.request.finish(Err("No web page is open.".into()));
                continue;
            };
            self.waits[index].in_flight = true;
            let sender = self.proxy.clone();
            if let Err(error) = view
                .webview
                .evaluate_script_with_callback(&script, move |raw| {
                    let _ = sender.send_event(Message::WaitEvaluated(id, request, target, raw));
                })
            {
                let wait = self.waits.remove(index);
                wait.request
                    .finish(Err(format!("Cannot inspect page: {error}")));
                continue;
            }
            index += 1;
        }
    }

    fn ensure_view(&mut self, id: u64) -> Result<(), String> {
        let tab = self
            .profile
            .tabs
            .iter()
            .find(|t| t.id == id)
            .ok_or("Tab no longer exists.")?
            .clone();
        if tab.url == HOME || self.views.contains_key(&id) {
            return Ok(());
        }
        if !self.protection_ready {
            return Ok(());
        }
        let webview = WebView::new(
            &self.context,
            self.proxy.clone(),
            Some(id),
            &tab.url,
            bounds(240.0, 65.0, 900.0, 700.0),
            self.window.scale_factor(),
        )?;
        webview.set_visible(false)?;
        self.views.insert(
            id,
            View {
                webview,
                epoch: 1,
                loading: true,
                references: HashMap::new(),
                activity: None,
                sleeping: false,
                zoom: 1.0,
                muted: false,
            },
        );
        Ok(())
    }

    fn close_view(&mut self, id: u64) -> Result<(), String> {
        self.views.remove(&id);
        Ok(())
    }

    fn layout(&mut self) -> Result<(), String> {
        let size = self
            .window
            .inner_size()
            .to_logical::<f64>(self.window.scale_factor());
        let physical = self.window.inner_size();
        let physical = dpi::PhysicalSize::new(physical.width.max(1), physical.height.max(1));
        if self.context.context.size() != physical {
            self.context.context.resize(physical);
        }
        self.chrome.set_scale(self.window.scale_factor());
        let sidebar = if size.width <= 1100.0 { 200.0 } else { 232.0 };
        let agent = if self.agent_open {
            if size.width <= 1100.0 { 300.0 } else { 320.0 }
        } else {
            0.0
        };
        self.chrome
            .set_bounds(bounds(0.0, 0.0, size.width, size.height))
            .map_err(|e| e.to_string())?;
        let minimized = self.window.is_minimized();
        let split = self
            .split
            .filter(|id| *id != self.profile.active && self.views.contains_key(id));
        let left = split_left_tab(self.profile.active, split, self.split_left);
        let top = if self.find_open { 107.0 } else { 65.0 };
        let width = size.width - sidebar - agent - 18.0;
        let pane_width = if split.is_some() {
            (width - 8.0) / 2.0
        } else {
            width
        };
        for (id, view) in &mut self.views {
            view.webview.set_scale(self.window.scale_factor());
            let visible = *id == self.profile.active || split == Some(*id);
            view.webview
                .set_bounds(bounds(
                    sidebar
                        + 9.0
                        + if split.is_some() && left != *id {
                            pane_width + 8.0
                        } else {
                            0.0
                        },
                    top,
                    pane_width,
                    size.height - top - 9.0,
                ))
                .map_err(|e| e.to_string())?;
            view.webview
                .set_visible(visible && self.protection_ready && !self.overlay && !minimized)
                .map_err(|e| e.to_string())?;
            let activity = memory::activity(
                (visible || !self.profile.settings.memory_saver) && !minimized,
                view.loading,
            );
            if view.activity != Some(activity) {
                view.activity = Some(activity);
                view.sleeping = false;
            }
        }
        Ok(())
    }

    fn publish(&mut self) {
        if let Err(error) = self.layout() {
            self.error = Some(error);
        }
        if !self.chrome_ready {
            return;
        }
        let view = self.views.get(&self.profile.active);
        let config = self
            .profile
            .settings
            .assistant
            .then(model::Config::from_env)
            .and_then(Result::ok);
        let tabs: Vec<Value> = self
            .profile
            .tabs
            .iter()
            .map(|tab| {
                let mut value = serde_json::to_value(tab).expect("serializable tab");
                value["sleeping"] =
                    json!(self.views.get(&tab.id).is_some_and(|view| view.sleeping));
                value["muted"] = json!(self.views.get(&tab.id).is_some_and(|view| view.muted));
                value
            })
            .collect();
        let downloads = json!([]);
        let state = json!({"tabs":tabs,"active":self.profile.active,"spaces":self.profile.spaces,"space":self.profile.space,"downloads":downloads,
            "history":self.profile.history,"bookmarks":self.profile.bookmarks,"agentOpen":self.agent_open,
            "settings":self.profile.settings,"closedTabs":self.profile.closed_tabs,"split":self.split,
            "findOpen":self.find_open,"findResult":self.find_result,"zoom":view.map_or(1.0,|view|view.zoom),
            "protection":{"ready":self.protection_ready,"enabled":self.profile.settings.protection,"error":self.protection_error,"version":protection::VERSION},
            "loading":view.is_some_and(|v|v.loading),"canBack":view.is_some_and(|v|v.webview.can_go_back().unwrap_or(false)),"canForward":view.is_some_and(|v|v.webview.can_go_forward().unwrap_or(false)),
            "model":config.as_ref().map(|c|c.model.clone()),"provider":config.as_ref().map(|c|c.provider()),
            "error":self.error,"agentRunning":self.agent_running,"agentStatus":self.agent_status,"messages":self.messages,
            "memory":{"sleeping":self.views.values().filter(|view|view.sleeping).count(),"unloaded":self.profile.tabs.iter().filter(|tab|tab.url!=HOME && !self.views.contains_key(&tab.id)).count()},
            "pending":self.pending.as_ref().map(|p|json!({"id":p.id,"source":p.request.source,"label":p.label,"origin":engine::origin(&p.target.url),"detail":p.detail}))});
        if let Err(error) = self
            .chrome
            .evaluate_script(&format!("window.volteia?.render({state})"))
        {
            eprintln!("Cannot update browser interface: {error}");
        }
        let title = self
            .active()
            .map_or("Volteia Developer Preview".into(), |tab| {
                format!("{} | Volteia Developer Preview", tab.title)
            });
        self.window.set_title(&title);
    }

    fn new_tab(&mut self, url: String) -> Result<(), String> {
        if self.profile.tabs.len() >= profile::MAX_TABS {
            return Err("The 256-tab limit has been reached. Close a tab first.".into());
        }
        self.cancel_pending("Active tab changed. Read the page again.");
        self.split = None;
        self.split_left = None;
        let id = self.profile.next_id;
        self.profile.next_id = id.checked_add(1).ok_or("Tab identifier limit reached.")?;
        self.profile.tabs.push(Tab {
            id,
            url,
            title: "New tab".into(),
            space: self.profile.space,
            pinned: false,
        });
        self.profile.active = id;
        self.ensure_view(id)?;
        self.save();
        Ok(())
    }

    fn switch(&mut self, id: u64) -> Result<(), String> {
        let tab = self
            .profile
            .tabs
            .iter()
            .find(|t| t.id == id)
            .ok_or("Tab no longer exists.")?;
        let space = tab.space;
        if self.split == Some(id) {
            self.split = Some(self.profile.active);
        }
        if space != self.profile.space || tab.url == HOME {
            self.split = None;
            self.split_left = None;
        }
        self.cancel_pending("Active tab changed. Read the page again.");
        self.profile.active = id;
        self.profile.space = space;
        self.ensure_view(id)?;
        self.save();
        if let Some(view) = self.views.get(&id) {
            view.webview.focus().map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    fn navigate(&mut self, input: &str) -> Result<String, String> {
        let url = engine::address_with_search(input, &self.profile.settings.search)?;
        self.cancel_pending("Page changed. Read the page again.");
        let id = self.profile.active;
        if url == HOME {
            self.split = None;
            self.split_left = None;
            self.close_view(id)?;
        }
        if let Some(tab) = self.profile.tabs.iter_mut().find(|t| t.id == id) {
            tab.url = url.clone();
            tab.title = if url == HOME {
                "New tab".into()
            } else {
                url.clone()
            };
        }
        if let Some(view) = self.views.get_mut(&id) {
            view.epoch += 1;
            view.loading = true;
            view.webview.load_url(&url).map_err(|e| e.to_string())?;
        } else {
            self.ensure_view(id)?;
        }
        self.save();
        Ok(url)
    }

    fn handle(&mut self, message: Message) -> Result<(), String> {
        match message {
            Message::Wake => Ok(()),
            Message::Paint(target) => {
                match target {
                    Some(id) => {
                        if let Some(view) = self.views.get(&id) {
                            view.webview.render();
                        }
                    }
                    None => self.chrome.render(),
                }
                self.chrome.composite(&self.context.context);
                for view in self.views.values() {
                    view.webview.composite(&self.context.context);
                }
                self.context.context.present();
                Ok(())
            }
            Message::Focused(id) => {
                if id != self.profile.active && self.split == Some(id) {
                    self.switch(id)?;
                }
                Ok(())
            }
            Message::Found(id, found) => {
                if id == self.profile.active {
                    self.find_result = Some(found);
                }
                Ok(())
            }
            Message::Ui(raw) => {
                let value: Value =
                    serde_json::from_str(&raw).map_err(|_| "Invalid browser command.")?;
                self.command(&value)
            }
            Message::Navigation(id, url) => {
                if let Some(view) = self.views.get_mut(&id) {
                    view.epoch += 1;
                    view.loading = view.webview.page.load_status() != servo::LoadStatus::Complete;
                    view.references.clear();
                }
                if self.pending.as_ref().is_some_and(|p| p.target.tab == id) {
                    self.cancel_pending("Page navigated. Read the page again.");
                }
                if let Some(tab) = self.profile.tabs.iter_mut().find(|t| t.id == id) {
                    tab.url = url;
                }
                Ok(())
            }
            Message::Loaded(id, url, finished) => {
                if let Some(view) = self.views.get_mut(&id) {
                    view.loading = !finished;
                }
                let mut title = None;
                if let Some(tab) = self.profile.tabs.iter_mut().find(|t| t.id == id) {
                    tab.url = url.clone();
                    title = Some(tab.title.clone());
                }
                if finished && let Some(title) = title {
                    self.profile.visit(url, title);
                    self.save();
                }
                if finished && self.profile.active == id {
                    let waiting = std::mem::take(&mut self.waiting_reads);
                    for request in waiting {
                        if request.live() {
                            self.read(request)?;
                        }
                    }
                }
                Ok(())
            }
            Message::Title(id, title) => {
                if let Some(tab) = self.profile.tabs.iter_mut().find(|t| t.id == id) {
                    tab.title = title.chars().take(160).collect();
                }
                self.save();
                Ok(())
            }
            Message::Tool(request) => {
                self.tool(request);
                Ok(())
            }
            Message::Evaluated(request, target, inspect, raw) => {
                if !request.live() {
                    request.finish(Err("Task stopped or request expired.".into()));
                    return Ok(());
                }
                let mutation = matches!(
                    request.action.tool.as_str(),
                    "browser_click" | "browser_fill" | "browser_select"
                ) && !inspect;
                if !mutation && !self.target_matches(&target) {
                    request.finish(Err(
                        "The active page changed. Read it again before acting.".into()
                    ));
                    return Ok(());
                }
                let result = parse_evaluation(&raw);
                if request.action.tool == "browser_read"
                    && let Ok(value) = &result
                    && let Some(view) = self.views.get_mut(&target.tab)
                {
                    view.references.clear();
                    if let Some(elements) = value["elements"].as_array() {
                        for element in elements.iter().take(100) {
                            if let Some(reference) = element["reference"].as_str() {
                                view.references.insert(reference.into(), element.clone());
                            }
                        }
                    }
                }
                if inspect {
                    match result {
                        Ok(value) if value.get("error").is_none() => {
                            let label = match request.action.tool.as_str() {
                                "browser_fill" => "fill a field",
                                "browser_select" => "select an option",
                                _ => "click",
                            };
                            let detail = if request.action.tool == "browser_fill" {
                                format!(
                                    "{}\nText: {}",
                                    value["label"].as_str().unwrap_or("Text field"),
                                    request.action.arguments["text"]
                                        .as_str()
                                        .unwrap_or_default()
                                )
                            } else if request.action.tool == "browser_select" {
                                format!(
                                    "{}\nOption value: {}",
                                    value["label"].as_str().unwrap_or("Select field"),
                                    request.action.arguments["value"]
                                        .as_str()
                                        .unwrap_or_default()
                                )
                            } else {
                                serde_json::to_string_pretty(&value).unwrap_or_default()
                            };
                            self.ask(request, target, label.into(), detail);
                        }
                        Ok(value) => request.finish(Err(value["error"]
                            .as_str()
                            .unwrap_or("Element is unavailable.")
                            .into())),
                        Err(error) => request.finish(Err(error)),
                    }
                } else {
                    request.finish(result);
                }
                Ok(())
            }
            Message::WaitEvaluated(id, request, target, raw) => {
                let Some(wait) = self.waits.iter().position(|wait| wait.id == id) else {
                    request.finish(Err("Wait was cancelled.".into()));
                    return Ok(());
                };
                let current = self.waits.remove(wait);
                if !request.live() || !current.request.live() {
                    current
                        .request
                        .finish(Err("Wait expired or was cancelled.".into()));
                } else if self.profile.active != target.tab {
                    current
                        .request
                        .finish(Err("Active tab changed while waiting.".into()));
                } else {
                    match parse_evaluation(&raw) {
                        Ok(value) if value["matched"] == true => {
                            current.request.finish(Ok(json!({
                                "status":"condition_met",
                                "url":value["url"],
                                "title":value["title"]
                            })))
                        }
                        Ok(_) if Instant::now() < current.expires => {
                            let mut current = current;
                            current.in_flight = false;
                            self.waits.push(current);
                        }
                        Ok(value) => current.request.finish(Err(format!(
                            "Wait timed out at {}.",
                            value["url"].as_str().unwrap_or("the current page")
                        ))),
                        Err(_) if Instant::now() < current.expires => {
                            let mut current = current;
                            current.in_flight = false;
                            self.waits.push(current);
                        }
                        Err(error) => current.request.finish(Err(error)),
                    }
                }
                Ok(())
            }
            Message::Notice(error) => {
                self.error = Some(error);
                Ok(())
            }
            Message::AgentNote(note) => {
                self.agent_status = note;
                Ok(())
            }
            Message::AgentDone(result) => {
                self.agent_running = false;
                self.cancel_pending("Assistant task ended.");
                self.agent_status = "Ready".into();
                match result {
                    Ok(text) => self.messages.push(json!({"role":"assistant","text":text})),
                    Err(text) => self.messages.push(json!({"role":"error","text":text})),
                };
                Ok(())
            }
        }
    }

    fn command(&mut self, value: &Value) -> Result<(), String> {
        let id = value["id"].as_u64().unwrap_or(self.profile.active);
        match value["command"].as_str().unwrap_or_default() {
            "ready" => {
                self.chrome_ready = true;
                Ok(())
            }
            "navigate" => {
                self.navigate(value["url"].as_str().ok_or("An address is required.")?)?;
                Ok(())
            }
            "new_tab" => {
                self.new_tab(HOME.into())?;
                self.chrome
                    .evaluate_script("window.volteia?.focusAddress()")
                    .map_err(|e| e.to_string())
            }
            "cancel_download" | "reveal_download" | "clear_downloads" => {
                Err("Downloads have not been ported to Servo yet.".into())
            }
            "switch_tab" => self.switch(id),
            "close_tab" => {
                self.cancel_pending("A tab was closed.");
                self.close_view(id)?;
                if self.split == Some(id) || self.profile.active == id {
                    self.split = None;
                    self.split_left = None;
                }
                self.profile.close_tab(id);
                if self.profile.tabs.is_empty() {
                    self.new_tab(HOME.into())?;
                } else if self.profile.active == id {
                    let next = self
                        .profile
                        .tabs
                        .iter()
                        .find(|t| t.space == self.profile.space)
                        .unwrap_or(&self.profile.tabs[0])
                        .id;
                    self.switch(next)?;
                }
                self.save();
                Ok(())
            }
            "reopen_tab" => {
                self.cancel_pending("A tab was reopened.");
                let id = self
                    .profile
                    .reopen_tab_at(value["index"].as_u64().unwrap_or(0) as usize)?;
                self.split = None;
                self.split_left = None;
                self.ensure_view(id)?;
                self.save();
                Ok(())
            }
            "duplicate_tab" => {
                let url = self.active().ok_or("No active tab.")?.url.clone();
                self.new_tab(url)
            }
            "move_tab" => {
                let space = value["space"].as_u64().ok_or("Choose a space.")? as usize;
                if space >= self.profile.spaces.len() {
                    return Err("Space does not exist.".into());
                }
                if let Some(tab) = self.profile.tabs.iter_mut().find(|t| t.id == id) {
                    tab.space = space;
                }
                self.split = None;
                self.split_left = None;
                self.switch(id)
            }
            "split" => {
                if value["close"].as_bool() == Some(true) {
                    self.split = None;
                    self.split_left = None;
                    return Ok(());
                }
                let other = value["other"]
                    .as_u64()
                    .ok_or("Choose another tab for split view.")?;
                if other == self.profile.active
                    || !self.profile.tabs.iter().any(|tab| {
                        tab.id == other && tab.space == self.profile.space && tab.url != HOME
                    })
                {
                    return Err("Choose a different web tab in this space.".into());
                }
                if self.active().is_none_or(|tab| tab.url == HOME) {
                    return Err("Open a page before splitting the view.".into());
                }
                self.ensure_view(other)?;
                self.split_left = Some(self.profile.active);
                self.split = Some(other);
                Ok(())
            }
            "find_open" => {
                self.find_open = value["open"].as_bool().unwrap_or(false);
                self.find_result = None;
                self.chrome.focus().map_err(|e| e.to_string())?;
                Ok(())
            }
            "find" => self.find(
                value["query"].as_str().unwrap_or_default(),
                value["backwards"].as_bool().unwrap_or(false),
            ),
            "zoom" => self.set_zoom(
                value["delta"]
                    .as_f64()
                    .filter(|d| [-0.1, 0.0, 0.1].contains(d))
                    .ok_or("Invalid zoom step.")?,
            ),
            "mute_tab" => self.mute(id),
            "protection_options" => self.open_protection(true),
            "settings" => {
                let settings: profile::Settings = serde_json::from_value(value["settings"].clone())
                    .map_err(|_| "Invalid settings.")?;
                if !engine::SEARCH_ENGINES.contains(&settings.search.as_str()) {
                    return Err("Unsupported search engine.".into());
                }
                let protection_changed = settings.protection != self.profile.settings.protection;
                if !settings.assistant {
                    self.cancelled.store(true, Ordering::SeqCst);
                    self.cancel_pending("Assistant disabled in Settings.");
                    self.agent_open = false;
                }
                self.profile.settings = settings;
                self.save();
                if protection_changed || self.protection_error.is_some() {
                    self.load_protection()?;
                    self.ensure_view(self.profile.active)?;
                    if let Some(id) = self.split {
                        self.ensure_view(id)?;
                    }
                }
                for view in self.views.values_mut() {
                    view.activity = None;
                }
                Ok(())
            }
            "clear_history" => {
                self.profile.history.clear();
                self.profile.closed_tabs.clear();
                self.save();
                Ok(())
            }
            "pin_tab" => {
                if let Some(tab) = self.profile.tabs.iter_mut().find(|t| t.id == id) {
                    tab.pinned = !tab.pinned;
                }
                self.save();
                Ok(())
            }
            "reorder_tab" => {
                if let Some(from) = self.profile.tabs.iter().position(|t| t.id == id) {
                    let tab = self.profile.tabs.remove(from);
                    let before = value["before"].as_u64().unwrap_or(0);
                    let to = self
                        .profile
                        .tabs
                        .iter()
                        .position(|t| t.id == before)
                        .unwrap_or(self.profile.tabs.len());
                    self.profile.tabs.insert(to, tab);
                    self.save();
                }
                Ok(())
            }
            "back" | "forward" | "reload" => {
                self.cancel_pending("Human navigation interrupted the action.");
                if let Some(view) = self.views.get(&self.profile.active) {
                    match value["command"].as_str() {
                        Some("back") => view.webview.go_back(),
                        Some("forward") => view.webview.go_forward(),
                        _ => view.webview.reload(),
                    }
                    .map_err(|e| e.to_string())?;
                }
                Ok(())
            }
            "space" => {
                let index = value["index"].as_u64().ok_or("Invalid space.")? as usize;
                if index >= self.profile.spaces.len() {
                    return Err("Space does not exist.".into());
                }
                self.split = None;
                self.split_left = None;
                self.profile.space = index;
                if let Some(id) = self
                    .profile
                    .tabs
                    .iter()
                    .find(|t| t.space == index)
                    .map(|t| t.id)
                {
                    self.switch(id)?;
                } else {
                    self.new_tab(HOME.into())?;
                }
                Ok(())
            }
            "add_space" => {
                let name = value["name"].as_str().unwrap_or_default().trim();
                if name.is_empty() || name.chars().count() > 30 || self.profile.spaces.len() >= 6 {
                    return Err("Use a name up to 30 characters, with at most six spaces.".into());
                }
                self.profile.spaces.push(name.into());
                self.profile.space = self.profile.spaces.len() - 1;
                self.new_tab(HOME.into())
            }
            "bookmark" => {
                if let Some(tab) = self
                    .active()
                    .filter(|t| engine::web_url(&t.url).is_ok())
                    .cloned()
                {
                    if self.profile.bookmarks.iter().any(|p| p.url == tab.url) {
                        self.profile.bookmarks.retain(|p| p.url != tab.url);
                    } else if self.profile.bookmarks.len() < profile::LIBRARY_LIMIT {
                        self.profile.bookmarks.push(Page {
                            url: tab.url,
                            title: tab.title,
                            visited_at: profile::timestamp(),
                        });
                    } else {
                        return Err("The 2,000-bookmark limit has been reached.".into());
                    }
                    self.save();
                }
                Ok(())
            }
            "remove_bookmark" => {
                if let Some(url) = value["url"].as_str() {
                    self.profile.bookmarks.retain(|p| p.url != url);
                    self.save();
                }
                Ok(())
            }
            "agent_panel" => {
                self.agent_open =
                    self.profile.settings.assistant && value["open"].as_bool().unwrap_or(false);
                if self.pending.is_some() {
                    self.agent_open = true;
                }
                Ok(())
            }
            "overlay" => {
                self.overlay = value["open"].as_bool().unwrap_or(false);
                Ok(())
            }
            "dismiss_error" => {
                self.error = None;
                Ok(())
            }
            "approval" => {
                self.approve(id, value["allow"].as_bool().unwrap_or(false));
                Ok(())
            }
            "agent_start" => self.start_agent(value["goal"].as_str().unwrap_or_default()),
            "agent_stop" => {
                self.cancelled.store(true, Ordering::SeqCst);
                self.cancel_pending("Stopped by you.");
                self.agent_status = "Stopping task...".into();
                Ok(())
            }
            _ => Err("Unknown browser command.".into()),
        }
    }

    fn shortcut(&mut self, key: &str) -> Result<(), String> {
        match key {
            "l" | "k" | "j" => {
                self.chrome.focus().map_err(|e| e.to_string())?;
                if key == "l" {
                    self.chrome
                        .evaluate_script("window.volteia?.focusAddress()")
                } else {
                    self.overlay = true;
                    self.chrome.evaluate_script(if key == "j" {
                        "window.volteia?.downloads()"
                    } else {
                        "window.volteia?.palette()"
                    })
                }
                .map_err(|e| e.to_string())
            }
            "t" => self.command(&json!({"command":"new_tab"})),
            "reopen" => self.command(&json!({"command":"reopen_tab"})),
            "f" => {
                self.find_open = true;
                self.chrome.focus().map_err(|e| e.to_string())?;
                self.chrome
                    .evaluate_script("window.volteia?.find()")
                    .map_err(|e| e.to_string())
            }
            "+" => self.set_zoom(0.1),
            "-" => self.set_zoom(-0.1),
            "0" => self.set_zoom(0.0),
            "w" => self.command(&json!({"command":"close_tab","id":self.profile.active})),
            "r" => self.command(&json!({"command":"reload"})),
            "d" => self.command(&json!({"command":"bookmark"})),
            "next" | "previous" => {
                let tabs: Vec<u64> = self
                    .profile
                    .tabs
                    .iter()
                    .filter(|t| t.space == self.profile.space)
                    .map(|t| t.id)
                    .collect();
                if let Some(index) = tabs.iter().position(|id| *id == self.profile.active) {
                    let next = if key == "next" {
                        (index + 1) % tabs.len()
                    } else {
                        (index + tabs.len() - 1) % tabs.len()
                    };
                    self.switch(tabs[next])?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn tool(&mut self, request: Request) {
        if !request.live() {
            request.finish(Err("Request expired.".into()));
            return;
        }
        if let Err(error) = policy::validate(&request.action) {
            request.finish(Err(error));
            return;
        }
        match request.action.tool.as_str() {
            "browser_tabs" => request.finish(Ok(
                json!({"tabs":self.profile.tabs,"active":self.profile.active}),
            )),
            "browser_switch_tab" => {
                let id = request.action.arguments["tabId"]
                    .as_u64()
                    .unwrap_or_default();
                match self.switch(id) {
                    Ok(()) => request.finish(Ok(json!({"status":"tab_selected","tabId":id}))),
                    Err(error) => request.finish(Err(error)),
                }
            }
            "browser_read" => {
                if self
                    .views
                    .get(&self.profile.active)
                    .is_some_and(|v| v.loading)
                {
                    if self.waiting_reads.len() < 4 {
                        self.waiting_reads.push(request);
                    } else {
                        request.finish(Err("Too many pending reads.".into()));
                    }
                } else if let Err(error) = self.read(request) {
                    self.error = Some(error);
                }
            }
            "browser_scroll" => {
                let target = match self.target() {
                    Ok(target) if target.url != HOME => target,
                    Ok(_) => {
                        request.finish(Err("Open a web page before scrolling.".into()));
                        return;
                    }
                    Err(error) => {
                        request.finish(Err(error));
                        return;
                    }
                };
                let pages = request.action.arguments["pages"].as_f64().unwrap_or(1.0);
                let direction = if request.action.arguments["direction"] == "up" {
                    -1.0
                } else {
                    1.0
                };
                let script = format!(
                    "(() => {{const root=document.scrollingElement||document.documentElement;const before=root.scrollTop;root.scrollTop=Math.max(0,Math.min(root.scrollHeight-root.clientHeight,before+window.innerHeight*{pages}*({direction})));return {{status:root.scrollTop===before?'scroll_limit':'scrolled',before,after:root.scrollTop,requestedPages:{pages}}};}})()"
                );
                self.evaluate(request, target, false, &script);
            }
            "browser_wait" => {
                if self.waits.len() >= 4 {
                    request.finish(Err("Too many waits are already active.".into()));
                    return;
                }
                let target = match self.target() {
                    Ok(target) if target.url != HOME => target,
                    Ok(_) => {
                        request.finish(Err(
                            "Open a web page before waiting for page content.".into()
                        ));
                        return;
                    }
                    Err(error) => {
                        request.finish(Err(error));
                        return;
                    }
                };
                self.wait_id = self.wait_id.wrapping_add(1);
                let id = self.wait_id;
                let expected_url = request.action.arguments["url"].as_str().unwrap_or_default();
                let expected_text = request.action.arguments["text"]
                    .as_str()
                    .unwrap_or_default();
                let url = serde_json::to_string(expected_url).unwrap_or_else(|_| "\"\"".into());
                let text = serde_json::to_string(expected_text).unwrap_or_else(|_| "\"\"".into());
                let script = format!(
                    "(() => {{const url={url},text={text};return {{matched:(!url||location.href===url)&&(!text||(document.body?.innerText||'').includes(text)),url:location.href,title:document.title.slice(0,160)}};}})()"
                );
                let timeout = request.action.arguments["timeoutMs"]
                    .as_u64()
                    .unwrap_or(5_000);
                self.waits.push(Wait {
                    id,
                    request,
                    target,
                    script,
                    expires: Instant::now() + Duration::from_millis(timeout),
                    in_flight: false,
                });
            }
            _ if policy::classify(&request.action.tool) == Decision::Confirm => {
                if self.pending.is_some() {
                    request.finish(Err("Another action is awaiting human approval.".into()));
                    return;
                }
                let target = match self.target() {
                    Ok(t) => t,
                    Err(e) => {
                        request.finish(Err(e));
                        return;
                    }
                };
                if request.action.tool == "browser_close_tab" {
                    let id = request.action.arguments["tabId"]
                        .as_u64()
                        .unwrap_or_default();
                    if id != self.profile.active {
                        request.finish(Err("Select the tab before closing it.".into()));
                        return;
                    }
                    let title = self.active().map_or_default(|tab| tab.title.clone());
                    self.ask(request, target, "close this tab".into(), title);
                } else if request.action.tool == "browser_click"
                    || request.action.tool == "browser_fill"
                    || request.action.tool == "browser_select"
                {
                    let reference = request.action.arguments["reference"]
                        .as_str()
                        .unwrap_or_default();
                    let Some(element) = self
                        .views
                        .get(&target.tab)
                        .and_then(|view| view.references.get(reference))
                    else {
                        request.finish(Err(
                            "Unknown or stale element reference. Read the page again.".into(),
                        ));
                        return;
                    };
                    let script = action_script(&request.action, false, Some(element));
                    self.evaluate(request, target, true, &script);
                } else {
                    let label = if request.action.tool == "browser_new_tab" {
                        "open a new tab"
                    } else {
                        "navigate this tab"
                    };
                    let detail = request.action.arguments["url"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned();
                    self.ask(request, target, label.into(), detail);
                }
            }
            _ => request.finish(Err("Tool denied.".into())),
        }
    }

    fn read(&self, request: Request) -> Result<(), String> {
        let target = self.target()?;
        if target.url == HOME {
            request.finish(Ok(json!({"url":HOME,"title":"New tab","text":"Open a website to read its content.","elements":[]})));
        } else {
            self.evaluate(request, target, false, engine::SNAPSHOT_SCRIPT);
        }
        Ok(())
    }

    fn evaluate(&self, request: Request, target: Target, inspect: bool, script: &str) {
        let Some(view) = self.views.get(&target.tab) else {
            request.finish(Err("No web page is open.".into()));
            return;
        };
        let sender = self.proxy.clone();
        let for_callback = request.clone();
        if let Err(error) = view
            .webview
            .evaluate_script_with_callback(script, move |raw| {
                let _ = sender.send_event(Message::Evaluated(
                    for_callback.clone(),
                    target.clone(),
                    inspect,
                    raw,
                ));
            })
        {
            request.finish(Err(format!("Cannot inspect page: {error}")));
        }
    }

    fn ask(&mut self, request: Request, target: Target, label: String, detail: String) {
        if self.pending.is_some() {
            request.finish(Err("Another action is awaiting approval.".into()));
            return;
        }
        self.pending_id += 1;
        let element = self
            .views
            .get(&target.tab)
            .and_then(|view| {
                view.references.get(
                    request.action.arguments["reference"]
                        .as_str()
                        .unwrap_or_default(),
                )
            })
            .cloned();
        self.pending = Some(Pending {
            id: self.pending_id,
            request,
            target,
            label,
            detail,
            element,
        });
        self.agent_open = true;
        let _ = self.chrome.focus();
    }

    fn approve(&mut self, id: u64, allow: bool) {
        if !self.pending.as_ref().is_some_and(|p| p.id == id) {
            return;
        }
        let pending = self.pending.take().expect("pending id was checked");
        if !allow {
            pending
                .request
                .finish(Err("Denied by the human. Do not repeat this action.".into()));
            return;
        }
        if !pending.request.live() || !self.target_matches(&pending.target) {
            pending.request.finish(Err(
                "Approval expired or the page changed. Read it again.".into()
            ));
            return;
        }
        let request = pending.request;
        match request.action.tool.as_str() {
            "browser_navigate" => {
                let result = self
                    .navigate(request.action.arguments["url"].as_str().unwrap_or_default())
                    .map(|url| json!({"status":"navigation_started","url":url}));
                request.finish(result);
            }
            "browser_new_tab" => {
                let url = request.action.arguments["url"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                let result = self
                    .new_tab(url.clone())
                    .map(|_| json!({"status":"navigation_started","url":url}));
                request.finish(result);
            }
            "browser_close_tab" => {
                let id = request.action.arguments["tabId"]
                    .as_u64()
                    .unwrap_or_default();
                let result = self
                    .command(&json!({"command":"close_tab","id":id}))
                    .map(|_| json!({"status":"tab_closed","tabId":id}));
                request.finish(result);
            }
            "browser_click" | "browser_fill" | "browser_select" => {
                let script = action_script(&request.action, true, pending.element.as_ref());
                if let Some(view) = self.views.get_mut(&pending.target.tab) {
                    view.references.remove(
                        request.action.arguments["reference"]
                            .as_str()
                            .unwrap_or_default(),
                    );
                }
                self.evaluate(request, pending.target, false, &script);
            }
            _ => request.finish(Err("Tool denied.".into())),
        }
    }

    fn start_agent(&mut self, goal: &str) -> Result<(), String> {
        if !self.profile.settings.assistant {
            return Err("Assistant is disabled in Settings.".into());
        }
        if self.agent_running {
            return Err("A task is already running. Stop it before starting another.".into());
        }
        if goal.trim().is_empty() || goal.len() > 4000 {
            return Err("Use a task between 1 and 4,000 bytes.".into());
        }
        let config = model::Config::from_env()?;
        self.cancelled = Arc::new(AtomicBool::new(false));
        let cancelled = self.cancelled.clone();
        self.agent_running = true;
        self.agent_open = true;
        self.agent_status = "Starting...".into();
        if self.messages.len() > 30 {
            self.messages.drain(..self.messages.len() - 30);
        }
        self.messages.push(json!({"role":"user","text":goal}));
        let sender = self.proxy.clone();
        let goal = goal.to_owned();
        std::thread::spawn(move || {
            let note_sender = sender.clone();
            let tool_sender = sender.clone();
            let tool_cancelled = cancelled.clone();
            let result = agent::run(
                goal,
                config,
                cancelled,
                move |action| {
                    let (reply, receiver) = mpsc::channel();
                    tool_sender
                        .send_event(Message::Tool(Request {
                            action,
                            source: "Assistant",
                            reply,
                            cancelled: tool_cancelled.clone(),
                            expires: Instant::now() + Duration::from_secs(90),
                        }))
                        .map_err(|_| "Browser closed.")?;
                    receiver
                        .recv_timeout(Duration::from_secs(91))
                        .unwrap_or_else(|_| {
                            Err(
                                "Browser action timed out. Check the page before trying again."
                                    .into(),
                            )
                        })
                },
                move |note| {
                    let _ = note_sender.send_event(Message::AgentNote(note));
                },
            );
            let _ = sender.send_event(Message::AgentDone(result));
        });
        Ok(())
    }
}

fn parse_evaluation(raw: &str) -> Result<Value, String> {
    if raw.len() > 60 * 1024 {
        return Err("Page response exceeded the 60 KB limit.".into());
    }
    let value: Value = serde_json::from_str(raw).map_err(|_| "Page returned invalid data.")?;
    let value = if let Some(inner) = value.as_str() {
        serde_json::from_str(inner).map_err(|_| String::from("Page returned invalid data."))
    } else {
        Ok(value)
    }?;
    if !value.is_object() {
        return Err(
            "The page did not return a readable result. Read it again after loading.".into(),
        );
    }
    if let Some(error) = value.get("error").and_then(Value::as_str) {
        return Err(error.into());
    }
    Ok(value)
}

fn action_script(action: &Action, execute: bool, expected: Option<&Value>) -> String {
    include_str!("../ui/action.js")
        .replace("/*ACTION*/", &action.arguments.to_string())
        .replace(
            "/*EXPECTED*/",
            &expected.unwrap_or(&Value::Null).to_string(),
        )
        .replace(
            "/*FILL*/",
            if action.tool == "browser_fill" {
                "true"
            } else {
                "false"
            },
        )
        .replace(
            "/*SELECT*/",
            if action.tool == "browser_select" {
                "true"
            } else {
                "false"
            },
        )
        .replace("/*EXECUTE*/", if execute { "true" } else { "false" })
}

fn native_shortcut(
    key: &tao::keyboard::Key<'_>,
    modifiers: servo::Modifiers,
) -> Option<&'static str> {
    use tao::keyboard::Key;
    if !modifiers.contains(servo::Modifiers::CONTROL) {
        return matches!(key, Key::F5).then_some("r");
    }
    if modifiers.intersects(servo::Modifiers::ALT | servo::Modifiers::META) {
        return None;
    }
    let shift = modifiers.contains(servo::Modifiers::SHIFT);
    match key {
        Key::Tab => Some(if shift { "previous" } else { "next" }),
        Key::Character(text) => match text.to_ascii_lowercase().as_str() {
            "l" => Some("l"),
            "k" => Some("k"),
            "j" => Some("j"),
            "t" => Some(if shift { "reopen" } else { "t" }),
            "f" => Some("f"),
            "+" | "=" => Some("+"),
            "-" => Some("-"),
            "0" => Some("0"),
            "w" => Some("w"),
            "r" => Some("r"),
            "d" => Some("d"),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::split_left_tab;

    #[test]
    fn split_keeps_panes_distinct_after_focus_and_third_tab_selection() {
        assert_eq!(split_left_tab(1, Some(2), Some(1)), 1);
        assert_eq!(split_left_tab(2, Some(1), Some(1)), 1);
        assert_eq!(split_left_tab(3, Some(2), Some(1)), 3);
        assert_eq!(split_left_tab(3, None, Some(1)), 3);
    }

    #[test]
    fn native_shortcuts_preserve_text_and_altgr() {
        use super::native_shortcut;
        use servo::Modifiers as M;
        use tao::keyboard::Key;
        assert_eq!(native_shortcut(&Key::Character("t"), M::empty()), None);
        assert_eq!(
            native_shortcut(&Key::Character("T"), M::CONTROL | M::SHIFT),
            Some("reopen")
        );
        assert_eq!(native_shortcut(&Key::Tab, M::CONTROL), Some("next"));
        assert_eq!(
            native_shortcut(&Key::Character("l"), M::CONTROL | M::ALT),
            None
        );
    }
}

#[cfg(all(test, windows))]
#[path = "desktop_native_tests.rs"]
#[allow(dead_code)]
pub(crate) mod native_tests;
