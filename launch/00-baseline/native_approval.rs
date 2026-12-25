//! Local-only decision seam. The desktop approval UI is not involved in this test.
use std::cell::Cell;
use std::rc::Rc;
use std::sync::{Arc, atomic::AtomicBool, mpsc};
use std::time::{Duration, Instant};

use octane::bridge::Request;
use octane::policy::{self, Action, Decision};
use servo::accesskit::{Action as NativeAction, ActionRequest, Role, TreeUpdate};
use servo::{LoadStatus, WebView, WebViewBuilder, WebViewDelegate, WebViewId};
use url::Url;

struct PendingClick {
    request: Request,
    view: WebViewId,
    url: Url,
    target: ActionRequest,
}

#[derive(Default)]
struct ContinueLink {
    click: Cell<Option<ActionRequest>>,
    confirmed: Cell<bool>,
}

impl WebViewDelegate for ContinueLink {
    fn notify_accessibility_tree_update(&self, _: WebView, update: TreeUpdate) {
        for (target_node, node) in update.nodes {
            if node.role() == Role::Link && node.label() == Some("Continue") {
                assert!(node.supports_action(NativeAction::Click));
                self.click.set(Some(ActionRequest {
                    action: NativeAction::Click,
                    target_tree: update.tree_id,
                    target_node,
                    data: None,
                }));
            } else if node.role() == Role::TextRun && node.value() == Some("Confirmed") {
                self.confirmed.set(true);
            }
        }
    }
}

fn decide(
    pending: &mut Option<PendingClick>,
    allow: bool,
    active: &WebView,
    current: &ActionRequest,
) -> Option<ActionRequest> {
    let click = pending.take()?;
    (allow
        && click.request.live()
        && active.id() == click.view
        && active.load_status() == LoadStatus::Complete
        && active.url().as_ref() == Some(&click.url)
        && click.target == *current)
        .then_some(click.target)
}

#[test]
fn approve_one_native_click_and_verify_destination() {
    // Servo initializes process-global options once. Don't share the baseline test's engine.
    const CHILD: &str = "OCTANE_NATIVE_APPROVAL_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let name = std::thread::current().name().unwrap().to_owned();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .env(CHILD, "1")
            .args(["--exact", &name])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    super::baseline::verify_link_with(
        "<a href='data:text/html,Confirmed'>Continue</a>",
        false,
        |servo, view, target| {
            let (reply, _receiver) = mpsc::channel();
            let pending_for = |view: &WebView, target: &ActionRequest, expires, cancelled| {
                let action = Action {
                    tool: "browser_click".into(),
                    arguments: serde_json::json!({"reference": format!("o-{}", target.target_node.0)}),
                };
                policy::validate(&action).unwrap();
                assert_eq!(policy::classify(&action.tool), Decision::Confirm);
                Some(PendingClick {
                    request: Request {
                        action,
                        source: "fixture",
                        reply: reply.clone(),
                        cancelled: Arc::new(AtomicBool::new(cancelled)),
                        expires,
                    },
                    view: view.id(),
                    url: view.url().unwrap(),
                    target: target.clone(),
                })
            };
            let pending = |expires, cancelled| pending_for(view, &target, expires, cancelled);
            let link = Rc::new(ContinueLink::default());
            let start = view.url().unwrap();
            let other = WebViewBuilder::new(servo, view.rendering_context())
                .delegate(link.clone())
                .url(start.clone())
                .build();
            other.set_accessibility_active(true);
            let deadline = Instant::now() + Duration::from_secs(5);
            let wait_for_link = || loop {
                assert!(
                    Instant::now() < deadline,
                    "second view did not expose Continue"
                );
                servo.spin_event_loop();
                if other.load_status() == LoadStatus::Complete
                    && let Some(click) = link.click.take()
                {
                    assert_eq!(other.url(), view.url());
                    break click;
                }
                std::thread::park_timeout(Duration::from_millis(2));
            };
            let original = wait_for_link();
            assert_ne!(view.id(), other.id());
            let mut switched = pending(deadline, false);
            assert!(decide(&mut switched, true, &other, &target).is_none());
            assert!(decide(&mut switched, true, view, &target).is_none());
            let mut loading = pending_for(&other, &original, deadline, false);
            let mut replaced = pending_for(&other, &original, deadline, false);
            other.reload();
            assert!(
                decide(&mut loading, true, &other, &original).is_none(),
                "approved during reload"
            );
            let fresh = wait_for_link();
            assert_ne!(original, fresh, "same URL reused the old reference");
            assert!(decide(&mut replaced, true, &other, &fresh).is_none());
            assert!(decide(&mut loading, true, &other, &original).is_none());
            let mut renewed = pending_for(&other, &fresh, deadline, false);
            let click = decide(&mut renewed, true, &other, &fresh).unwrap();
            servo.forward_accessibility_action(click);
            while !link.confirmed.get() {
                assert!(
                    Instant::now() < deadline,
                    "fresh click did not reach Confirmed"
                );
                servo.spin_event_loop();
                std::thread::park_timeout(Duration::from_millis(2));
            }
            assert_eq!(other.url().unwrap().as_str(), "data:text/html,Confirmed");
            assert_eq!(view.url(), Some(start));
            let mut denied = pending(deadline, false);
            assert!(decide(&mut denied, false, view, &target).is_none());
            assert!(decide(&mut denied, true, view, &target).is_none());
            assert!(decide(&mut pending(Instant::now(), false), true, view, &target).is_none());
            assert!(decide(&mut pending(deadline, true), true, view, &target).is_none());
            let mut changed = target.clone();
            changed.target_node.0 ^= 1;
            assert!(decide(&mut pending(deadline, false), true, view, &changed).is_none());
            let mut approved = pending(deadline, false);
            let click = decide(&mut approved, true, view, &target).unwrap();
            servo.forward_accessibility_action(click);
            assert!(decide(&mut approved, true, view, &target).is_none());
        },
    );
}
