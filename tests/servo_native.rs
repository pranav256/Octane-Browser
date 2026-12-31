#[path = "../src/desktop.rs"]
#[allow(dead_code, unused_imports)]
mod desktop;
#[path = "../src/renderer.rs"]
#[allow(dead_code, unused_imports)]
mod renderer;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [flag, token] = args.as_slice()
        && flag == "--content-process"
    {
        renderer::run_content_process(token.clone());
        return;
    }
    rustls::crypto::aws_lc_rs::default_provider()
        .install_default()
        .expect("TLS provider");
    if args == ["--ui-refresh-only"] {
        desktop::native_tests::native_ui_refresh();
        return;
    }
    if args == ["--scroll-only"] {
        desktop::native_tests::native_scroll_input();
        return;
    }
    if args == ["--memory-cycles-only"] {
        desktop::native_tests::native_memory_cycles();
        return;
    }
    if let [flag, label, url] = args.as_slice()
        && flag == "--real-site-only"
    {
        desktop::native_tests::native_real_site(label, url);
        return;
    }
    if args.first().is_some_and(|arg| arg == "--performance-only") {
        desktop::native_tests::native_performance(
            args.get(1).map(String::as_str).unwrap_or("current"),
        );
        return;
    }
    if args == ["--startup-only"] {
        desktop::native_tests::native_startup_and_recovery();
        return;
    }
    if args == ["--agent-only"] {
        desktop::native_tests::native_bridge_approvals_and_page_state();
        return;
    }
    assert!(
        std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--startup-only")
            .status()
            .expect("Run native startup regression")
            .success(),
        "Native startup regression failed"
    );
    assert!(
        std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--scroll-only")
            .status()
            .expect("Run native wheel scroll regression")
            .success(),
        "Native wheel scroll regression failed"
    );
    assert!(
        std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--ui-refresh-only")
            .status()
            .expect("Run native chrome refresh regression")
            .success(),
        "Native chrome refresh regression failed"
    );
    desktop::native_tests::native_bridge_approvals_and_page_state();
}
