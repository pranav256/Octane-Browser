// shortcut: forwards through an unsandboxed proxy, replace before production containment.
type Content = servo_constellation::UnprivilegedContent;
type Delivery = (Content, ipc_channel::ipc::IpcSender<()>);

unsafe extern "C" {
    fn check_child(parent: u32, path: *const u16, input: usize, output: usize) -> i32;
    fn launch_inherited_ipc(
        path: *const u16,
        name: *const u16,
        mode: *const u16,
        sandboxed: bool,
    ) -> i32;
    fn initialize_ipc_export(
        input: usize,
        output: usize,
        parent: u32,
        combined: bool,
        invalid: bool,
    );
    fn check_ipc_export_refusals() -> bool;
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
        && matches!(mode.as_str(), "--graph-control" | "--graph-sandbox")
    {
        let sandboxed = mode == "--graph-sandbox";
        let mode = if sandboxed {
            "payload-graph-sandbox-notify"
        } else {
            "payload-graph-control-notify"
        };
        // Captured pipes stay open until the proxy finishes after the root exits.
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--page")
            .env(super::MODE, mode)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        print!("{stdout}");
        eprint!("{stderr}");
        assert!(output.status.success());
        assert!(!stderr.contains("panicked at"));
        assert_eq!(stderr.matches("embedder notified").count(), 1);
        assert!(stderr.contains(&format!(
            "startup_graph_child=ScriptEventLoop sandboxed={sandboxed} prefs_bytes=262144 verified=true"
        )));
        assert!(stderr.contains(&format!(
            "startup_graph_parent=verified sandboxed={sandboxed} trusted_proxy=true"
        )));
        let token = u8::from(sandboxed);
        assert!(stdout.contains(&format!(
            "container_expected={token} container_observed={token} token_measured=1 child_exit=0"
        )));
        assert!(stdout.contains("broker_exports_verified=1 rejected=13"));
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
    assert_eq!(args.len(), 7);
    let sandboxed = args[0] == "--sandbox-child";
    let parent = args[1].parse().unwrap();
    let marker = wide(&args[2]);
    let input = args[3].parse().unwrap();
    let output = args[4].parse().unwrap();
    assert_eq!(args[5], "brokered-startup");
    // SAFETY: the launcher supplied these retained control handles and marker path.
    unsafe {
        assert_eq!(
            check_child(parent, marker.as_ptr(), input, output),
            if sandboxed { 20 } else { 10 }
        );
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
    servo_constellation::FromScriptLogger::report_startup_failure(
        &info.initial_script_state.script_to_constellation_sender,
        info.initial_script_state.id,
        super::PAYLOAD_INSPECTED.into(),
    );
    drop(content);
    // SAFETY: finish checks the existing bounded broker exchange before closing its handles.
    assert!(unsafe { finish_ipc_export(sandboxed) });
    eprintln!(
        "startup_graph_child=ScriptEventLoop sandboxed={sandboxed} prefs_bytes=262144 verified=true"
    );
    true
}

pub fn forward(token: String, sandboxed: bool) {
    use ipc_channel::ipc::{self, IpcOneShotServer, IpcSender};
    use std::time::Duration;
    let (sender, receiver) = ipc::channel::<Content>().unwrap();
    IpcSender::connect(token).unwrap().send(sender).unwrap();
    let content = receiver.try_recv_timeout(Duration::from_secs(5)).unwrap();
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
    let mode = wide("brokered-startup");
    // SAFETY: all borrowed UTF-16 buffers outlive the launcher's bounded wait and cleanup.
    let code =
        unsafe { launch_inherited_ipc(marker.as_ptr(), name.as_ptr(), mode.as_ptr(), sandboxed) };
    assert_eq!(code, 0, "startup graph child sandboxed={sandboxed}");
    completed.recv_timeout(Duration::from_secs(1)).unwrap();
    transfer.join().unwrap();
    // SAFETY: the child is reaped and the accept thread consumed the bootstrap export.
    assert_eq!(unsafe { end_ipc_receipt(receipt) }, 0);
    eprintln!("startup_graph_parent=verified sandboxed={sandboxed} trusted_proxy=true");
}
