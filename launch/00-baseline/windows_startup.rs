//! Value fields of Servo's script bootstrap. Live content channels stay in the parent.
use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::time::{Duration, Instant};

use super::windows_frame::{FRAME, OK, frame};
use super::windows_namespace_pipe::{wait_for_bytes, wait_for_frame};
use background_hang_monitor_api::{
    BackgroundHangMonitorControlMsg, BackgroundHangMonitorExitSignal, MonitoredComponentId,
    MonitoredComponentType,
};
use embedder_traits::resources::ResourceBytes;
use servo_background_hang_monitor::HangMonitorRegister;
use servo_base::generic_channel;
use servo_base::id::{
    PipelineId, PipelineNamespace, PipelineNamespaceAllocator, PipelineNamespaceId,
    ScriptEventLoopId, ScriptNamespaceSource,
};
use servo_config::{opts, prefs};

#[cfg(script_control)]
#[path = "windows_script_control.rs"]
mod control;

const LIMIT: usize = 512 * 1024;
const ICON: &[u8] = include_bytes!("../../servo/components/default-resources/resources/rippy.png");
const MESSAGE: &str = "Volteia startup fixture";
const TEXT_SIZE: usize = 256 * 1024;

#[derive(Debug)]
#[repr(u8)]
pub enum Rejection {
    InvalidSize = 73,
    Decode,
    Trailing,
    WrongValues,
    Timeout,
    Disconnected,
    #[cfg(startup_failure)]
    MissingBroker,
}

type Identity = (ScriptEventLoopId, PipelineNamespaceId);
type Values = (
    opts::Opts,
    prefs::Preferences,
    ResourceBytes,
    Identity,
    ScriptNamespaceSource,
);

pub fn start(pipe: &File, allocator: &PipelineNamespaceAllocator) -> Result<Identity, String> {
    let identity = (ScriptEventLoopId::new(), allocator.next_namespace_id());
    send(pipe, &payload(identity))?;
    #[cfg(startup_failure)]
    (&*pipe).write_all(&[0]).map_err(|e| e.to_string())?;
    Ok(identity)
}

fn payload(identity: Identity) -> Vec<u8> {
    let values: Values = (
        opts::Opts {
            multiprocess: true,
            brokered_script_namespaces: true,
            random_pipeline_closure_seed: Some(42),
            ..Default::default()
        },
        prefs::Preferences {
            embedder_name: MESSAGE.into(),
            dom_testbinding_preference_value_string_test: "x".repeat(TEXT_SIZE),
            ..Default::default()
        },
        ResourceBytes::from_static(ICON),
        identity,
        ScriptNamespaceSource::Broker,
    );
    let mut bytes = vec![0; LIMIT];
    let size = postcard::to_slice(&values, &mut bytes).unwrap().len();
    assert!((TEXT_SIZE..LIMIT).contains(&size));
    bytes.truncate(size);
    bytes
}

fn send(mut pipe: &File, bytes: &[u8]) -> Result<(), String> {
    pipe.write_all(&(bytes.len() as u32).to_le_bytes())
        .and_then(|()| pipe.write_all(bytes))
        .map_err(|e| e.to_string())
}

pub fn receive(
    mut pipe: &File,
    #[cfg(startup_failure)] mut reply: &File,
) -> Result<(ScriptNamespaceSource, Identity), Rejection> {
    // A slow prefix and its body share one deadline. Read only queued bytes so
    // a stalled writer cannot strand the child inside a blocking read.
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut read = |mut data: &mut [u8]| {
        while !data.is_empty() {
            let queued = wait_for_bytes(pipe, 1, deadline).map_err(|error| match error.kind() {
                ErrorKind::TimedOut => Rejection::Timeout,
                _ => Rejection::Disconnected,
            })?;
            let (chunk, rest) = data.split_at_mut(queued.min(data.len()));
            pipe.read_exact(chunk)
                .map_err(|_| Rejection::Disconnected)?;
            data = rest;
        }
        Ok(())
    };
    let mut length = [0; 4];
    read(&mut length)?;
    let size = u32::from_le_bytes(length) as usize;
    if !(1..=LIMIT).contains(&size) {
        return Err(Rejection::InvalidSize);
    }
    let mut bytes = vec![0; size];
    read(&mut bytes)?;
    let ((options, preferences, icon, identity, source), []) =
        postcard::take_from_bytes::<Values>(&bytes).map_err(|_| Rejection::Decode)?
    else {
        return Err(Rejection::Trailing);
    };
    if !options.multiprocess
        || options.brokered_script_namespaces
        || options.random_pipeline_closure_seed != Some(42)
        || preferences.embedder_name != MESSAGE
        || preferences.dom_testbinding_preference_value_string_test != "x".repeat(TEXT_SIZE)
        || icon.as_ref() != ICON
        || identity.1 < servo_base::id::FIRST_CONTENT_PIPELINE_NAMESPACE_ID
        || !matches!(source, ScriptNamespaceSource::Broker)
    {
        return Err(Rejection::WrongValues);
    }
    assert_eq!(
        source.configure().unwrap_err().kind(),
        ErrorKind::NotConnected
    );
    opts::initialize_options(options);
    prefs::set(preferences);
    assert!(opts::get().multiprocess && !opts::get().brokered_script_namespaces);
    assert_eq!(prefs::get().embedder_name, MESSAGE);
    println!("startup_values=ok bytes={size} icon_verified=true startup_namespace=disconnected");
    #[cfg(startup_failure)]
    {
        let mut mode = [0];
        read(&mut mode)?;
        match mode[0] {
            0 => (),
            1 => {
                assert!(ScriptEventLoopId::installed().is_none());
                assert_eq!(
                    source.configure().unwrap_err().kind(),
                    ErrorKind::NotConnected
                );
                reply
                    .write_all(&identity_frame(MISSING_BROKER, identity))
                    .map_err(|_| Rejection::Disconnected)?;
                return Err(Rejection::MissingBroker);
            }
            _ => return Err(Rejection::WrongValues),
        }
    }
    Ok((source, identity))
}

pub fn reject_invalid(marker: &[u16], sandboxed: bool) {
    let mut bytes = payload((
        ScriptEventLoopId::new(),
        PipelineNamespaceAllocator::default().next_namespace_id(),
    ));
    let check = |case: &str, data: &[u8], reason: Rejection| {
        super::run_expect(marker, sandboxed, reason as i32, |_, output| {
            send(&output, data)
        })
        .unwrap();
        println!("sandboxed={sandboxed} startup_rejected={case}");
    };
    check("truncated", &bytes[..bytes.len() - 1], Rejection::Decode);
    bytes.push(0);
    check("trailing", &bytes, Rejection::Trailing);
    bytes.pop();
    let icon = bytes
        .windows(ICON.len())
        .position(|slice| slice == ICON)
        .unwrap();
    bytes[icon] ^= 1;
    check("corrupt_icon", &bytes, Rejection::WrongValues);
    let reserved = payload((
        ScriptEventLoopId::new(),
        servo_base::id::EMBEDDER_PIPELINE_NAMESPACE_ID,
    ));
    check("reserved_namespace", &reserved, Rejection::WrongValues);
    for (case, size, reason) in [
        ("oversized", LIMIT as u32 + 1, Rejection::InvalidSize),
        ("disconnected", 16, Rejection::Disconnected),
        ("stalled", 16, Rejection::Timeout),
    ] {
        let stall = matches!(reason, Rejection::Timeout);
        super::run_expect(marker, sandboxed, reason as i32, |mut input, mut output| {
            output
                .write_all(&size.to_le_bytes())
                .map_err(|e| e.to_string())?;
            if stall {
                // Hold the writer open until the child closes its side. The launcher
                // enforces its own outer deadline and rejects a watchdog kill.
                assert_eq!(input.read(&mut [0]).unwrap(), 0);
            }
            Ok(())
        })
        .unwrap();
        println!("sandboxed={sandboxed} startup_rejected={case}");
    }
}

// This fresh child thread stands in for the script thread. Workers use a different thread.
pub fn install((id, namespace): Identity) {
    assert!(ScriptEventLoopId::installed().is_none());
    PipelineNamespace::install(namespace);
    ScriptEventLoopId::install(id);
    let pipeline = PipelineId::new();
    assert_eq!(ScriptEventLoopId::installed(), Some(id));
    assert_eq!(
        (pipeline.namespace_id, pipeline.index.0.get()),
        (namespace, 1)
    );
    println!("startup_namespace=connected script={id} script_pipeline={pipeline:?}");
}

const EXIT: u8 = 6;
const WAIT: Duration = Duration::from_secs(2);

fn identity_frame(op: u8, (id, namespace): Identity) -> [u8; FRAME] {
    let mut bytes = [0; 5];
    frame(
        op,
        namespace.0,
        postcard::to_slice(&id, &mut bytes).unwrap(),
    )
}

// The monitor and both IPC endpoints are parent-owned. Exercise Exit only; no sampling.
pub fn signal_exit(identity: Identity, mut input: File, mut output: File) {
    #[cfg(script_control)]
    control::parent(identity, &mut input, &mut output);

    struct Signal(std::sync::mpsc::Sender<()>);
    impl BackgroundHangMonitorExitSignal for Signal {
        fn signal_to_exit(&self) {
            self.0.send(()).unwrap();
        }
    }
    let (alerts, _alerts_rx) = generic_channel::channel().unwrap();
    let (control, control_rx) = generic_channel::channel().unwrap();
    let (register, handle) = HangMonitorRegister::init(alerts, control_rx, false);
    let (signal, signalled) = std::sync::mpsc::channel();
    let component = register.register_component(
        MonitoredComponentId(identity.0, MonitoredComponentType::Script),
        WAIT,
        WAIT * 2,
        Box::new(Signal(signal)),
    );
    control.send(BackgroundHangMonitorControlMsg::Exit).unwrap();
    signalled.recv_timeout(WAIT).unwrap();
    output.write_all(&identity_frame(EXIT, identity)).unwrap();
    wait_for_frame(&input, Instant::now() + WAIT).unwrap();
    let mut ack = [0; FRAME];
    input.read_exact(&mut ack).unwrap();
    assert_eq!(ack, identity_frame(OK, identity));
    drop(component);
    drop(register);
    handle.join().unwrap();
    println!("parent_monitor=joined script_exit_ack=true");
}

pub fn acknowledge_exit(identity: Identity, worker: PipelineId, tx: &mut File, rx: &mut File) {
    assert_ne!(worker.namespace_id, identity.1);
    assert_eq!(ScriptEventLoopId::installed(), Some(identity.0));
    #[cfg(script_control)]
    control::child(identity, tx, rx);
    wait_for_frame(rx, Instant::now() + WAIT).unwrap();
    let mut message = [0; FRAME];
    rx.read_exact(&mut message).unwrap();
    assert_eq!(message, identity_frame(EXIT, identity));
    tx.write_all(&identity_frame(OK, identity)).unwrap();
}

#[cfg(startup_failure)]
const MISSING_BROKER: u8 = 7;

#[cfg(startup_failure)]
pub fn check_missing_broker(marker: &[u16], sandboxed: bool) {
    use servo_base::generic_channel::{ReceiveError, TryReceiveError};
    use servo_constellation::FromScriptLogger;
    use servo_constellation_traits::{LogEntry, ScriptToConstellationMessage};

    let allocator = PipelineNamespaceAllocator::default();
    let current = (ScriptEventLoopId::new(), allocator.next_namespace_id());
    let (sender, receiver) = generic_channel::channel().unwrap();
    super::run_expect(
        marker,
        sandboxed,
        Rejection::MissingBroker as i32,
        move |mut input, mut output| {
            send(&output, &payload(current))?;
            output.write_all(&[1]).map_err(|e| e.to_string())?;
            wait_for_frame(&input, Instant::now() + WAIT).map_err(|e| e.to_string())?;
            let mut report = [0; FRAME];
            input.read_exact(&mut report).map_err(|e| e.to_string())?;
            // Use only the process-bound parent identity and fixed diagnostic. The child
            // cannot select the target script or supply log text.
            if report != identity_frame(MISSING_BROKER, current) {
                return Err("unexpected startup failure identity".into());
            }
            FromScriptLogger::report_startup_failure(
                &sender,
                current.0,
                "script namespace broker not configured: NotConnected".into(),
            );
            Ok(())
        },
    )
    .unwrap();
    let Ok((
        _,
        _,
        ScriptToConstellationMessage::LogEntry(Some(id), _, LogEntry::Panic(reason, trace)),
    )) = receiver.try_recv_timeout(WAIT)
    else {
        panic!("missing event-loop startup panic")
    };
    assert_eq!(id, current.0);
    assert_eq!(
        reason,
        "script namespace broker not configured: NotConnected"
    );
    assert!(trace.is_empty());
    assert!(matches!(
        receiver.try_recv_timeout(WAIT),
        Err(TryReceiveError::ReceiveError(ReceiveError::Disconnected))
    ));
    println!(
        "sandboxed={sandboxed} startup_failure=NotConnected script={id} constellation_received=1 sender_closed=true"
    );
}
