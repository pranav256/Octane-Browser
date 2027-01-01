// shortcut: forwards through an unsandboxed proxy, replace before production containment.
type Content = servo_constellation::UnprivilegedContent;
use super::windows_worker_resources;
type Delivery = (Content, ipc_channel::ipc::IpcSender<()>);
const FETCH_BODY: &[u8] = b"volteia callback resource control";

unsafe extern "C" {
    fn check_child(parent: u32, path: *const u16, input: usize, output: usize) -> i32;
    fn launch_inherited_ipc(
        path: *const u16,
        name: *const u16,
        mode: *const u16,
        sandboxed: bool,
    ) -> i32;
    fn launch_inherited_namespace(
        path: *const u16,
        name: *const u16,
        mode: *const u16,
        sandboxed: bool,
        input: usize,
        output: usize,
    ) -> i32;
    fn take_namespace_pipe(value: usize, parent: u32, writing: bool) -> usize;
    fn check_namespace_pipe_refusals(input: usize, output: usize, parent: u32) -> bool;
    fn initialize_ipc_export(
        input: usize,
        output: usize,
        parent: u32,
        combined: bool,
        invalid: bool,
    );
    fn check_ipc_export_refusals() -> bool;
    fn advance_ipc_export(sandboxed: bool) -> bool;
    fn arm_ipc_destination() -> bool;
    fn check_ipc_destination() -> bool;
    fn check_ipc_runtime_refusals() -> bool;
    fn await_ipc_runtime_receipt(previous: usize, timeout_ms: u32) -> usize;
    fn arm_ipc_runtime_receiver() -> bool;
    fn finish_ipc_export(sandboxed: bool) -> bool;
    fn begin_ipc_receipt(required: u32) -> usize;
    fn expect_ipc_receipt(id: usize);
    fn end_ipc_receipt(id: usize) -> u32;
    fn launch_ipc_receipt(bootstrap: usize) -> usize;
    fn cancel_ipc_receipt(bootstrap: usize) -> bool;
    fn check_ipc_callback_drop(released: bool) -> bool;
    fn observe_ipc_receive_return(receipt: usize, failed: bool) -> bool;
    fn check_ipc_partial_cancel(bootstrap: usize) -> bool;
}

fn wide(value: &str) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    std::ffi::OsStr::new(value)
        .encode_wide()
        .chain(Some(0))
        .collect()
}

pub fn run(args: &[String]) -> bool {
    let native_http = matches!(args, [_, flag] if flag == "--native-http");
    let (native, native_memory) = match args {
        [mode, flag]
            if matches!(
                mode.as_str(),
                "--execute-provider-control" | "--execute-provider-sandbox"
            ) && matches!(
                flag.as_str(),
                "--native-link" | "--native-memory" | "--native-http"
            ) =>
        {
            (true, flag == "--native-memory")
        }
        _ => (false, false),
    };
    let args = if native { &args[..1] } else { args };
    if let [mode] = args
        && matches!(
            mode.as_str(),
            "--graph-control"
                | "--graph-sandbox"
                | "--namespace-control"
                | "--namespace-sandbox"
                | "--execute-control"
                | "--execute-sandbox"
                | "--execute-provider-control"
                | "--execute-provider-sandbox"
                | "--document-control"
                | "--document-sandbox"
                | "--document-http-control"
                | "--document-http-sandbox"
                | "--fetch-control"
                | "--fetch-sandbox"
                | "--fetch-repeat-control"
                | "--fetch-repeat-sandbox"
                | "--namespace-provider-control"
                | "--namespace-provider-sandbox"
                | "--namespace-provider-missing-sandbox"
                | "--namespace-provider-disconnect-sandbox"
                | "--namespace-provider-silent-sandbox"
                | "--namespace-provider-malformed-sandbox"
        )
    {
        let sandboxed = mode.ends_with("-sandbox");
        let document = mode.starts_with("--document-");
        let document_http = mode.starts_with("--document-http-");
        let execute = document || mode.starts_with("--execute-");
        let fetch = mode.starts_with("--fetch-");
        let rounds = if mode.starts_with("--fetch-repeat-") {
            2
        } else {
            1
        };
        let fetch_fault = std::env::var("VOLTEIA_FETCH_FAULT").unwrap_or_default();
        assert!(matches!(
            fetch_fault.as_str(),
            "" | "launch"
                | "late"
                | "disconnect"
                | "timeout"
                | "claimed"
                | "partial"
                | "partial-timeout"
        ));
        assert!(rounds == 1 || fetch_fault.is_empty());
        let fixture = ((fetch && fetch_fault.is_empty()) || document_http || native_http)
            .then(|| fetch_fixture(document_http || native_http, rounds));
        let provider = mode
            .strip_prefix("--namespace-provider-")
            .or_else(|| mode.strip_prefix("--execute-provider-"));
        let worker_relay = mode == "--execute-provider-sandbox";
        let relay_document = document || worker_relay;
        let namespace = mode.starts_with("--namespace-") && provider.is_none();
        let token_mode = if sandboxed { "sandbox" } else { "control" };
        let fault =
            provider
                .map(|value| value.split('-').next().unwrap())
                .map(|value| match value {
                    "control" | "sandbox" => "ok",
                    other => other,
                });
        let mode = if fetch {
            format!(
                "payload-graph-fetch-{}{token_mode}-notify",
                if rounds == 2 { "repeat-" } else { "" }
            )
        } else if document_http {
            format!("payload-graph-document-http-{token_mode}")
        } else if document {
            format!("payload-graph-document-{token_mode}")
        } else if execute && provider.is_some() {
            format!("payload-graph-execute-provider-{token_mode}")
        } else if let Some(fault) = fault {
            format!("payload-graph-provider-{fault}-{token_mode}-notify")
        } else if execute {
            format!("payload-graph-execute-{token_mode}")
        } else if namespace {
            format!("payload-graph-namespace-{token_mode}-notify")
        } else {
            format!("payload-graph-{token_mode}-notify")
        };
        // Captured pipes stay open until the proxy finishes after the root exits.
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .arg("--page")
            .env(super::MODE, mode)
            .env("VOLTEIA_NATIVE_LINK", if native { "1" } else { "0" })
            .env(
                "VOLTEIA_NATIVE_MEMORY",
                if native_memory { "1" } else { "0" },
            )
            .env("VOLTEIA_NATIVE_HTTP", if native_http { "1" } else { "0" });
        if native_memory {
            command.env("RUST_LOG", "profile_traits=warn,net_traits=warn");
        }
        if let Some((url, _)) = &fixture {
            command.env("VOLTEIA_FETCH_URL", url);
        } else if fetch {
            command.env("VOLTEIA_FETCH_URL", "http://127.0.0.1:9/callback-control");
        }
        let output = command.output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        print!("{stdout}");
        eprint!("{stderr}");
        assert!(output.status.success());
        assert!(!stderr.contains("panicked at"));
        if fetch && !fetch_fault.is_empty() {
            if fetch_fault != "launch" {
                assert_eq!(
                    stdout
                        .lines()
                        .filter(|line| *line == "child_reaped=1")
                        .count(),
                    1
                );
                assert!(!stdout.contains("child_reap_failed="));
            }
            assert_eq!(stderr.matches("embedder notified").count(), 1);
            assert!(stderr.contains(&format!(
                "startup_graph_fetch_fault={fetch_fault} sandboxed={sandboxed} transfer_stopped=true cleanup=true"
            )));
            let cleanup = match fetch_fault.as_str() {
                "disconnect" | "timeout" | "partial" | "partial-timeout" => {
                    "accepted=1 claimed=0 closed=1"
                }
                "claimed" => "accepted=1 claimed=1 closed=0",
                _ => "accepted=0 claimed=0 closed=0",
            };
            assert!(stdout.contains(&format!("broker_cleanup {cleanup} verified=1")));
            if matches!(
                fetch_fault.as_str(),
                "disconnect" | "timeout" | "partial" | "partial-timeout"
            ) {
                assert!(stdout.contains(&format!(
                    "broker_callback_fault={fetch_fault} operation=3 accepted=true controls_open=true"
                )));
                let token = u8::from(sandboxed);
                assert!(stdout.contains(&format!(
                    "container_expected={token} container_observed={token} token_measured=1 child_exit=254"
                )));
                if matches!(fetch_fault.as_str(), "timeout" | "partial-timeout") {
                    assert!(stdout.contains(
                        "broker_runtime_receive_failed deadline_expired=1 child_running=1 controls_open=1"
                    ));
                }
            }
            if matches!(fetch_fault.as_str(), "partial" | "partial-timeout") {
                for (prefix, suffix) in [
                    ("broker_partial_pending receipt=", " buffered=4"),
                    (
                        "broker_partial_cancel receipt=",
                        " pending=true exact_operation=true",
                    ),
                    (
                        "broker_partial_completion receipt=",
                        " aborted=true cancelled=true",
                    ),
                    ("broker_partial_receive_return receipt=", " failed=true"),
                ] {
                    let mut lines = stdout.lines().filter(|line| line.starts_with(prefix));
                    let line = lines.next().unwrap_or_else(|| panic!("missing {prefix}"));
                    assert!(lines.next().is_none(), "repeated {prefix}");
                    assert!(line.ends_with(suffix), "unexpected {line}");
                }
            }
            if fetch_fault == "partial" {
                assert_eq!(
                    stdout.matches("broker_partial_before_terminate=1").count(),
                    1
                );
                let mut verified = stdout
                    .lines()
                    .filter(|line| line.starts_with("broker_partial_verified receipt="));
                assert!(
                    verified
                        .next()
                        .unwrap()
                        .ends_with(" child_running=true controls_open=true")
                );
                assert!(verified.next().is_none());
            } else if fetch_fault == "partial-timeout" {
                assert_eq!(stdout.matches("broker_partial_cleanup_cancel=1").count(), 1);
                assert!(!stdout.contains("broker_partial_before_terminate="));
                assert_eq!(
                    stderr
                        .matches("startup_graph_fetch_partial_after_join=true")
                        .count(),
                    1
                );
            }
            if fetch_fault == "claimed" {
                assert!(
                    stdout.contains("broker_typed_callback_drop released=true reused=1 valid=1")
                );
                assert_eq!(stdout.matches("broker_parent_receipt=").count(), 2);
            }
            if sandboxed && fetch_fault != "launch" {
                assert!(stdout.contains("profile_cleanup=0x00000000"));
            }
            return true;
        }
        assert_eq!(
            stderr.matches("embedder notified").count(),
            usize::from(!execute)
        );
        if execute {
            if native {
                assert!(stderr.contains(if native_http {
                    "startup_graph_native_http=verified role=Link label=Continue document=ready"
                } else {
                    "startup_graph_native_link=verified role=Link label=Continue fragment=confirmed"
                }));
            }
            if native_memory {
                assert!(!stderr.contains("Error communicating with the memory profiler thread"));
                let lines: Vec<_> = stderr
                    .lines()
                    .filter_map(|line| line.strip_prefix("startup_graph_memory_report=verified "))
                    .collect();
                assert_eq!(lines.len(), 1, "expected one memory report verification");
                let child_pid: u32 = lines[0]
                    .split_whitespace()
                    .find_map(|field| field.strip_prefix("child_pid="))
                    .expect("missing child_pid in memory report")
                    .parse()
                    .unwrap();
                if sandboxed {
                    assert!(stderr.contains("startup_graph_memory_refusals=11 verified=true"));
                    assert!(stdout.contains(&format!(
                        "broker_pipe_owner={child_pid} client={child_pid} server_end=0 verified=true"
                    )));
                    assert!(
                        stderr.contains(&format!("startup_graph_memory=verified pid={child_pid} "))
                    );
                }
            }
            assert!(stderr.contains(if document {
                "document:ready"
            } else {
                "result:40"
            }));
            assert!(stderr.contains("startup_graph_execution=completed"));
        }
        if relay_document {
            assert!(stderr.contains("startup_graph_document_fetch=forwarded"));
            assert!(stderr.contains("startup_graph_document_request_refusals=15 verified=true"));
            assert!(stderr.contains("startup_graph_navigation_relay=joined"));
        }
        if worker_relay {
            assert_eq!(
                stderr
                    .matches("startup_graph_worker_claim=received")
                    .count(),
                2
            );
            assert_eq!(
                stderr
                    .matches("startup_graph_worker_fetch=forwarded")
                    .count(),
                2
            );
            assert_eq!(
                stderr
                    .matches("startup_graph_worker_request_refusals=7 verified=true")
                    .count(),
                2
            );
            assert!(stderr.contains("startup_graph_worker_tokens=verified"));
            assert!(stderr.contains("startup_graph_worker_blob_release=verified"));
            assert!(stderr.contains("startup_graph_worker_blob_release=received"));
            assert!(stderr.contains("startup_graph_worker_services=joined"));
            assert_eq!(
                stdout.matches("broker_runtime_ready bootstrap=").count(),
                if native_http { 6 } else { 5 }
            );
            assert_eq!(
                stdout
                    .matches("broker_cleanup accepted=3 claimed=3 closed=0 verified=1")
                    .count(),
                2
            );
        }
        if namespace {
            assert!(stderr.contains(&format!(
                "startup_graph_namespace={} sandboxed={sandboxed}",
                if sandboxed { "denied" } else { "replied" }
            )));
        }
        if let Some(fault) = fault {
            assert_eq!(stdout.matches("namespace_endpoint_owner=").count(), 2);
            assert!(stdout.contains("namespace_admission_refusals=5 verified=1"));
            let ids = |prefix: &str| {
                stderr
                    .lines()
                    .filter_map(|line| line.strip_prefix(prefix))
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            };
            let issued = ids("startup_graph_namespace_issued=");
            if execute {
                assert_eq!(issued.len(), 2);
                assert_ne!(issued[0], issued[1]);
                assert_eq!(ids("startup_graph_namespace_received="), issued);
            } else {
                assert!(stderr.contains(&format!(
                    "startup_graph_namespace_provider={fault} sandboxed={sandboxed} verified=true"
                )));
                let installed = ids("startup_graph_namespace_installed=");
                if fault == "ok" {
                    assert!(stderr.contains(&format!(
                        "startup_graph_resource_export={}",
                        if sandboxed { "denied" } else { "replied" }
                    )));
                    assert_eq!(installed.len(), 1);
                    assert_eq!(installed, issued);
                } else {
                    assert!(installed.is_empty());
                    assert!(issued.is_empty());
                    assert!(stderr.contains("namespace_provider_retired=true"));
                }
            }
        }
        if let Some((_, server)) = fixture {
            server.join().unwrap();
        }
        if fetch {
            assert!(stderr.contains(&format!(
                "startup_graph_fetch=verified sandboxed={sandboxed} status=200 bytes={}",
                FETCH_BODY.len()
            )));
        } else {
            assert!(stderr.contains(&format!(
                "startup_graph_child=ScriptEventLoop sandboxed={sandboxed} prefs_bytes=262144 verified=true"
            )));
        }
        assert!(stderr.contains(&format!(
            "startup_graph_parent=verified sandboxed={sandboxed} trusted_proxy=true"
        )));
        let token = u8::from(sandboxed);
        assert!(stdout.contains(&format!(
            "container_expected={token} container_observed={token} token_measured=1 child_exit=0"
        )));
        assert!(stdout.contains(&format!(
            "broker_exports_verified=1 rejected={}",
            if fetch || relay_document { 16 } else { 13 }
        )));
        if fetch || relay_document {
            assert!(stdout.contains("broker_exports_verified=1 rejected=13"));
            assert_eq!(
                stdout
                    .matches("broker_cleanup accepted=1 claimed=1 closed=0 verified=1")
                    .count(),
                if worker_relay {
                    if native_http { 6 } else { 4 }
                } else {
                    rounds + 1
                }
            );
            assert!(stdout.contains("receiver_bound=true"));
            assert!(stdout.contains("broker_cross_phase_replay_refused=1"));
            assert!(stdout.contains("broker_runtime_destination_refusals=6 verified=1"));
            assert!(stdout.contains("broker_runtime_cloned_sender=1 closed_sender_refused=1"));
            if fetch {
                assert_eq!(
                    stdout.matches("broker_runtime_ready bootstrap=").count(),
                    rounds
                );
                assert_eq!(
                    stdout
                        .matches("broker_cross_phase_replay_refused=1")
                        .count(),
                    rounds
                );
                assert_eq!(
                    stderr
                        .matches(&format!(
                            "startup_graph_fetch=verified sandboxed={sandboxed}"
                        ))
                        .count(),
                    rounds
                );
                assert!(stderr.contains("startup_graph_fetch_request_refusals=4 verified=true"));
                assert!(stderr.contains("startup_graph_fetch=sent_after_delivery"));
            }
            assert!(stdout.contains("broker_callback_server_end_refused=1"));
            assert!(stdout.contains("broker_callback_mapping_refused=1"));
            assert!(stdout.contains("server_end=0 verified=true"));
        }
        assert!(stdout.contains("broker_cleanup accepted=1 claimed=1 closed=0 verified=1"));
        assert!(stdout.contains(&format!(
            "broker_parent_access_after={}",
            if sandboxed { 5 } else { 0 }
        )));
        if sandboxed {
            assert!(stdout.contains("profile_cleanup=0x00000000"));
        }
        assert_eq!(
            stdout.matches("broker_navigation_budget_ms=15000").count(),
            if native_http { 2 } else { 0 }
        );
        if native_http {
            let documents = if sandboxed { 2 } else { 1 };
            for (marker, count) in [
                ("startup_graph_execution=completed", 2),
                ("startup_graph_document_fetch=forwarded", documents),
                (
                    "startup_graph_document_request_refusals=15 verified=true",
                    documents,
                ),
                ("startup_graph_navigation_relay=joined", documents),
                ("startup_graph_document_origin=exact", 1),
                (
                    "startup_graph_native_click=sent target=http://127.0.0.1:",
                    1,
                ),
            ] {
                assert_eq!(stderr.matches(marker).count(), count, "{marker}");
            }
            for marker in [
                format!(
                    "startup_graph_child=ScriptEventLoop sandboxed={sandboxed} prefs_bytes=262144 verified=true"
                ),
                format!("startup_graph_parent=verified sandboxed={sandboxed} trusted_proxy=true"),
            ] {
                assert_eq!(stderr.matches(&marker).count(), 2, "{marker}");
            }
            for (marker, count) in [
                ("broker_exports_verified=1 rejected=13", 2),
                (
                    "broker_exports_verified=1 rejected=16",
                    if sandboxed { 4 } else { 1 },
                ),
                (
                    "broker_exports_verified=3 rejected=16",
                    if sandboxed { 2 } else { 0 },
                ),
                (
                    "broker_cross_phase_replay_refused=1",
                    if sandboxed { 6 } else { 1 },
                ),
                (
                    "broker_runtime_destination_refusals=6 verified=1",
                    documents,
                ),
            ] {
                assert_eq!(stdout.matches(marker).count(), count, "{marker}");
            }
            assert_eq!(
                stdout.matches(&format!(
                    "container_expected={token} container_observed={token} token_measured=1 child_exit=0"
                )).count(),
                2
            );
            assert_eq!(
                stdout
                    .matches(&format!(
                        "broker_parent_access_after={}",
                        if sandboxed { 5 } else { 0 }
                    ))
                    .count(),
                if sandboxed { 8 } else { 3 }
            );
            if sandboxed {
                assert_eq!(stdout.matches("profile_cleanup=0x00000000").count(), 2);
            }
        }
        return true;
    }
    if !matches!(
        args.first().map(String::as_str),
        Some("--child" | "--sandbox-child")
    ) {
        return false;
    }
    assert!(matches!(args.len(), 7 | 9));
    let provider = args[5].strip_prefix("brokered-provider-");
    assert_eq!(args.len(), if provider.is_some() { 9 } else { 7 });
    let sandboxed = args[0] == "--sandbox-child";
    let parent = args[1].parse().unwrap();
    let marker = wide(&args[2]);
    let input = args[3].parse().unwrap();
    let output = args[4].parse().unwrap();
    assert!(matches!(
        args[5].as_str(),
        "brokered-startup"
            | "brokered-fetch"
            | "brokered-fetch-repeat"
            | "brokered-namespace"
            | "brokered-execute"
            | "brokered-document"
            | "brokered-provider-ok"
            | "brokered-provider-execute"
            | "brokered-provider-missing"
            | "brokered-provider-disconnect"
            | "brokered-provider-silent"
            | "brokered-provider-malformed"
    ));
    // SAFETY: the launcher supplied these retained control handles and marker path.
    unsafe {
        assert_eq!(
            check_child(parent, marker.as_ptr(), input, output),
            if sandboxed { 20 } else { 10 }
        );
    }
    if matches!(args[5].as_str(), "brokered-fetch" | "brokered-fetch-repeat") {
        check_fetch_callback(args, parent, input, output, sandboxed);
        return true;
    }
    let bootstrap = ipc_channel::ipc::IpcSender::connect(args[6].clone()).unwrap();
    // SAFETY: this short-lived child owns its two identity-checked broker control handles.
    unsafe {
        initialize_ipc_export(input, output, parent, false, false);
        assert!(check_ipc_export_refusals());
    }
    let (sender, receiver) = ipc_channel::ipc::channel::<Delivery>().unwrap();
    bootstrap.send(sender).unwrap();
    let (mut content, complete) = receiver
        .try_recv_timeout(std::time::Duration::from_secs(4))
        .unwrap();
    let Content::ScriptEventLoop(info) = &content else {
        panic!("Expected actual script startup graph")
    };
    assert!(content.opts().multiprocess);
    let preference = &content.prefs().dom_testbinding_preference_value_string_test;
    assert_eq!(preference.len(), 256 * 1024);
    assert!(preference.bytes().all(|value| value == b'x'));
    complete.send(()).unwrap();
    if provider.is_some() && provider != Some("execute") {
        servo::opts::initialize_options(content.opts());
    }
    let worker_connection =
        provider.and_then(|fault| check_namespace_provider(args, info, fault, sandboxed));
    if args[5] == "brokered-document" || (sandboxed && provider == Some("execute")) {
        // SAFETY: graph delivery is acknowledged before registering this exact resource endpoint.
        unsafe {
            assert!(advance_ipc_export(sandboxed));
            assert!(check_ipc_runtime_refusals());
            assert!(arm_ipc_destination());
        }
        info.initial_script_state
            .resource_threads
            .core_thread
            .send(net_traits::CoreResourceMsg::Cancel(Vec::new()))
            .unwrap();
        // SAFETY: the handleless registration captured and retained the resource sender identity.
        assert!(unsafe { check_ipc_destination() });
    }
    let worker_services = if sandboxed && provider == Some("execute") {
        let memory_relay = std::env::var("VOLTEIA_NATIVE_MEMORY").as_deref() == Ok("1");
        Some(windows_worker_resources::ChildServices::install(
            &mut content,
            worker_connection.unwrap(),
            memory_relay,
            move || {
                // SAFETY: only the serial resource relay advances and uses the next receipt.
                unsafe {
                    assert!(advance_ipc_export(sandboxed));
                    assert!(check_ipc_runtime_refusals());
                }
            },
        ))
    } else {
        None
    };
    let Content::ScriptEventLoop(info) = &content else {
        unreachable!()
    };
    if matches!(args[5].as_str(), "brokered-execute" | "brokered-document")
        || provider == Some("execute")
    {
        eprintln!("startup_graph_execution=starting sandboxed={sandboxed}");
        let (server, token) =
            ipc_channel::ipc::IpcOneShotServer::<ipc_channel::ipc::IpcSender<Content>>::new()
                .unwrap();
        let delivered = std::thread::spawn(move || {
            eprintln!("startup_graph_local_bootstrap=accepting");
            let (_, sender) = server.accept().unwrap();
            eprintln!("startup_graph_local_bootstrap=accepted");
            sender.send(content).unwrap();
            eprintln!("startup_graph_local_bootstrap=delivered");
        });
        servo::try_run_content_process(token, Default::default()).unwrap();
        delivered.join().unwrap();
        if let Some(services) = worker_services {
            services.finish();
        }
        eprintln!("startup_graph_execution=completed");
    } else {
        if args[5] == "brokered-namespace" {
            use servo_base::generic_channel::{self, SendError};
            use servo_base::id::{PipelineNamespaceRequest, ScriptNamespaceSource};

            servo::opts::initialize_options(content.opts());
            let ScriptNamespaceSource::Constellation(sender) =
                &info.initial_script_state.namespace_source
            else {
                panic!("Expected the engine namespace request channel");
            };
            let (reply, receiver) = generic_channel::channel().unwrap();
            let result = sender.send(PipelineNamespaceRequest(reply));
            if sandboxed {
                // The proxy broker covers bootstrap only, so runtime exports must fail closed.
                let error = result.expect_err("Unbrokered namespace export succeeded");
                // GenericSender retains this HRESULT only in the serialization error text.
                assert!(
                    matches!(&error, SendError::SerializationError(detail)
                        if detail.contains("os error -2147024891")),
                    "Unexpected namespace rejection {error:?}"
                );
                eprintln!("startup_graph_namespace_error={error:?}");
            } else {
                result.unwrap();
                receiver
                    .try_recv_timeout(std::time::Duration::from_secs(1))
                    .unwrap_or_else(|_| panic!("No namespace reply from the browser"));
            }
            eprintln!(
                "startup_graph_namespace={} sandboxed={sandboxed}",
                if sandboxed { "denied" } else { "replied" }
            );
        }
        servo_constellation::FromScriptLogger::report_startup_failure(
            &info.initial_script_state.script_to_constellation_sender,
            info.initial_script_state.id,
            super::PAYLOAD_INSPECTED.into(),
        );
        drop(content);
    }
    // SAFETY: finish checks the existing bounded broker exchange before closing its handles.
    assert!(unsafe { finish_ipc_export(sandboxed) });
    eprintln!(
        "startup_graph_child=ScriptEventLoop sandboxed={sandboxed} prefs_bytes=262144 verified=true"
    );
    true
}

fn fetch_fixture(document: bool, rounds: usize) -> (String, std::thread::JoinHandle<()>) {
    use std::io::{Read, Write};
    use std::time::{Duration, Instant};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}/callback-control", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(15);
        for _ in 0..rounds {
            let mut socket = loop {
                match listener.accept() {
                    Ok((socket, _)) => break socket,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(
                            Instant::now() < deadline,
                            "Local resource request timed out"
                        );
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("Local resource accept failed {error}"),
                }
            };
            // Windows inherits the listener's nonblocking mode on accept.
            socket.set_nonblocking(false).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            socket
                .set_write_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut header = Vec::new();
            while !header.ends_with(b"\r\n\r\n") {
                assert!(Instant::now() < deadline, "Local resource header timed out");
                assert!(header.len() < 8192);
                let mut byte = [0];
                socket.read_exact(&mut byte).unwrap();
                header.push(byte[0]);
            }
            assert!(header.starts_with(b"GET /callback-control HTTP/1.1\r\n"));
            let (content_type, body) = if document {
                (
                    "text/html",
                    super::DOCUMENT_PAGE
                        .strip_prefix("data:text/html,")
                        .unwrap()
                        .as_bytes(),
                )
            } else {
                ("text/plain", FETCH_BODY)
            };
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
                body.len()
            ).unwrap();
            socket.write_all(body).unwrap();
            if document {
                eprintln!("startup_graph_http_document=served bytes={}", body.len());
            }
        }
    });
    (url, server)
}

#[test]
fn fetch_fixture_reads_split_headers() {
    use std::io::{Read, Write};
    use std::time::Duration;

    let (url, server) = fetch_fixture(false, 2);
    let address = url
        .strip_prefix("http://")
        .unwrap()
        .split('/')
        .next()
        .unwrap();
    for _ in 0..2 {
        let mut client = std::net::TcpStream::connect(address).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        client
            .write_all(b"GET /callback-control HTTP/1.1\r\n")
            .unwrap();
        std::thread::sleep(Duration::from_millis(100));
        client.write_all(b"Host: localhost\r\n\r\n").unwrap();
        let mut reply = Vec::new();
        client.read_to_end(&mut reply).unwrap();
        assert!(reply.starts_with(b"HTTP/1.1 200 OK\r\n"));
        assert!(reply.ends_with(FETCH_BODY));
    }
    server.join().unwrap();
}

fn check_fetch_callback(
    args: &[String],
    parent: u32,
    input: usize,
    output: usize,
    sandboxed: bool,
) {
    use net_traits::FetchResponseMsg;
    use std::time::{Duration, Instant};

    let bootstrap = ipc_channel::ipc::IpcSender::connect(args[6].clone()).unwrap();
    // SAFETY: these control handles were measured by check_child and belong to this child.
    unsafe {
        initialize_ipc_export(input, output, parent, false, false);
        assert!(check_ipc_export_refusals());
    }
    let (sender, receiver) = ipc_channel::ipc::channel::<Delivery>().unwrap();
    bootstrap.send(sender).unwrap();
    let (content, complete) = receiver.try_recv_timeout(Duration::from_secs(3)).unwrap();
    let Content::ScriptEventLoop(info) = &content else {
        panic!("Expected actual script startup graph")
    };
    assert!(content.opts().multiprocess);
    let preference = &content.prefs().dom_testbinding_preference_value_string_test;
    assert_eq!(preference.len(), 256 * 1024);
    assert!(preference.bytes().all(|value| value == b'x'));
    servo::opts::initialize_options(content.opts());
    complete.send(()).unwrap();
    // SAFETY: runtime admission waits for both graph delivery and the actual relay receive.
    let ready = unsafe { advance_ipc_export(sandboxed) };
    if std::env::var("VOLTEIA_FETCH_FAULT").as_deref() == Ok("late") {
        assert!(!ready);
        return;
    }
    assert!(ready);
    let rounds = if args[5] == "brokered-fetch-repeat" {
        2
    } else {
        1
    };
    let deadline = Instant::now() + Duration::from_secs(3);
    for round in 0..rounds {
        // SAFETY: each fresh runtime receipt has completed on the measured child control handles.
        assert!(unsafe { check_ipc_runtime_refusals() });
        let id = net_traits::request::RequestId::default();
        let (sender, messages) = std::sync::mpsc::channel();
        let callback = servo_base::generic_channel::GenericCallback::new(move |message| {
            let _ = sender.send(message);
        })
        .unwrap();
        // SAFETY: only the immediately following resource send may register its destination.
        if round == 0 {
            assert!(unsafe { arm_ipc_destination() });
        }
        let sent = info.initial_script_state.resource_threads.core_thread.send(
            net_traits::CoreResourceMsg::Fetch(
                fixed_fetch_request(id),
                net_traits::FetchChannels::ResponseMsg(callback),
            ),
        );
        let fault = std::env::var("VOLTEIA_FETCH_FAULT").unwrap_or_default();
        if matches!(fault.as_str(), "disconnect" | "timeout") {
            assert!(sent.is_err());
            return;
        }
        sent.unwrap();
        // SAFETY: validates the captured destination without changing admission.
        assert!(unsafe { check_ipc_destination() });
        eprintln!("startup_graph_fetch=sent_after_delivery");
        if fault == "claimed" {
            // SAFETY: completion waits until the proxy has claimed the actual typed callback.
            assert!(unsafe { finish_ipc_export(sandboxed) });
            return;
        }
        let mut response = false;
        let mut body = Vec::new();
        let mut eof = false;
        for _ in 0..16 {
            let message: FetchResponseMsg = messages
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap()
                .unwrap();
            assert_eq!(message.request_id(), id);
            match message {
                FetchResponseMsg::ProcessResponse(_, result) => {
                    assert!(!response);
                    let metadata = result.unwrap();
                    assert_eq!(metadata.metadata().status.raw_code(), 200);
                    assert_eq!(
                        metadata.metadata().final_url.as_str(),
                        std::env::var("VOLTEIA_FETCH_URL").unwrap()
                    );
                    assert!(!metadata.metadata().redirected);
                    response = true;
                }
                FetchResponseMsg::ProcessResponseChunk(_, chunk) => {
                    assert!(response);
                    assert!(body.len() + chunk.len() <= FETCH_BODY.len());
                    body.extend_from_slice(&chunk);
                }
                FetchResponseMsg::ProcessResponseEOF(_, result, _) => {
                    result.unwrap();
                    assert!(response);
                    assert_eq!(body, FETCH_BODY);
                    eof = true;
                    break;
                }
                FetchResponseMsg::ProcessContentLength(_, length) => {
                    assert_eq!(length, FETCH_BODY.len())
                }
                FetchResponseMsg::ProcessCspViolations(_, violations) => {
                    assert!(violations.is_empty())
                }
                message => panic!("Unexpected bodyless fetch callback {message:?}"),
            }
        }
        assert!(eof);
        eprintln!(
            "startup_graph_fetch=verified sandboxed={sandboxed} status=200 bytes={} request={id:?}",
            FETCH_BODY.len()
        );
        if round + 1 < rounds {
            // SAFETY: the callback completed before retiring this receipt and waiting for the next one.
            assert!(unsafe { advance_ipc_export(sandboxed) });
        }
    }
    servo_constellation::FromScriptLogger::report_startup_failure(
        &info.initial_script_state.script_to_constellation_sender,
        info.initial_script_state.id,
        super::PAYLOAD_INSPECTED.into(),
    );
    // SAFETY: the final callback export is consumed before the broker closes its control pipes.
    assert!(unsafe { finish_ipc_export(sandboxed) });
}

fn fixed_fetch_request(id: net_traits::request::RequestId) -> net_traits::request::RequestBuilder {
    use net_traits::request::{CacheMode, CredentialsMode, RedirectMode, Referrer, RequestBuilder};
    let url = servo::ServoUrl::parse(&std::env::var("VOLTEIA_FETCH_URL").unwrap()).unwrap();
    let url = net_traits::blob_url_store::UrlWithBlobClaim::new(url, None);
    let mut request =
        RequestBuilder::new(None, url.clone(), Referrer::NoReferrer).origin(url.origin());
    request.id = id;
    request.cache_mode = CacheMode::NoStore;
    request.credentials_mode = CredentialsMode::Omit;
    request.redirect_mode = RedirectMode::Error;
    request
}

fn valid_fetch_request(message: &net_traits::CoreResourceMsg) -> bool {
    let net_traits::CoreResourceMsg::Fetch(request, net_traits::FetchChannels::ResponseMsg(_)) =
        message
    else {
        return false;
    };
    let expected = serde_json::to_value(fixed_fetch_request(request.id)).unwrap();
    serde_json::to_value(request).is_ok_and(|received| received == expected)
}

fn check_fetch_requests() {
    use net_traits::{CoreResourceMsg, FetchChannels};
    let request = fixed_fetch_request(Default::default());
    let callback = || {
        servo_base::generic_channel::GenericCallback::<net_traits::FetchResponseMsg>::new(|_| {})
            .unwrap()
    };
    assert!(valid_fetch_request(&CoreResourceMsg::Fetch(
        request.clone(),
        FetchChannels::ResponseMsg(callback())
    )));
    let mut altered = request.clone();
    altered.credentials_mode = net_traits::request::CredentialsMode::Include;
    assert!(!valid_fetch_request(&CoreResourceMsg::Fetch(
        altered,
        FetchChannels::ResponseMsg(callback())
    )));
    let mut altered = request.clone();
    altered.redirect_mode = net_traits::request::RedirectMode::Follow;
    assert!(!valid_fetch_request(&CoreResourceMsg::Fetch(
        altered,
        FetchChannels::ResponseMsg(callback())
    )));
    assert!(!valid_fetch_request(&CoreResourceMsg::Fetch(
        request,
        FetchChannels::Prefetch
    )));
    assert!(!valid_fetch_request(&CoreResourceMsg::Cancel(Vec::new())));
    eprintln!("startup_graph_fetch_request_refusals=4 verified=true");
}

fn document_fetch_request(
    info: &script_traits::NewPipelineInfo,
) -> net_traits::request::RequestBuilder {
    use net_traits::blob_url_store::UrlWithBlobClaim;
    use net_traits::request::{
        CredentialsMode, InsecureRequestsPolicy, Origin, RedirectMode, RequestBuilder,
        RequestClient, RequestMode,
    };
    use servo_constellation_traits::LoadOrigin;
    use servo_url::ImmutableOrigin;

    let load = &info.load_data;
    assert!(load.data.is_none());
    // shortcut: the fixed document has no navigation upgrade entries, canonicalize sets before expanding it.
    assert!(load.inherited_upgrade_insecure_navigations_set.is_empty());
    let client = RequestClient {
        preloaded_resources: Default::default(),
        policy_container: load.policy_container.clone().unwrap_or_default(),
        origin: Origin::Origin(match &load.load_origin {
            LoadOrigin::Script(origin) => origin.immutable().clone(),
            _ => ImmutableOrigin::new_opaque(),
        }),
        is_nested_browsing_context: info.parent_info.is_some(),
        insecure_requests_policy: load
            .inherited_insecure_requests_policy
            .unwrap_or(InsecureRequestsPolicy::DoNotUpgrade),
        upgrade_insecure_navigations_set: load.inherited_upgrade_insecure_navigations_set.clone(),
        has_trustworthy_ancestor_origin: load.has_trustworthy_ancestor_origin,
        network_partition_key: None,
    };
    let url = UrlWithBlobClaim::from_url_without_having_claimed_blob(load.url.clone());
    let mut request = RequestBuilder::new(
        Some(info.webview_state.id),
        url.clone(),
        load.referrer.clone(),
    )
    .method(load.method.clone())
    .destination(load.destination)
    .mode(RequestMode::Navigate)
    .credentials_mode(CredentialsMode::Include)
    .use_url_credentials(true)
    .pipeline_id(Some(info.new_pipeline_id))
    .referrer_policy(load.referrer_policy)
    .policy_container(load.policy_container.clone().unwrap_or_default())
    .headers(load.headers.clone())
    .redirect_mode(RedirectMode::Manual)
    .crash(load.crash.clone())
    .client(client)
    .user_activation(load.has_transient_activation)
    .url_list(vec![url]);
    request.reload_navigation = load.reload_navigation;
    request.history_navigation = load.history_navigation;
    if !request.headers.contains_key("accept") {
        request
            .headers
            .insert("accept", net_traits::DOCUMENT_ACCEPT_HEADER_VALUE);
    }
    net_traits::set_default_accept_language(&mut request.headers);
    request
}

fn valid_document_request(
    message: &net_traits::CoreResourceMsg,
    expected: &net_traits::request::RequestBuilder,
    opaque: bool,
) -> bool {
    let net_traits::CoreResourceMsg::Fetch(request, net_traits::FetchChannels::ResponseMsg(_)) =
        message
    else {
        return false;
    };
    // Body and Blob token serialization can perform IPC before the comparison.
    if request.body.is_some()
        || request.url.token().is_some()
        || request.url_list.iter().any(|url| url.token().is_some())
        || request
            .client
            .as_ref()
            .is_none_or(|client| !client.preloaded_resources.is_empty())
    {
        return false;
    }
    let mut expected = expected.clone();
    expected.id = request.id;
    let mut expected = serde_json::to_value(expected).unwrap();
    let Ok(received) = serde_json::to_value(request) else {
        return false;
    };
    if opaque {
        // Only the fresh opaque identity varies. Its security flags must still match.
        let path = "/client/origin/Origin/Opaque/id";
        let (Some(expected_id), Some(received_id)) =
            (expected.pointer_mut(path), received.pointer(path))
        else {
            return false;
        };
        *expected_id = received_id.clone();
    }
    received == expected
}

fn check_document_requests(expected: &net_traits::request::RequestBuilder, opaque: bool) {
    use net_traits::blob_url_store::{BlobResolver, UrlWithBlobClaim};
    use net_traits::filemanager_thread::{FileManagerThreadMsg, GetTokenForFileReply};
    use net_traits::request::{BodySource, Origin, PreloadId, PreloadKey, RequestBody};
    use net_traits::{CoreResourceMsg, FetchChannels, ResourceThreads};
    use servo_base::generic_channel::{self, GenericCallback};

    let callback = || GenericCallback::<net_traits::FetchResponseMsg>::new(|_| {}).unwrap();
    let valid = |request| {
        valid_document_request(
            &CoreResourceMsg::Fetch(request, FetchChannels::ResponseMsg(callback())),
            expected,
            opaque,
        )
    };
    assert_eq!(expected.headers["accept-language"], "en-US");
    assert!(valid(expected.clone()));
    let value = serde_json::to_value(expected).unwrap();
    for (path, replacement) in [
        ("/credentials_mode", serde_json::json!("Omit")),
        ("/redirect_mode", serde_json::json!("Follow")),
        ("/pipeline_id", serde_json::Value::Null),
        ("/mode", serde_json::json!("NoCors")),
        (
            "/origin",
            serde_json::to_value(Origin::Origin(expected.url.origin())).unwrap(),
        ),
        ("/client", serde_json::Value::Null),
        (
            "/client/origin/Origin/Opaque/is_for_data_worker_from_secure_context",
            serde_json::json!(true),
        ),
        (
            "/client/origin/Origin/Opaque/is_file_origin",
            serde_json::json!(true),
        ),
    ] {
        let mut altered = value.clone();
        *altered.pointer_mut(path).unwrap() = replacement;
        assert!(
            !valid(serde_json::from_value(altered).unwrap()),
            "Accepted altered {path}"
        );
    }
    let mut altered = expected.clone();
    altered.client.as_mut().unwrap().origin =
        Origin::Origin(servo_url::ImmutableOrigin::new_opaque());
    assert_eq!(valid(altered.clone()), opaque);
    assert!(!valid_document_request(
        &CoreResourceMsg::Fetch(altered, FetchChannels::ResponseMsg(callback())),
        expected,
        false
    ));
    let mut altered = expected.clone();
    let (body, _body_requests) = ipc_channel::ipc::channel().unwrap();
    altered.body = Some(RequestBody::new(body, BodySource::Null, None));
    assert!(!valid(altered));
    let mut altered = expected.clone();
    altered
        .client
        .as_mut()
        .unwrap()
        .preloaded_resources
        .insert(PreloadKey::new(expected), PreloadId::default());
    assert!(!valid(altered));
    let (sender, requests) = generic_channel::channel().unwrap();
    let resources = ResourceThreads::new(sender.clone());
    let manager = std::thread::spawn(move || {
        let CoreResourceMsg::ToFileManager(FileManagerThreadMsg::GetTokenForFile(_, reply)) =
            requests.recv().unwrap()
        else {
            panic!("Expected a fixture Blob token request");
        };
        reply
            .send(GetTokenForFileReply {
                token: Some(PreloadId::default().0),
                revoke_sender: sender.clone(),
                refresh_sender: sender,
            })
            .unwrap();
    });
    let url = servo::ServoUrl::parse(&format!(
        "blob:https://example.invalid/{}",
        PreloadId::default().0
    ))
    .unwrap();
    let resolver = BlobResolver {
        origin: url.origin(),
        resource_threads: &resources,
    };
    let token = resolver.acquire_blob_token_for(&url).unwrap();
    manager.join().unwrap();
    for in_list in [false, true] {
        let mut altered = expected.clone();
        let url = UrlWithBlobClaim::new(url.clone(), Some(token.clone()));
        if in_list {
            altered.url_list.push(url);
        } else {
            altered.url = url;
        }
        assert!(!valid(altered));
    }
    assert!(!valid_document_request(
        &CoreResourceMsg::Fetch(expected.clone(), FetchChannels::Prefetch),
        expected,
        opaque
    ));
    assert!(!valid_document_request(
        &CoreResourceMsg::Cancel(Vec::new()),
        expected,
        opaque
    ));
    eprintln!("startup_graph_document_request_refusals=15 verified=true");
    if !opaque {
        eprintln!("startup_graph_document_origin=exact");
    }
}

type NamespacePipes = (std::io::PipeReader, std::io::PipeWriter);

fn launch_graph(name: &str, mode: &str, sandboxed: bool, pipes: Option<NamespacePipes>) -> i32 {
    use std::os::windows::io::AsRawHandle;
    let marker = wide(&std::env::var("VOLTEIA_GRAPH_MARKER").unwrap());
    let name = wide(name);
    let mode = wide(mode);
    // SAFETY: buffers and any namespace pipe ends stay live through the bounded child launch.
    unsafe {
        if let Some((input, output)) = pipes {
            launch_inherited_namespace(
                marker.as_ptr(),
                name.as_ptr(),
                mode.as_ptr(),
                sandboxed,
                input.as_raw_handle() as usize,
                output.as_raw_handle() as usize,
            )
        } else {
            launch_inherited_ipc(marker.as_ptr(), name.as_ptr(), mode.as_ptr(), sandboxed)
        }
    }
}

fn forward_fetch_callback(
    mut content: Content,
    sandboxed: bool,
    document: bool,
    rounds: usize,
    pipes: Option<NamespacePipes>,
    services: windows_worker_resources::Services,
    fonts: Option<std::sync::Arc<windows_worker_resources::FontService>>,
) {
    use ipc_channel::ipc::IpcOneShotServer;
    use std::time::{Duration, Instant};

    let workers = pipes.is_some();
    if document {
        servo::prefs::set(content.prefs().clone());
    } else {
        check_fetch_requests();
    }
    let Content::ScriptEventLoop(info) = &mut content else {
        panic!("Expected script graph")
    };
    let fault = std::env::var("VOLTEIA_FETCH_FAULT").unwrap_or_default();
    assert!(!document || fault.is_empty());
    let failure = (!fault.is_empty()).then(|| {
        (
            info.initial_script_state
                .script_to_constellation_sender
                .clone(),
            info.initial_script_state.id,
        )
    });
    let (relay, messages) = servo_base::generic_channel::channel().unwrap();
    // Keep the partial read pending after child exit so cleanup must cancel it.
    let retained_sender = (fault == "partial-timeout").then(|| relay.clone());
    let resource = std::mem::replace(
        &mut info.initial_script_state.resource_threads.core_thread,
        relay,
    );
    let (trusted, navigation) = if document {
        use script_traits::ScriptThreadMessage;
        use servo_base::generic_channel::{self, TryReceiveError};
        use std::sync::atomic::{AtomicBool, Ordering};

        let (sender, receiver) = generic_channel::channel().unwrap();
        let browser = std::mem::replace(
            &mut info.initial_script_state.constellation_to_script_receiver,
            receiver,
        );
        let (expected, trusted) = std::sync::mpsc::channel();
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let navigation = std::thread::spawn(move || {
            let mut captured = false;
            while !stopped.load(Ordering::Acquire) {
                match browser.try_recv_timeout(Duration::from_millis(20)) {
                    Ok(message) => {
                        if !captured && let ScriptThreadMessage::SpawnPipeline(info) = &message {
                            if let Some(fonts) = &fonts {
                                assert!(info.parent_info.is_none());
                                *fonts.painter.lock().unwrap() = Some(info.webview_state.id.into());
                            }
                            let opaque = !matches!(
                                info.load_data.load_origin,
                                servo_constellation_traits::LoadOrigin::Script(_)
                            );
                            expected
                                .send((document_fetch_request(info), opaque))
                                .unwrap();
                            captured = true;
                        }
                        if sender.send(message).is_err() {
                            break;
                        }
                    }
                    Err(TryReceiveError::Empty) => (),
                    Err(TryReceiveError::ReceiveError(_)) => break,
                }
            }
        });
        (Some(trusted), Some((stop, navigation)))
    } else {
        (None, None)
    };
    let (server, name) = IpcOneShotServer::<ipc_channel::ipc::IpcSender<Delivery>>::new().unwrap();
    // SAFETY: only one bootstrap sender is admitted before the graph is delivered.
    let receipt = unsafe { begin_ipc_receipt(1) };
    assert_ne!(receipt, 0);
    let hold_callback = fault == "claimed";
    let late_callback = fault == "late";
    let partial_frame = matches!(fault.as_str(), "partial" | "partial-timeout");
    let stopped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop = stopped.clone();
    let transfer = std::thread::spawn(move || {
        // SAFETY: the one-shot accept binds its actual receiver to this thread.
        unsafe { expect_ipc_receipt(receipt) };
        let accepted = server.accept();
        // SAFETY: the bootstrap claim completed before graph and ACK transport.
        unsafe { expect_ipc_receipt(0) };
        let Ok((_, sender)) = accepted else {
            return (false, None);
        };
        let (complete, received) = ipc_channel::ipc::channel().unwrap();
        sender.send((content, complete)).unwrap();
        received.try_recv_timeout(Duration::from_secs(3)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut previous = receipt;
        let mut worker_document = None;
        let mut admitted_requests = std::collections::HashSet::new();
        for round in 0..rounds {
            let wait_ms = if late_callback {
                0
            } else {
                deadline
                    .saturating_duration_since(Instant::now())
                    .as_millis()
                    .try_into()
                    .unwrap()
            };
            // SAFETY: only the immediately preceding claimed receipt may wait for the next generation.
            assert_eq!(unsafe { await_ipc_runtime_receipt(0, 0) }, 0);
            let runtime = unsafe { await_ipc_runtime_receipt(previous, wait_ms) };
            if runtime == 0 {
                return (false, None);
            }
            assert!(runtime > previous);
            // SAFETY: a retired receipt cannot request the same handoff twice.
            assert_eq!(unsafe { await_ipc_runtime_receipt(previous, 0) }, 0);
            // SAFETY: the next ordinary receive must bind before runtime readiness is signalled.
            unsafe {
                expect_ipc_receipt(runtime);
                assert!(arm_ipc_runtime_receiver());
            }
            let mut message =
                messages.try_recv_timeout(deadline.saturating_duration_since(Instant::now()));
            if document {
                assert!(
                    matches!(&message, Ok(net_traits::CoreResourceMsg::Cancel(ids)) if ids.is_empty())
                );
                message =
                    messages.try_recv_timeout(deadline.saturating_duration_since(Instant::now()));
            }
            if partial_frame {
                // SAFETY: the completion hook has observed this receipt's aborted kernel read.
                assert!(unsafe { observe_ipc_receive_return(runtime, message.is_err()) });
            }
            // SAFETY: no subsequent receive may consume this receipt.
            unsafe { expect_ipc_receipt(0) };
            let Ok(message) = message else {
                return (false, None);
            };
            if let Some(trusted) = &trusted {
                let (expected, opaque) = trusted
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    .unwrap();
                check_document_requests(&expected, opaque);
                assert!(
                    valid_document_request(&message, &expected, opaque),
                    "Altered document fetch request"
                );
                let net_traits::CoreResourceMsg::Fetch(ref request, _) = message else {
                    unreachable!();
                };
                assert!(admitted_requests.insert(request.id));
                worker_document = Some(expected);
            } else {
                assert!(
                    valid_fetch_request(&message),
                    "Altered runtime fetch request"
                );
            }
            if hold_callback {
                return (false, Some(message));
            }
            resource.send(message).unwrap();
            if document {
                eprintln!("startup_graph_document_fetch=forwarded");
            }
            if round != 0 {
                // SAFETY: the original startup receipt is stale after the second runtime handoff.
                assert_eq!(unsafe { await_ipc_runtime_receipt(receipt, 0) }, 0);
            }
            previous = runtime;
        }
        if workers {
            use net_traits::CoreResourceMsg;
            use net_traits::filemanager_thread::FileManagerThreadMsg;
            for round in 0..4 {
                // SAFETY: each resource message gets a fresh receipt bound to this receiver.
                let runtime = unsafe { await_ipc_runtime_receipt(previous, 3000) };
                assert!(runtime > previous);
                unsafe {
                    expect_ipc_receipt(runtime);
                    assert!(arm_ipc_runtime_receiver());
                }
                loop {
                    // SAFETY: only this receive may consume the child receipt's exported handles.
                    unsafe { expect_ipc_receipt(runtime) };
                    let message = messages
                        .try_recv_timeout(Duration::from_secs(3))
                        .unwrap_or_else(|_| panic!("No parent worker resource message within 3 s"));
                    // SAFETY: real file-manager replies use ordinary IPC outside the child receipt.
                    unsafe { expect_ipc_receipt(0) };
                    match message {
                        CoreResourceMsg::ToFileManager(FileManagerThreadMsg::PromoteMemory(
                            id,
                            blob,
                            valid,
                            origin,
                        )) => {
                            assert!(
                                round == 0
                                    && valid
                                    && matches!(origin, servo_url::ImmutableOrigin::Opaque(_))
                            );
                            assert!(services.lock().unwrap().is_none());
                            assert_eq!(blob.filename, None);
                            assert_eq!(blob.type_string, "text/javascript");
                            assert_eq!(
                                blob.bytes.as_ref(),
                                b"onmessage = e => postMessage(e.data * 2)"
                            );
                            assert_eq!(blob.size, 40);
                            *services.lock().unwrap() = Some(
                                windows_worker_resources::BlobService::new(id, origin.clone()),
                            );
                            resource
                                .send(CoreResourceMsg::ToFileManager(
                                    FileManagerThreadMsg::PromoteMemory(id, blob, valid, origin),
                                ))
                                .unwrap();
                            eprintln!("startup_graph_worker_blob=forwarded bytes=40");
                        }
                        CoreResourceMsg::Cancel(ids) => {
                            assert!(
                                ids.iter().all(|id| admitted_requests.contains(id)),
                                "Unadmitted worker cancellation"
                            );
                            resource.send(CoreResourceMsg::Cancel(ids)).unwrap();
                        }
                        CoreResourceMsg::ToFileManager(FileManagerThreadMsg::GetTokenForFile(
                            id,
                            reply,
                        )) => {
                            assert!(round == 0 || round == 2);
                            assert_eq!(services.lock().unwrap().as_ref().unwrap().id, id);
                            let (sender, receiver) =
                                servo_base::generic_channel::channel().unwrap();
                            resource
                                .send(CoreResourceMsg::ToFileManager(
                                    FileManagerThreadMsg::GetTokenForFile(id, sender),
                                ))
                                .unwrap();
                            let token = receiver
                                .try_recv_timeout(Duration::from_secs(1))
                                .unwrap_or_else(|_| {
                                    panic!("No parent worker Blob claim reply within 1 s")
                                });
                            services.lock().unwrap().as_mut().unwrap().claimed(&token);
                            reply.send(token).unwrap();
                            eprintln!("startup_graph_worker_claim=forwarded");
                            break;
                        }
                        CoreResourceMsg::Fetch(
                            ref request,
                            net_traits::FetchChannels::ResponseMsg(_),
                        ) => {
                            assert!(round == 1 || round == 3);
                            services
                                .lock()
                                .unwrap()
                                .as_ref()
                                .unwrap()
                                .check_fetch(request, worker_document.as_ref().unwrap());
                            assert!(
                                admitted_requests.insert(request.id),
                                "Replayed worker request"
                            );
                            resource.send(message).unwrap();
                            eprintln!("startup_graph_worker_fetch=forwarded");
                            break;
                        }
                        other => panic!("Unexpected worker resource message: {other:?}"),
                    }
                }
                // SAFETY: the current callback and token endpoints have been claimed by typed Rust.
                unsafe {
                    expect_ipc_receipt(0);
                }
                previous = runtime;
            }
            while !stop.load(std::sync::atomic::Ordering::Acquire) {
                match messages.try_recv_timeout(Duration::from_millis(10)) {
                    Ok(net_traits::CoreResourceMsg::Cancel(ids)) => {
                        assert!(
                            ids.iter().all(|id| admitted_requests.contains(id)),
                            "Unadmitted final worker cancellation"
                        );
                        resource
                            .send(net_traits::CoreResourceMsg::Cancel(ids))
                            .unwrap();
                    }
                    Err(servo_base::generic_channel::TryReceiveError::Empty) => (),
                    Err(servo_base::generic_channel::TryReceiveError::ReceiveError(_)) => break,
                    Ok(other) => panic!("Unexpected final worker message: {other:?}"),
                }
            }
        }
        (true, None)
    });
    let name = if fault == "launch" {
        format!("{name}-missing")
    } else {
        name
    };
    let mode = if workers {
        "brokered-provider-execute"
    } else if document {
        "brokered-document"
    } else if rounds == 2 {
        "brokered-fetch-repeat"
    } else {
        "brokered-fetch"
    };
    let code = launch_graph(&name, mode, sandboxed, pipes);
    stopped.store(true, std::sync::atomic::Ordering::Release);
    eprintln!("startup_graph_fetch_native_return={code}");
    if fault == "partial" {
        // SAFETY: verification records completion and receive return before terminating the child.
        assert!(unsafe { check_ipc_partial_cancel(receipt) });
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    while !transfer.is_finished() {
        // SAFETY: the child is reaped, and the retained alias outlives receive completion.
        assert!(unsafe { cancel_ipc_receipt(receipt) });
        assert!(Instant::now() < deadline, "Fetch transfer did not stop");
        std::thread::sleep(Duration::from_millis(1));
    }
    let (transferred, callback) = transfer.join().unwrap();
    if let Some((stop, navigation)) = navigation {
        stop.store(true, std::sync::atomic::Ordering::Release);
        navigation.join().unwrap();
        eprintln!("startup_graph_navigation_relay=joined");
    }
    drop(retained_sender);
    if fault == "partial-timeout" {
        // SAFETY: the receiving thread has returned after cleanup-loop cancellation.
        assert!(unsafe { check_ipc_partial_cancel(receipt) });
        eprintln!("startup_graph_fetch_partial_after_join=true");
    }
    // SAFETY: both publishers have stopped, including late runtime receipt publication.
    let active = unsafe { launch_ipc_receipt(receipt) };
    assert_ne!(active, 0);
    // SAFETY: the launcher reaped the child and the only receiving thread has stopped.
    let closed = unsafe { end_ipc_receipt(active) };
    assert_eq!(
        closed,
        u32::from(matches!(
            fault.as_str(),
            "disconnect" | "timeout" | "partial" | "partial-timeout"
        ))
    );
    if let Some(net_traits::CoreResourceMsg::Fetch(
        _,
        net_traits::FetchChannels::ResponseMsg(callback),
    )) = callback
    {
        // SAFETY: receipt cleanup has left the claimed handle under typed Rust ownership.
        assert!(unsafe { check_ipc_callback_drop(false) });
        drop(callback);
        // SAFETY: the typed callback was the final owner of the recorded handle.
        assert!(unsafe { check_ipc_callback_drop(true) });
    }
    if let Some((sender, id)) = failure {
        assert_eq!(
            code,
            match fault.as_str() {
                "launch" => 7,
                "claimed" => 0,
                _ => 254,
            }
        );
        assert!(!transferred);
        servo_constellation::FromScriptLogger::report_startup_failure(
            &sender,
            id,
            super::PAYLOAD_INSPECTED.into(),
        );
        eprintln!(
            "startup_graph_fetch_fault={fault} sandboxed={sandboxed} transfer_stopped=true cleanup=true"
        );
        return;
    }
    assert_eq!(code, 0);
    assert!(transferred);
    eprintln!("startup_graph_parent=verified sandboxed={sandboxed} trusted_proxy=true");
}

fn check_namespace_provider(
    args: &[String],
    info: &servo_constellation::NewScriptEventLoopProcessInfo,
    fault: &str,
    sandboxed: bool,
) -> Option<std::sync::Arc<windows_worker_resources::Connection>> {
    use servo_base::id::{
        PIPELINE_NAMESPACE, PipelineId, PipelineNamespace, ScriptNamespaceSource,
    };
    use std::fs::File;
    use std::os::windows::io::FromRawHandle;

    assert!(matches!(
        info.initial_script_state.namespace_source,
        ScriptNamespaceSource::Broker
    ));
    // SAFETY: refusal checks retain both launch-supplied pipe ends for their later adoption.
    assert!(unsafe {
        check_namespace_pipe_refusals(
            args[7].parse().unwrap(),
            args[8].parse().unwrap(),
            args[1].parse().unwrap(),
        )
    });
    let adopt = |value: &str, writing| {
        // SAFETY: only the launcher's two inherited, parent-owned pipe ends are adopted.
        let handle = unsafe {
            take_namespace_pipe(value.parse().unwrap(), args[1].parse().unwrap(), writing)
        };
        assert_ne!(handle, 0);
        // SAFETY: successful adoption transfers one non-inheritable handle with the requested access.
        unsafe { File::from_raw_handle(handle as _) }
    };
    let input = adopt(&args[7], false);
    let output = adopt(&args[8], true);
    let missing = fault == "missing";
    if missing {
        drop((input, output));
        assert_eq!(
            info.initial_script_state
                .namespace_source
                .configure()
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::NotConnected
        );
    } else if fault == "execute" && sandboxed {
        let connection =
            std::sync::Arc::new(windows_worker_resources::Connection::new(output, input));
        let namespaces = connection.clone();
        PipelineNamespace::set_installer_broker(move || {
            let id = namespaces.namespace()?;
            eprintln!("startup_graph_namespace_received={}", id.0);
            Ok(id)
        })
        .unwrap();
        return Some(connection);
    } else {
        let mut request = super::provider(output, input);
        PipelineNamespace::set_installer_broker(move || {
            let id = request()?;
            eprintln!("startup_graph_namespace_received={}", id.0);
            Ok(id)
        })
        .unwrap();
        info.initial_script_state
            .namespace_source
            .configure()
            .unwrap();
    }
    if fault == "execute" {
        return None;
    }
    if fault == "ok" {
        let (reply, receiver) = servo_base::generic_channel::channel().unwrap();
        let result = info
            .initial_script_state
            .resource_threads
            .core_thread
            .send(net_traits::CoreResourceMsg::ListCookies(reply));
        if sandboxed {
            let error = result.expect_err("Unbrokered resource callback export succeeded");
            assert!(
                matches!(&error, servo_base::generic_channel::SendError::SerializationError(detail)
                if detail.contains("os error -2147024891")),
                "Unexpected resource export rejection {error:?}"
            );
            eprintln!("startup_graph_resource_export=denied error={error:?}");
        } else {
            result.unwrap();
            assert!(
                receiver
                    .try_recv_timeout(std::time::Duration::from_secs(1))
                    .is_ok()
            );
            eprintln!("startup_graph_resource_export=replied");
        }
    }
    let fault = fault.to_owned();
    std::thread::spawn(move || {
        let start = std::time::Instant::now();
        assert!(PIPELINE_NAMESPACE.with(|slot| slot.get().is_none()));
        let result = PipelineNamespace::try_auto_install();
        if fault == "ok" {
            result.unwrap();
            eprintln!(
                "startup_graph_namespace_installed={}",
                PipelineId::new().namespace_id.0
            );
        } else {
            let expected = match fault.as_str() {
                "missing" => std::io::ErrorKind::NotConnected,
                "disconnect" => std::io::ErrorKind::BrokenPipe,
                "silent" => std::io::ErrorKind::TimedOut,
                "malformed" => std::io::ErrorKind::InvalidData,
                _ => unreachable!(),
            };
            assert_eq!(result.unwrap_err().kind(), expected);
            assert!(PIPELINE_NAMESPACE.with(|slot| slot.get().is_none()));
            assert_eq!(
                PipelineNamespace::try_auto_install().unwrap_err().kind(),
                std::io::ErrorKind::NotConnected
            );
            assert!(start.elapsed() < std::time::Duration::from_secs(2));
            eprintln!("namespace_provider_retired=true reason={expected:?}");
        }
        eprintln!("startup_graph_namespace_provider={fault} sandboxed={sandboxed} verified=true");
    })
    .join()
    .unwrap();
    None
}

pub fn forward(token: String, mode: &str) {
    use ipc_channel::ipc::{self, IpcOneShotServer, IpcSender};
    use std::time::Duration;
    let sandboxed = mode.contains("-sandbox");
    let (sender, receiver) = ipc::channel::<Content>().unwrap();
    IpcSender::connect(token).unwrap().send(sender).unwrap();
    let mut content = receiver.try_recv_timeout(Duration::from_secs(5)).unwrap();
    let followup = if std::env::var("VOLTEIA_NATIVE_HTTP").as_deref() == Ok("1") {
        let Content::ScriptEventLoop(info) = &content else {
            panic!("Expected navigation script graph")
        };
        // shortcut: this fixture has exactly two event loops, replace before extending it.
        match info.initial_script_state.id.to_string().as_str() {
            "1" => false,
            "2" => true,
            other => panic!("Unexpected navigation event loop {other}"),
        }
    } else {
        false
    };
    let mode = if followup {
        if sandboxed {
            "payload-graph-document-http-sandbox"
        } else {
            "payload-graph-document-http-control"
        }
    } else {
        mode
    };
    let native = content.prefs().accessibility_enabled;
    let fonts = (native && !followup).then(|| {
        let Content::ScriptEventLoop(info) = &content else {
            panic!("Expected script graph")
        };
        std::sync::Arc::new(windows_worker_resources::FontService {
            sender: info.initial_script_state.system_font_service.0.clone(),
            painter: std::sync::Mutex::new(None),
        })
    });
    let workers = mode.starts_with("payload-graph-execute-provider-");
    let memory_relay =
        workers && sandboxed && std::env::var("VOLTEIA_NATIVE_MEMORY").as_deref() == Ok("1");
    let memory = memory_relay.then(|| {
        let Content::ScriptEventLoop(info) = &content else {
            panic!("Expected script graph")
        };
        windows_worker_resources::MemoryService::new(
            info.initial_script_state.memory_profiler_sender.clone(),
        )
    });
    let services: windows_worker_resources::Services = Default::default();
    let document = mode.starts_with("payload-graph-document-") || (workers && sandboxed);
    let fetch = mode.starts_with("payload-graph-fetch-");
    let provider = mode
        .strip_prefix("payload-graph-provider-")
        .map(|value| value.split('-').next().unwrap())
        .or(workers.then_some("ok"));
    if provider.is_some() || fetch || document {
        servo::opts::initialize_options(content.opts());
    }
    let namespace = provider.map(|fault| {
        use super::{
            ALLOCATE, FRAME, OK, RECEIVE, REPLY_PORT, REQUEST_PORT, frame, wait_for_frame,
        };
        use servo_base::id::ScriptNamespaceSource;
        use std::io::{Read, Write};

        let Content::ScriptEventLoop(info) = &mut content else {
            panic!("Expected script graph")
        };
        let ScriptNamespaceSource::Constellation(requests) = std::mem::replace(
            &mut info.initial_script_state.namespace_source,
            ScriptNamespaceSource::Broker,
        ) else {
            panic!("Expected the browser namespace allocator")
        };
        let (mut input, tx) = std::io::pipe().unwrap();
        let (rx, mut output) = std::io::pipe().unwrap();
        let fault = fault.to_owned();
        // The fixed execution page starts two workers sequentially.
        let allocations = if workers { 2 } else { 1 };
        let services = services.clone();
        let resource = info
            .initial_script_state
            .resource_threads
            .core_thread
            .clone();
        let fonts = fonts.clone();
        let thread = std::thread::spawn(move || {
            if fault == "missing" {
                return;
            }
            if workers && sandboxed {
                windows_worker_resources::serve(
                    input, output, requests, services, resource, fonts, memory,
                );
                return;
            }
            for _ in 0..allocations {
                let deadline = std::time::Instant::now() + Duration::from_secs(5);
                let mut command = [0; FRAME];
                wait_for_frame(&input, deadline).unwrap();
                input.read_exact(&mut command).unwrap();
                assert_eq!(command, frame(ALLOCATE, REQUEST_PORT, &[]));
                match fault.as_str() {
                    "disconnect" => return,
                    "silent" => {
                        std::thread::sleep(Duration::from_millis(500));
                        return;
                    }
                    "malformed" => {
                        output.write_all(&frame(OK, REQUEST_PORT, &[1])).unwrap();
                        return;
                    }
                    "ok" => (),
                    _ => unreachable!(),
                }
                let (reply, ids) = servo_base::generic_channel::channel().unwrap();
                requests
                    .send(servo_base::id::PipelineNamespaceRequest(reply))
                    .unwrap();
                output.write_all(&frame(OK, REQUEST_PORT, &[])).unwrap();
                wait_for_frame(&input, deadline).unwrap();
                input.read_exact(&mut command).unwrap();
                assert_eq!(command, frame(RECEIVE, REPLY_PORT, &[]));
                let id = ids
                    .try_recv_timeout(Duration::from_secs(1))
                    .unwrap_or_else(|_| panic!("No namespace reply from the browser"));
                output
                    .write_all(&frame(OK, REPLY_PORT, &id.0.to_le_bytes()))
                    .unwrap();
                eprintln!("startup_graph_namespace_issued={}", id.0);
            }
        });
        ((rx, tx), thread)
    });
    let (pipes, namespace) = namespace.unzip();
    if fetch || document {
        let rounds = if mode.contains("-repeat-") { 2 } else { 1 };
        forward_fetch_callback(content, sandboxed, document, rounds, pipes, services, fonts);
        if let Some(thread) = namespace {
            thread.join().unwrap();
        }
        return;
    }
    let (server, name) = IpcOneShotServer::<IpcSender<Delivery>>::new().unwrap();
    // SAFETY: the proxy owns one bootstrap export transaction with the existing broker policy.
    let receipt = unsafe { begin_ipc_receipt(1) };
    assert_ne!(receipt, 0);
    let (done, completed) = std::sync::mpsc::channel();
    let transfer = std::thread::spawn(move || {
        // SAFETY: only this accept thread can claim this transaction's bootstrap sender.
        unsafe { expect_ipc_receipt(receipt) };
        let (_, sender) = server.accept().unwrap();
        let (complete, received) = ipc::channel().unwrap();
        sender.send((content, complete)).unwrap();
        received.try_recv_timeout(Duration::from_secs(4)).unwrap();
        done.send(()).unwrap();
    });
    let mode = if workers {
        "brokered-provider-execute".into()
    } else if let Some(fault) = provider {
        format!("brokered-provider-{fault}")
    } else if mode.starts_with("payload-graph-execute-") {
        "brokered-execute".into()
    } else if mode.starts_with("payload-graph-namespace-") {
        "brokered-namespace".into()
    } else {
        "brokered-startup".into()
    };
    let code = launch_graph(&name, &mode, sandboxed, pipes);
    if let Some(thread) = namespace {
        thread.join().unwrap();
    }
    assert_eq!(code, 0, "startup graph child sandboxed={sandboxed}");
    completed.recv_timeout(Duration::from_secs(1)).unwrap();
    transfer.join().unwrap();
    // SAFETY: the child is reaped and the accept thread consumed the bootstrap export.
    assert_eq!(unsafe { end_ipc_receipt(receipt) }, 0);
    eprintln!("startup_graph_parent=verified sandboxed={sandboxed} trusted_proxy=true");
}
