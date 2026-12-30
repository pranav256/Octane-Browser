// shortcut: forwards through an unsandboxed proxy, replace before production containment.
type Content = servo_constellation::UnprivilegedContent;
type Delivery = (Content, ipc_channel::ipc::IpcSender<()>);
type FetchDelivery = (
    net_traits::request::RequestId,
    servo_base::generic_channel::GenericCallback<net_traits::FetchResponseMsg>,
);
const FETCH_BODY: &[u8] = b"octane callback resource control";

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
    fn check_callback_export_refusals() -> bool;
    fn finish_ipc_export(sandboxed: bool) -> bool;
    fn begin_ipc_receipt(required: u32) -> usize;
    fn expect_ipc_receipt(id: usize);
    fn end_ipc_receipt(id: usize) -> u32;
}

fn wide(value: &str) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    std::ffi::OsStr::new(value)
        .encode_wide()
        .chain(Some(0))
        .collect()
}

pub fn run(args: &[String]) -> bool {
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
                | "--fetch-control"
                | "--fetch-sandbox"
                | "--namespace-provider-control"
                | "--namespace-provider-sandbox"
                | "--namespace-provider-missing-sandbox"
                | "--namespace-provider-disconnect-sandbox"
                | "--namespace-provider-silent-sandbox"
                | "--namespace-provider-malformed-sandbox"
        )
    {
        let sandboxed = mode.ends_with("-sandbox");
        let execute = mode.starts_with("--execute-");
        let fetch = mode.starts_with("--fetch-");
        let fixture = fetch.then(fetch_fixture);
        let provider = mode
            .strip_prefix("--namespace-provider-")
            .or_else(|| mode.strip_prefix("--execute-provider-"));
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
            format!("payload-graph-fetch-{token_mode}-notify")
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
        command.arg("--page").env(super::MODE, mode);
        if let Some((url, _)) = &fixture {
            command.env("OCTANE_FETCH_URL", url);
        }
        let output = command.output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        print!("{stdout}");
        eprint!("{stderr}");
        assert!(output.status.success());
        assert!(!stderr.contains("panicked at"));
        assert_eq!(
            stderr.matches("embedder notified").count(),
            usize::from(!execute)
        );
        if execute {
            assert!(stderr.contains("result:40"));
            assert!(stderr.contains("startup_graph_execution=completed"));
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
            if fetch { 15 } else { 13 }
        )));
        if fetch {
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
            | "brokered-namespace"
            | "brokered-execute"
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
    if args[5] == "brokered-fetch" {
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
    let (content, complete) = receiver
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
    if let Some(fault) = provider {
        check_namespace_provider(args, info, fault, sandboxed);
    }
    if args[5] == "brokered-execute" || provider == Some("execute") {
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

fn fetch_fixture() -> (String, std::thread::JoinHandle<()>) {
    use std::io::{Read, Write};
    use std::time::{Duration, Instant};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}/callback-control", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(15);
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
        socket
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        socket
            .set_write_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut header = Vec::new();
        while !header.ends_with(b"\r\n\r\n") {
            assert!(header.len() < 8192);
            let mut byte = [0];
            socket.read_exact(&mut byte).unwrap();
            header.push(byte[0]);
        }
        assert!(header.starts_with(b"GET /callback-control HTTP/1.1\r\n"));
        write!(
            socket,
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
            FETCH_BODY.len()
        ).unwrap();
        socket.write_all(FETCH_BODY).unwrap();
    });
    (url, server)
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

    servo::opts::initialize_options(servo::Opts {
        multiprocess: true,
        ..Default::default()
    });
    let bootstrap = ipc_channel::ipc::IpcSender::<FetchDelivery>::connect(args[6].clone()).unwrap();
    // SAFETY: these control handles were measured by check_child and belong to this child.
    unsafe {
        initialize_ipc_export(input, output, parent, false, false);
        assert!(check_ipc_export_refusals());
        assert!(check_callback_export_refusals());
    }
    let id = net_traits::request::RequestId::default();
    let (sender, messages) = std::sync::mpsc::channel();
    let callback = servo_base::generic_channel::GenericCallback::new(move |message| {
        let _ = sender.send(message);
    })
    .unwrap();
    bootstrap.send((id, callback)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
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
                    std::env::var("OCTANE_FETCH_URL").unwrap()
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
            FetchResponseMsg::ProcessCspViolations(_, violations) => assert!(violations.is_empty()),
            message => panic!("Unexpected bodyless fetch callback {message:?}"),
        }
    }
    assert!(eof);
    // SAFETY: the one callback export is consumed before the broker closes its control pipes.
    assert!(unsafe { finish_ipc_export(sandboxed) });
    eprintln!(
        "startup_graph_fetch=verified sandboxed={sandboxed} status=200 bytes={} request={id:?}",
        FETCH_BODY.len()
    );
}

fn forward_fetch_callback(content: Content, sandboxed: bool) {
    use ipc_channel::ipc::IpcOneShotServer;
    use net_traits::request::{CacheMode, CredentialsMode, RedirectMode, Referrer, RequestBuilder};

    servo::opts::initialize_options(content.opts());
    let Content::ScriptEventLoop(info) = content else {
        panic!("Expected script graph")
    };
    let resource = info.initial_script_state.resource_threads.core_thread;
    let (server, name) = IpcOneShotServer::<FetchDelivery>::new().unwrap();
    // SAFETY: the only admitted payload is one callback sender from this launch's inherited pipe.
    let receipt = unsafe { begin_ipc_receipt(1) };
    assert_ne!(receipt, 0);
    let transfer = std::thread::spawn(move || {
        // SAFETY: this thread owns the server and its single callback receipt.
        unsafe { expect_ipc_receipt(receipt) };
        let (_, (id, callback)) = server.accept().unwrap();
        // SAFETY: clear the expectation before unrelated receives on this thread.
        unsafe { expect_ipc_receipt(0) };
        let url = servo::ServoUrl::parse(&std::env::var("OCTANE_FETCH_URL").unwrap()).unwrap();
        let url = net_traits::blob_url_store::UrlWithBlobClaim::new(url, None);
        let mut request =
            RequestBuilder::new(None, url.clone(), Referrer::NoReferrer).origin(url.origin());
        request.id = id;
        request.cache_mode = CacheMode::NoStore;
        request.credentials_mode = CredentialsMode::Omit;
        request.redirect_mode = RedirectMode::Error;
        // The worker supplies no URL, headers, body or resource-message variant.
        resource
            .send(net_traits::CoreResourceMsg::Fetch(
                request,
                net_traits::FetchChannels::ResponseMsg(callback),
            ))
            .unwrap();
    });
    let marker = wide(&std::env::var("OCTANE_GRAPH_MARKER").unwrap());
    let name = wide(&name);
    let mode = wide("brokered-fetch");
    // SAFETY: borrowed buffers remain alive through the bounded child lifetime.
    assert_eq!(
        unsafe { launch_inherited_ipc(marker.as_ptr(), name.as_ptr(), mode.as_ptr(), sandboxed) },
        0
    );
    transfer.join().unwrap();
    // SAFETY: the launcher reaped the child and the callback was consumed by the resource service.
    assert_eq!(unsafe { end_ipc_receipt(receipt) }, 0);
    servo_constellation::FromScriptLogger::report_startup_failure(
        &info.initial_script_state.script_to_constellation_sender,
        info.initial_script_state.id,
        super::PAYLOAD_INSPECTED.into(),
    );
    eprintln!("startup_graph_parent=verified sandboxed={sandboxed} trusted_proxy=true");
}

fn check_namespace_provider(
    args: &[String],
    info: &servo_constellation::NewScriptEventLoopProcessInfo,
    fault: &str,
    sandboxed: bool,
) {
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
        return;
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
}

pub fn forward(token: String, mode: &str) {
    use ipc_channel::ipc::{self, IpcOneShotServer, IpcSender};
    use std::time::Duration;
    let sandboxed = mode.contains("-sandbox");
    let (sender, receiver) = ipc::channel::<Content>().unwrap();
    IpcSender::connect(token).unwrap().send(sender).unwrap();
    let mut content = receiver.try_recv_timeout(Duration::from_secs(5)).unwrap();
    if mode.starts_with("payload-graph-fetch-") {
        forward_fetch_callback(content, sandboxed);
        return;
    }
    let provider = mode
        .strip_prefix("payload-graph-provider-")
        .map(|value| value.split('-').next().unwrap())
        .or_else(|| {
            mode.strip_prefix("payload-graph-execute-provider-")
                .map(|_| "ok")
        });
    let namespace = provider.map(|fault| {
        use super::{
            ALLOCATE, FRAME, OK, RECEIVE, REPLY_PORT, REQUEST_PORT, frame, wait_for_frame,
        };
        use servo_base::id::ScriptNamespaceSource;
        use std::io::{Read, Write};

        servo::opts::initialize_options(content.opts());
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
        let allocations = if mode.starts_with("payload-graph-execute-provider-") {
            2
        } else {
            1
        };
        let thread = std::thread::spawn(move || {
            if fault == "missing" {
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
        (rx, tx, thread)
    });
    let marker = std::env::var("OCTANE_GRAPH_MARKER").unwrap();
    let marker = wide(&marker);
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
    let name = wide(&name);
    let mode = wide(&if mode.starts_with("payload-graph-execute-provider-") {
        "brokered-provider-execute".into()
    } else if let Some(fault) = provider {
        format!("brokered-provider-{fault}")
    } else if mode.starts_with("payload-graph-execute-") {
        "brokered-execute".into()
    } else if mode.starts_with("payload-graph-namespace-") {
        "brokered-namespace".into()
    } else {
        "brokered-startup".into()
    });
    // SAFETY: all borrowed UTF-16 buffers outlive the launcher's bounded wait and cleanup.
    let code = if let Some((input, output, thread)) = namespace {
        use std::os::windows::io::AsRawHandle;
        // SAFETY: these pipe ends remain owned here until the bounded child launch has completed.
        let code = unsafe {
            launch_inherited_namespace(
                marker.as_ptr(),
                name.as_ptr(),
                mode.as_ptr(),
                sandboxed,
                input.as_raw_handle() as usize,
                output.as_raw_handle() as usize,
            )
        };
        drop((input, output));
        thread.join().unwrap();
        code
    } else {
        // SAFETY: all borrowed buffers outlive the launcher's bounded wait and cleanup.
        unsafe { launch_inherited_ipc(marker.as_ptr(), name.as_ptr(), mode.as_ptr(), sandboxed) }
    };
    assert_eq!(code, 0, "startup graph child sandboxed={sandboxed}");
    completed.recv_timeout(Duration::from_secs(1)).unwrap();
    transfer.join().unwrap();
    // SAFETY: the child is reaped and the accept thread consumed the bootstrap export.
    assert_eq!(unsafe { end_ipc_receipt(receipt) }, 0);
    eprintln!("startup_graph_parent=verified sandboxed={sandboxed} trusted_proxy=true");
}
