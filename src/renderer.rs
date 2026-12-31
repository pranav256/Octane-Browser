use std::{cell::Cell, rc::Rc};

use dpi::PhysicalSize;
use raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use serde_json::{Value, json};
use servo::{
    ConsoleLogLevel, CreateNewWebViewRequest, EventLoopWaker, JSValue, LoadStatus,
    NavigationRequest, OffscreenRenderingContext, Opts, RenderingContext, Servo, ServoBuilder,
    ServoDelegate, WebResourceLoad, WebResourceResponse, WebView, WebViewBuilder, WebViewDelegate,
    WindowRenderingContext,
};
use tao::{
    dpi::{LogicalPosition, LogicalSize},
    event_loop::EventLoopProxy,
    window::Window,
};
use url::Url;

use crate::desktop::Message;

const CHROME_URL: &str = "http://volteia.invalid/chrome";
const CHROME_PREFIX: &str = "volteia-chrome:";

#[derive(Clone, Copy)]
pub struct Rect {
    pub position: LogicalPosition<f64>,
    pub size: LogicalSize<f64>,
}

#[derive(Clone)]
struct Waker(EventLoopProxy<Message>);

impl EventLoopWaker for Waker {
    fn clone_box(&self) -> Box<dyn EventLoopWaker> {
        Box::new(self.clone())
    }

    fn wake(&self) {
        let _ = self.0.send_event(Message::Wake);
    }
}

pub struct Engine {
    pub servo: Servo,
    pub context: Rc<WindowRenderingContext>,
    pub pages_blocked: Rc<Cell<bool>>,
}

struct ResourceGate(Rc<Cell<bool>>);

impl ServoDelegate for ResourceGate {
    fn load_web_resource(&self, load: WebResourceLoad) {
        if self.0.get() {
            let response = WebResourceResponse::new(load.request().url.clone().into_url());
            load.intercept(response).cancel();
        }
    }
}

pub(crate) fn run_content_process(token: String) {
    if let Err(error) = servo::try_run_content_process(token, Default::default()) {
        eprintln!("Servo content startup failed: {error:?}");
        std::process::exit(1);
    }
}

impl Engine {
    pub fn new(
        window: &Window,
        directory: &std::path::Path,
        proxy: EventLoopProxy<Message>,
    ) -> Result<Self, String> {
        let context = Rc::new(
            WindowRenderingContext::new(
                window.display_handle().map_err(|e| e.to_string())?,
                window.window_handle().map_err(|e| e.to_string())?,
                PhysicalSize::new(window.inner_size().width, window.inner_size().height),
            )
            .map_err(|e| format!("Cannot create Servo rendering context: {e:?}"))?,
        );
        context.make_current().map_err(|e| format!("{e:?}"))?;
        let opts = Opts {
            multiprocess: true,
            storage_directory: Some(directory.join("servo")),
            cache_directory: Some(directory.join("servo/cache")),
            ..Opts::default()
        };
        let servo = ServoBuilder::default()
            .opts(opts)
            .event_loop_waker(Box::new(Waker(proxy)))
            .build();
        let pages_blocked = Rc::new(Cell::new(true));
        servo.set_delegate(Rc::new(ResourceGate(pages_blocked.clone())));
        Ok(Self {
            servo,
            context,
            pages_blocked,
        })
    }
}

struct Delegate {
    tab: Option<u64>,
    proxy: EventLoopProxy<Message>,
    html: Option<String>,
    pages_blocked: Rc<Cell<bool>>,
}

impl WebViewDelegate for Delegate {
    fn notify_new_frame_ready(&self, _: WebView) {
        let _ = self.proxy.send_event(Message::Paint(self.tab));
    }

    fn notify_url_changed(&self, _: WebView, url: Url) {
        if let Some(tab) = self.tab {
            let _ = self.proxy.send_event(Message::Navigation(tab, url.into()));
        }
    }

    fn notify_load_status_changed(&self, view: WebView, status: LoadStatus) {
        if let Some(tab) = self.tab {
            let url = view.url().map(String::from).unwrap_or_default();
            let _ =
                self.proxy
                    .send_event(Message::Loaded(tab, url, status == LoadStatus::Complete));
        }
    }

    fn notify_page_title_changed(&self, _: WebView, title: Option<String>) {
        if let Some(tab) = self.tab {
            let _ = self
                .proxy
                .send_event(Message::Title(tab, title.unwrap_or_default()));
        }
    }

    fn notify_animating_changed(&self, _: WebView, _: bool) {
        let _ = self.proxy.send_event(Message::Wake);
    }

    fn notify_crashed(&self, _: WebView, reason: String, _: Option<String>) {
        let _ = self
            .proxy
            .send_event(Message::Notice(format!("Servo page failed: {reason}")));
    }

    fn request_navigation(&self, _: WebView, request: NavigationRequest) {
        let allowed = if self.tab.is_some() {
            !self.pages_blocked.get() && volteia::engine::navigation_allowed(request.url.as_str())
        } else {
            request.url.as_str() == CHROME_URL
        };
        if allowed {
            request.allow();
        } else {
            request.deny();
        }
    }

    fn request_create_new(&self, _: WebView, _: CreateNewWebViewRequest) {
        // A page cannot create an untracked native window.
    }

    fn show_console_message(&self, _: WebView, _: ConsoleLogLevel, message: String) {
        if self.tab.is_none()
            && let Some(command) = message.strip_prefix(CHROME_PREFIX)
            && command.len() <= volteia::bridge::MAX_FRAME
        {
            let _ = self.proxy.send_event(Message::Ui(command.into()));
        }
    }

    fn load_web_resource(&self, _: WebView, load: WebResourceLoad) {
        if self.tab.is_some() {
            if self.pages_blocked.get() {
                let response = WebResourceResponse::new(load.request().url.clone().into_url());
                load.intercept(response).cancel();
            }
            return;
        }
        let Some(html) = &self.html else { return };
        let url = load.request().url.clone().into_url();
        if url.scheme() == "data" {
            return;
        }
        let response = WebResourceResponse::new(url.clone());
        if url.as_str() != CHROME_URL {
            load.intercept(response).cancel();
            return;
        }
        let headers = [(
            http::header::CONTENT_TYPE,
            http::HeaderValue::from_static("text/html; charset=utf-8"),
        )]
        .into_iter()
        .collect();
        let mut stream = load.intercept(response.headers(headers));
        stream.send_body_data(html.as_bytes().to_vec());
        stream.finish();
    }
}

pub struct Surface {
    pub page: WebView,
    context: Rc<OffscreenRenderingContext>,
    bounds: Cell<Rect>,
    visible: Cell<bool>,
    rendered: Cell<bool>,
    scale: Cell<f64>,
}

impl Surface {
    pub fn new(
        engine: &Engine,
        proxy: EventLoopProxy<Message>,
        tab: Option<u64>,
        url: &str,
        bounds: Rect,
        scale: f64,
    ) -> Result<Self, String> {
        let html = tab.is_none().then(volteia::engine::chrome_html);
        let html = html.map(|html| {
            html.replace(
                "<script>",
                "<script>window.ipc={postMessage:message=>console.log('volteia-chrome:'+message)};",
            )
        });
        let context = Rc::new(engine.context.offscreen_context(PhysicalSize::new(
            (bounds.size.width * scale).round().max(1.0) as u32,
            (bounds.size.height * scale).round().max(1.0) as u32,
        )));
        let page = WebViewBuilder::new(&engine.servo, context.clone())
            .url(
                Url::parse(if tab.is_none() { CHROME_URL } else { url })
                    .map_err(|e| e.to_string())?,
            )
            .hidpi_scale_factor(euclid::Scale::new(scale as f32))
            .delegate(Rc::new(Delegate {
                tab,
                proxy,
                html,
                pages_blocked: engine.pages_blocked.clone(),
            }))
            .build();
        page.set_focused(tab.is_none());
        Ok(Self {
            page,
            context,
            bounds: Cell::new(bounds),
            visible: Cell::new(true),
            rendered: Cell::new(false),
            scale: Cell::new(scale),
        })
    }

    pub fn set_scale(&self, scale: f64) {
        if self.scale.replace(scale) != scale {
            self.page
                .set_hidpi_scale_factor(euclid::Scale::new(scale as f32));
        }
    }

    pub fn set_bounds(&self, bounds: Rect) -> Result<(), String> {
        self.bounds.set(bounds);
        let size = PhysicalSize::new(
            (bounds.size.width * self.scale.get()).round().max(1.0) as u32,
            (bounds.size.height * self.scale.get()).round().max(1.0) as u32,
        );
        if self.context.size() != size {
            self.page.resize(size);
            self.rendered.set(false);
        }
        Ok(())
    }

    pub fn set_visible(&self, visible: bool) -> Result<(), String> {
        if self.visible.replace(visible) != visible {
            if visible {
                self.page.show();
                self.rendered.set(false);
            } else {
                self.page.hide();
            }
        }
        Ok(())
    }

    pub fn contains(&self, x: f64, y: f64) -> bool {
        let rect = self.bounds.get();
        self.visible.get()
            && x >= rect.position.x
            && y >= rect.position.y
            && x < rect.position.x + rect.size.width
            && y < rect.position.y + rect.size.height
    }

    pub fn point(&self, x: f64, y: f64) -> servo::WebViewPoint {
        let rect = self.bounds.get();
        servo::DevicePoint::new(
            ((x - rect.position.x) * self.scale.get()) as f32,
            ((y - rect.position.y) * self.scale.get()) as f32,
        )
        .into()
    }

    pub fn render(&self) {
        if self.visible.get() {
            self.page.paint();
            self.rendered.set(true);
        }
    }

    pub fn composite(&self, parent: &WindowRenderingContext) {
        if !self.visible.get() {
            return;
        }
        if !self.rendered.get() {
            self.render();
        }
        if let Err(error) = parent.make_current() {
            eprintln!("Cannot present Servo surface: {error:?}");
            return;
        }
        parent.prepare_for_rendering();
        if let Some(blit) = self.context.render_to_parent_callback() {
            let rect = self.bounds.get();
            let scale = self.scale.get();
            let x = (rect.position.x * scale).round() as i32;
            let width = (rect.size.width * scale).round() as i32;
            let height = (rect.size.height * scale).round() as i32;
            let y = parent.size().height as i32 - (rect.position.y * scale).round() as i32 - height;
            blit(&parent.glow_gl_api(), euclid::rect(x, y, width, height));
        }
    }

    pub fn evaluate_script(&self, script: &str) -> Result<(), String> {
        self.page.evaluate_javascript(script, |result| {
            if let Err(error) = result {
                eprintln!("Servo script failed: {error:?}");
            }
        });
        Ok(())
    }

    pub fn evaluate_script_with_callback(
        &self,
        script: &str,
        callback: impl FnOnce(String) + 'static,
    ) -> Result<(), String> {
        self.page.evaluate_javascript(script, move |result| {
            let value = result
                .map(js_value)
                .unwrap_or_else(|error| json!({"error":format!("Servo script failed: {error:?}")}));
            callback(value.to_string());
        });
        Ok(())
    }

    pub fn url(&self) -> Result<String, String> {
        self.page
            .url()
            .map(String::from)
            .ok_or("Page URL is not ready.".into())
    }
    pub fn can_go_back(&self) -> Result<bool, String> {
        Ok(self.page.can_go_back())
    }
    pub fn can_go_forward(&self) -> Result<bool, String> {
        Ok(self.page.can_go_forward())
    }
    pub fn go_back(&self) -> Result<(), String> {
        self.page.go_back(1);
        Ok(())
    }
    pub fn go_forward(&self) -> Result<(), String> {
        self.page.go_forward(1);
        Ok(())
    }
    pub fn reload(&self) -> Result<(), String> {
        self.page.reload();
        Ok(())
    }
    pub fn load_url(&self, url: &str) -> Result<(), String> {
        self.page.load(Url::parse(url).map_err(|e| e.to_string())?);
        Ok(())
    }
    pub fn zoom(&self, zoom: f64) -> Result<(), String> {
        self.page.set_page_zoom(zoom as f32);
        Ok(())
    }
    pub fn focus(&self) -> Result<(), String> {
        self.page.set_focused(true);
        Ok(())
    }

    pub fn keyboard(&self, event: &tao::event::KeyEvent, modifiers: servo::Modifiers) {
        use tao::keyboard::{Key, KeyLocation};
        let key = match event.logical_key {
            Key::Character(text) => servo::Key::Character(text.into()),
            Key::Space => servo::Key::Character(" ".into()),
            Key::Super => servo::Key::Named(servo::NamedKey::Meta),
            _ => format!("{:?}", event.logical_key)
                .parse()
                .unwrap_or_default(),
        };
        let location = match event.location {
            KeyLocation::Left => servo::Location::Left,
            KeyLocation::Right => servo::Location::Right,
            KeyLocation::Numpad => servo::Location::Numpad,
            _ => servo::Location::Standard,
        };
        self.page.notify_input_event(servo::InputEvent::Keyboard(
            servo::KeyboardEvent::new_without_event(
                if event.state == tao::event::ElementState::Pressed {
                    servo::KeyState::Down
                } else {
                    servo::KeyState::Up
                },
                key,
                format!("{:?}", event.physical_key)
                    .parse()
                    .unwrap_or(servo::Code::Unidentified),
                location,
                modifiers,
                event.repeat,
                false,
            ),
        ));
    }
}

fn js_value(value: JSValue) -> Value {
    match value {
        JSValue::Undefined | JSValue::Null => Value::Null,
        JSValue::Boolean(value) => json!(value),
        JSValue::Number(value) => json!(value),
        JSValue::String(value)
        | JSValue::Element(value)
        | JSValue::ShadowRoot(value)
        | JSValue::Frame(value)
        | JSValue::Window(value) => Value::String(value),
        JSValue::Array(values) => Value::Array(values.into_iter().map(js_value).collect()),
        JSValue::Object(values) => Value::Object(
            values
                .into_iter()
                .map(|(key, value)| (key, js_value(value)))
                .collect(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn javascript_results_preserve_object_shape_and_unicode() {
        let value = JSValue::Object(
            [
                ("text".into(), JSValue::String("draft 🦀".into())),
                (
                    "items".into(),
                    JSValue::Array(vec![JSValue::Boolean(true), JSValue::Null]),
                ),
            ]
            .into_iter()
            .collect(),
        );
        assert_eq!(
            js_value(value),
            json!({"text":"draft 🦀","items":[true,null]})
        );
    }
}
