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

#[test]
fn locate_named_link_and_verify_navigation_without_script() {
    verify_link("<a href='data:text/html,Confirmed'>Continue</a>", false);
}

const ARIA_LINK: &str = "<a aria-label='Continue' href='data:text/html,Confirmed'>Next</a>";

#[test]
#[ignore = "Servo 0.9.0 exposes Next instead of Continue; recheck on fork integration (#50512)"]
fn aria_label_overrides_link_text() {
    verify_link(ARIA_LINK, false);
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
        [] => verify_stale_link(),
        [flag] if flag == "--aria-link" => verify_link(ARIA_LINK, true),
        _ => panic!("unexpected probe arguments"),
    }
}

#[cfg(not(test))]
fn verify_stale_link() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let context = Rc::new(SoftwareRenderingContext::new(PhysicalSize::new(640, 480)).unwrap());
    context.make_current().unwrap();
    let servo = ServoBuilder::default()
        .opts(servo::Opts {
            multiprocess: true,
            ..servo::Opts::default()
        })
        .preferences(Preferences {
            accessibility_enabled: true,
            ..Preferences::default()
        })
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

    servo.forward_accessibility_action(stale.unwrap());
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
    servo.forward_accessibility_action(fresh.unwrap());
    loop {
        assert!(
            Instant::now() < deadline,
            "fresh accessible target timed out"
        );
        servo.spin_event_loop();
        if view
            .url()
            .as_ref()
            .is_some_and(|url| url.as_str() == "data:text/html,Confirmed")
        {
            println!("Stale target rejected; fresh Continue activated");
            return;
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
