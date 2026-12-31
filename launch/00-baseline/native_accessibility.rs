use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use dpi::PhysicalSize;
use servo::accesskit::{Action, ActionRequest, Role, TreeUpdate};
use servo::{
    LoadStatus, Preferences, RenderingContext, ServoBuilder, SoftwareRenderingContext, WebView,
    WebViewBuilder, WebViewDelegate,
};
use url::Url;

#[derive(Default)]
struct Updates(RefCell<Vec<TreeUpdate>>);

impl WebViewDelegate for Updates {
    fn notify_accessibility_tree_update(&self, _: WebView, update: TreeUpdate) {
        self.0.borrow_mut().push(update);
    }
}

// Servo initializes process-global options once, even when libtest runs serially.
#[cfg(test)]
pub(crate) fn in_fresh_process(run: impl FnOnce()) {
    const CHILD: &str = "VOLTEIA_NATIVE_ACCESSIBILITY_CHILD";
    let thread = std::thread::current();
    let name = thread.name().unwrap();
    if std::env::var(CHILD).as_deref() == Ok(name) {
        return run();
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .env(CHILD, name)
        .args(["--exact", name])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("test result: ok. 1 passed;"),
        "{stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn locate_named_link_and_verify_navigation_without_script() {
    in_fresh_process(|| verify_link("<a href='data:text/html,Confirmed'>Continue</a>", false));
}

const ARIA_LINK: &str = "<a aria-label='Continue' href='data:text/html,Confirmed'>Next</a>";

#[test]
fn aria_label_overrides_link_text() {
    in_fresh_process(|| verify_link(ARIA_LINK, false));
}

// Build without libtest against the fork so Servo can relaunch this executable as a renderer.
#[cfg(not(test))]
fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [flag, token] if flag == "--content-process" => {
            eprintln!("content process {}", std::process::id());
            servo::run_content_process(token.clone(), servo::ContentProcessParameters::default());
        }
        [] => verify_stale_link(true),
        [flag] if flag == "--aria-link" => verify_link(ARIA_LINK, true),
        [flag] if flag == "--text-entry" => verify_text_entry(true),
        _ => panic!("unexpected probe arguments"),
    }
}

#[cfg(not(test))]
#[derive(Default)]
struct OfflineForm {
    updates: Rc<Updates>,
    loads: RefCell<Vec<servo::WebResourceLoad>>,
}

#[cfg(not(test))]
impl WebViewDelegate for OfflineForm {
    fn notify_accessibility_tree_update(&self, view: WebView, update: TreeUpdate) {
        self.updates.notify_accessibility_tree_update(view, update);
    }

    fn load_web_resource(&self, _: WebView, load: servo::WebResourceLoad) {
        self.loads.borrow_mut().push(load);
    }
}

#[cfg(not(test))]
pub(crate) fn verify_text_entry(multiprocess: bool) {
    use servo::{InputEvent, Key, KeyState, KeyboardEvent, NamedKey};
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    let offline = Rc::new(OfflineForm::default());
    let updates = offline.updates.clone();
    let (listener, start, delegate): (_, _, Rc<dyn WebViewDelegate>) = if multiprocess {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        (Some(listener), url, updates.clone())
    } else {
        // AppContainer has no network capabilities. Serve the same fixture through Servo.
        (
            None,
            Url::parse("https://form.invalid/").unwrap(),
            offline.clone(),
        )
    };
    let expected = start.join("submit?other=&q=volteia").unwrap();
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let context = Rc::new(SoftwareRenderingContext::new(PhysicalSize::new(640, 480)).unwrap());
    context.make_current().unwrap();
    let servo = ServoBuilder::default()
        .opts(servo::Opts {
            multiprocess,
            ..servo::Opts::default()
        })
        .preferences(Preferences {
            accessibility_enabled: true,
            ..Preferences::default()
        })
        .build();
    let view = WebViewBuilder::new(&servo, context)
        .delegate(delegate)
        .url(start.clone())
        .build();
    view.set_accessibility_active(true);
    let mut target = None;
    let mut typed = false;
    let mut submitted = false;
    let mut response_verified = false;
    let mut enabled_button = None;
    let mut disabled_button = None;
    let mut disabled_deadline = None;
    let mut button_clicked = false;
    let mut button_action_sent = false;
    let mut disabled_verified = false;
    let mut read_only_verified = false;
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        servo.spin_event_loop();
        let mut response = |path: &str| match path {
            "/" => {
                "<!doctype html><form action='/submit'><input name=other aria-label='Other'><input type=text name=q aria-label='Query'><input disabled aria-label='Locked'><input readonly aria-label='Read only'><input type=submit></form>"
            }
            "/favicon.ico" => "",
            "/submit?other=&q=volteia" => {
                assert!(typed && !submitted);
                submitted = true;
                "<!doctype html><p>Confirmed</p><form action='/button'><button name=confirm value=yes aria-label='Confirm action'>Continue</button><button disabled formaction='/disabled'>Unavailable</button></form>"
            }
            "/button?confirm=yes" => {
                assert!(button_action_sent && !button_clicked);
                button_clicked = true;
                "<!doctype html>Button confirmed"
            }
            path => panic!("unexpected request: {path}"),
        };
        if let Some(listener) = &listener {
            if let Ok((mut stream, _)) = listener.accept() {
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut lines = BufReader::new(&stream).lines();
                let request = lines.next().unwrap().unwrap();
                for line in lines {
                    if line.unwrap().is_empty() {
                        break;
                    }
                }
                let mut request = request.split_whitespace();
                assert_eq!(request.next(), Some("GET"));
                let body = response(request.next().unwrap());
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
            }
        } else {
            for load in offline.loads.take() {
                assert_eq!(load.request().method.as_str(), "GET");
                let url = load.request().url.clone().into_url();
                assert_eq!(url.origin(), start.origin());
                let body = response(&url[url::Position::BeforePath..]);
                let mut reply = servo::WebResourceResponse::new(url);
                reply
                    .headers
                    .insert("content-type", "text/html".parse().unwrap());
                let mut stream = load.intercept(reply);
                stream.send_body_data(body.as_bytes().to_vec());
                stream.finish();
            }
        }
        for update in updates.0.take() {
            if !typed && target == Some((update.tree_id, update.focus)) {
                assert_eq!(view.url().as_ref(), Some(&start));
                typed = true;
                for key in "volteia"
                    .chars()
                    .map(|c| Key::Character(c.to_string()))
                    .chain([Key::Named(NamedKey::Enter)])
                {
                    for state in [KeyState::Down, KeyState::Up] {
                        view.notify_input_event(InputEvent::Keyboard(
                            KeyboardEvent::from_state_and_key(state, key.clone()),
                        ));
                    }
                }
            }
            for (id, node) in update.nodes {
                if submitted && node.role() == Role::Button {
                    let click = ActionRequest {
                        action: Action::Click,
                        target_tree: update.tree_id,
                        target_node: id,
                        data: None,
                    };
                    match node.label() {
                        Some("Confirm action") => {
                            assert!(node.supports_action(Action::Click) && !node.is_disabled());
                            enabled_button = Some(click);
                        }
                        Some("Unavailable") => {
                            assert!(node.is_disabled());
                            disabled_button = Some(click);
                        }
                        _ => {}
                    }
                }
                if node.role() == Role::TextInput && node.label() == Some("Locked") {
                    assert!(node.is_disabled());
                    disabled_verified = true;
                } else if node.role() == Role::TextInput && node.label() == Some("Read only") {
                    assert!(node.is_read_only());
                    read_only_verified = true;
                }
                if target.is_none()
                    && node.role() == Role::TextInput
                    && node.label() == Some("Query")
                {
                    assert!(
                        node.supports_action(Action::Focus)
                            && !node.is_disabled()
                            && !node.is_read_only()
                    );
                    target = Some((update.tree_id, id));
                    servo.forward_accessibility_action(ActionRequest {
                        action: Action::Focus,
                        target_tree: update.tree_id,
                        target_node: id,
                        data: None,
                    });
                } else if button_clicked
                    && node.role() == Role::TextRun
                    && node.value() == Some("Button confirmed")
                {
                    assert_eq!(
                        view.url().as_ref(),
                        Some(&start.join("button?confirm=yes").unwrap())
                    );
                    println!(
                        "Query focused; GET /submit?other=&q=volteia; disabled click: no navigation for 500ms; native button click GET /button?confirm=yes; Button confirmed"
                    );
                    return;
                } else if submitted
                    && node.role() == Role::TextRun
                    && node.value() == Some("Confirmed")
                {
                    assert_eq!(view.url().as_ref(), Some(&expected));
                    assert!(disabled_verified && read_only_verified);
                    response_verified = true;
                }
            }
        }
        if !button_action_sent && response_verified && enabled_button.is_some() {
            assert_eq!(view.url().as_ref(), Some(&expected));
            if let Some(until) = disabled_deadline {
                if Instant::now() >= until {
                    button_action_sent = true;
                    servo.forward_accessibility_action(enabled_button.take().unwrap());
                }
            } else if let Some(disabled) = disabled_button.take() {
                servo.forward_accessibility_action(disabled);
                disabled_deadline = Some(Instant::now() + Duration::from_millis(500));
            }
        }
        std::thread::park_timeout(Duration::from_millis(2));
    }
    panic!(
        "text entry timed out: located={} focused={typed} submitted={submitted} response={response_verified} disabled_click={} enabled_click={button_action_sent}",
        target.is_some(),
        disabled_deadline.is_some()
    );
}

#[test]
fn replaced_link_rejects_stale_action() {
    in_fresh_process(|| verify_stale_link(false));
}

pub(crate) fn verify_stale_link(multiprocess: bool) {
    verify_stale_link_with_config(
        servo::Opts {
            multiprocess,
            ..Default::default()
        },
        Preferences {
            accessibility_enabled: true,
            ..Preferences::default()
        },
    );
}

pub(crate) fn verify_stale_link_with_config(opts: servo::Opts, preferences: Preferences) {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let context = Rc::new(SoftwareRenderingContext::new(PhysicalSize::new(640, 480)).unwrap());
    context.make_current().unwrap();
    let servo = ServoBuilder::default()
        .opts(opts)
        .preferences(preferences)
        .build();
    let updates = Rc::new(Updates::default());
    let first =
        Url::parse("data:text/html,<a aria-label='Continue' href='data:text/html,Wrong'>Next</a>")
            .unwrap();
    let replacement = Url::parse(
        "data:text/html,<a aria-label='Continue' href='data:text/html,Confirmed'>Next</a>",
    )
    .unwrap();
    let view = WebViewBuilder::new(&servo, context)
        .delegate(updates.clone())
        .url(first.clone())
        .build();
    view.set_accessibility_active(true);

    let deadline = Instant::now() + Duration::from_secs(15);
    let mut stale = None;
    while stale.is_none() {
        assert!(
            Instant::now() < deadline,
            "initial accessible link timed out"
        );
        servo.spin_event_loop();
        for update in updates.0.take() {
            if let Some((target_node, node)) = update
                .nodes
                .into_iter()
                .find(|(_, node)| node.role() == Role::Link && node.label() == Some("Continue"))
            {
                assert!(node.supports_action(Action::Click));
                stale = Some(ActionRequest {
                    action: Action::Click,
                    target_tree: update.tree_id,
                    target_node,
                    data: None,
                });
            }
        }
        std::thread::park_timeout(Duration::from_millis(2));
    }

    view.load(replacement.clone());
    let mut fresh = None;
    while fresh.is_none() {
        assert!(
            Instant::now() < deadline,
            "replacement accessible link timed out"
        );
        servo.spin_event_loop();
        for update in updates.0.take() {
            if view.url().as_ref() == Some(&replacement)
                && let Some((target_node, node)) = update
                    .nodes
                    .into_iter()
                    .find(|(_, node)| node.role() == Role::Link && node.label() == Some("Continue"))
            {
                assert!(node.supports_action(Action::Click));
                fresh = Some(ActionRequest {
                    action: Action::Click,
                    target_tree: update.tree_id,
                    target_node,
                    data: None,
                });
            }
        }
        std::thread::park_timeout(Duration::from_millis(2));
    }

    let stale = stale.unwrap();
    let fresh = fresh.unwrap();
    assert_ne!(stale, fresh, "replacement reused a stale reference");
    servo.forward_accessibility_action(stale);
    let stale_deadline = Instant::now() + Duration::from_millis(500);
    while Instant::now() < stale_deadline {
        servo.spin_event_loop();
        assert_eq!(
            view.url().as_ref(),
            Some(&replacement),
            "stale target activated a replacement control"
        );
        std::thread::park_timeout(Duration::from_millis(2));
    }
    servo.forward_accessibility_action(fresh);
    loop {
        assert!(
            Instant::now() < deadline,
            "fresh accessible target timed out"
        );
        servo.spin_event_loop();
        for update in updates.0.take() {
            if update
                .nodes
                .iter()
                .any(|(_, node)| node.role() == Role::TextRun && node.value() == Some("Confirmed"))
            {
                assert_eq!(view.url().unwrap().as_str(), "data:text/html,Confirmed");
                println!("Stale target rejected; fresh Continue activated; Confirmed");
                return;
            }
        }
        std::thread::park_timeout(Duration::from_millis(2));
    }
}

fn verify_link(link: &str, multiprocess: bool) {
    verify_link_with(link, multiprocess, |servo, _, action| {
        servo.forward_accessibility_action(action);
    });
}

pub(crate) fn verify_link_with(
    link: &str,
    multiprocess: bool,
    dispatch: impl FnOnce(&servo::Servo, &WebView, ActionRequest),
) {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let context = Rc::new(SoftwareRenderingContext::new(PhysicalSize::new(640, 480)).unwrap());
    context.make_current().unwrap();
    let servo = ServoBuilder::default()
        .opts(servo::Opts {
            multiprocess,
            ..servo::Opts::default()
        })
        .preferences(Preferences {
            accessibility_enabled: true,
            ..Preferences::default()
        })
        .build();
    let updates = Rc::new(Updates::default());
    let start = Url::parse(&format!(
        "data:text/html,<!doctype html><a href='data:text/html,Wrong'>Cancel</a>{link}"
    ))
    .unwrap();
    let view = WebViewBuilder::new(&servo, context)
        .delegate(updates.clone())
        .url(start.clone())
        .build();
    view.set_accessibility_active(true);

    let deadline = Instant::now() + Duration::from_secs(15);
    let mut dispatch = Some(dispatch);
    loop {
        let clicked = dispatch.is_none();
        assert!(Instant::now() < deadline, "timed out; clicked={clicked}");
        servo.spin_event_loop();
        for update in updates.0.take() {
            for (id, node) in update.nodes {
                if dispatch.is_some()
                    && node.role() == Role::Link
                    && node.label() == Some("Continue")
                {
                    assert_eq!(view.url().as_ref(), Some(&start));
                    assert!(node.supports_action(Action::Click));
                    let click = ActionRequest {
                        action: Action::Click,
                        target_tree: update.tree_id,
                        target_node: id,
                        data: None,
                    };
                    dispatch.take().unwrap()(&servo, &view, click);
                } else if clicked
                    && node.role() == Role::TextRun
                    && node.value() == Some("Confirmed")
                {
                    assert_eq!(view.url().unwrap().as_str(), "data:text/html,Confirmed");
                    return;
                }
            }
        }
        if view.load_status() == LoadStatus::Complete {
            assert_ne!(view.url().unwrap().as_str(), "data:text/html,Wrong");
        }
        std::thread::park_timeout(Duration::from_millis(2));
    }
}
