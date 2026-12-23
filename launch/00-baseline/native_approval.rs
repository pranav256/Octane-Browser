//! Local-only decision seam. The desktop approval UI is not involved in this test.
use std::sync::{Arc, atomic::AtomicBool, mpsc};
use std::time::{Duration, Instant};

use octane::bridge::Request;
use octane::policy::{self, Action, Decision};
use servo::accesskit::ActionRequest;
use servo::{WebView, WebViewId};
use url::Url;

struct PendingClick {
    request: Request,
    view: WebViewId,
    url: Url,
    target: ActionRequest,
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
            let action = Action {
                tool: "browser_click".into(),
                arguments: serde_json::json!({"reference": format!("o-{}", target.target_node.0)}),
            };
            policy::validate(&action).unwrap();
            assert_eq!(policy::classify(&action.tool), Decision::Confirm);
            let (reply, _receiver) = mpsc::channel();
            let pending = |expires, cancelled| {
                Some(PendingClick {
                    request: Request {
                        action: action.clone(),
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
            let deadline = Instant::now() + Duration::from_secs(5);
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
